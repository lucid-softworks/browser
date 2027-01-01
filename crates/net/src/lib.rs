//! Networking (Phase 1). This is the only crate that is functional from the start.
//!
//! We wrap a reused blocking HTTP client (`ureq`) behind our own [`Response`]/[`fetch`]
//! surface so that we can later swap in a hand-written HTTP implementation without
//! touching callers. Keep the public surface stable.

use std::io::Read;
use std::sync::OnceLock;
mod revisit;

// =================================================================================================
// Cookie jar (hand-rolled, RFC 6265). We manage cookies ourselves — instead of relying on ureq's
// internal store — so that `document.cookie` reads/writes the SAME jar used for HTTP requests.
// Only `std` + our `wurl::Url` are used; no external cookie/url crates.
// =================================================================================================

/// One stored cookie. `domain` is always a canonical lowercase host with no leading dot; the
/// `host_only` flag distinguishes a cookie with no `Domain` attribute (exact-host match only) from
/// one with a `Domain` attribute (matches the domain and its subdomains).
#[derive(Clone)]
struct StoredCookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    from_http: bool,
    /// Absolute expiry in unix seconds; `None` is a session cookie (no expiry).
    expires: Option<u64>,
    /// The lowercased SameSite attribute (`strict`/`lax`/`none`), if any.
    same_site: Option<String>,
    /// Monotonic insertion order, used to order the `Cookie` header and as a stable tie-break.
    creation: u64,
}

fn jar() -> &'static std::sync::Mutex<Vec<StoredCookie>> {
    static JAR: OnceLock<std::sync::Mutex<Vec<StoredCookie>>> = OnceLock::new();
    JAR.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn next_creation() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// RFC 6265 §5.1.3 domain-match: `host` equals `domain`, or `host` is a subdomain of `domain`
/// (ends with `.domain`). Both are expected lowercase with no leading dot.
fn domain_match(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

/// RFC 6265 §5.1.4 path-match: `req_path` equals `cookie_path`, or `cookie_path` is a prefix of it
/// ending in `/`, or the first char of `req_path` past the prefix is `/`.
fn path_match(req_path: &str, cookie_path: &str) -> bool {
    if req_path == cookie_path {
        return true;
    }
    if let Some(rest) = req_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// RFC 6265 §5.1.4 default-path for a request whose path is `req_path` (already query-stripped).
fn default_path(req_path: &str) -> String {
    if !req_path.starts_with('/') {
        return "/".to_string();
    }
    match req_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => req_path[..i].to_string(),
    }
}

/// Whether `u` is a potentially-trustworthy (secure) context for cookie purposes: a secure scheme,
/// or a loopback host (so local dev over `http://localhost` still gets Secure cookies).
fn is_secure_context(u: &wurl::Url) -> bool {
    let s = u.scheme();
    if s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("wss") {
        return true;
    }
    let h = u.hostname();
    h == "localhost" || h.ends_with(".localhost") || h == "127.0.0.1" || h == "::1"
}

/// The request path (no query/fragment), defaulting an empty path to "/".
fn request_path(u: &wurl::Url) -> String {
    let p = u.path_str();
    if p.is_empty() {
        "/".to_string()
    } else {
        p
    }
}

/// Build the `name=value; name=value` cookie string for `url`. `include_http_only` is true for the
/// HTTP `Cookie` header and false for `document.cookie` (which must not expose HttpOnly cookies).
fn collect_cookies(url: &str, include_http_only: bool, server_only: bool) -> String {
    let u = match wurl::Url::parse(url) {
        Ok(u) => u,
        Err(()) => return String::new(),
    };
    let host = u.hostname();
    if host.is_empty() {
        return String::new();
    }
    let path = request_path(&u);
    let secure_ctx = u.scheme().eq_ignore_ascii_case("https");
    let now = now_secs();

    let mut guard = match jar().lock() {
        Ok(g) => g,
        Err(_) => return String::new(),
    };
    guard.retain(|c| c.expires.is_none_or(|e| e > now));

    let tenant = gateway::tenant(&host);
    let mut matches: Vec<&StoredCookie> = guard
        .iter()
        .filter(|c| {
            if (c.http_only && !include_http_only) || (server_only && !c.from_http) {
                return false;
            }
            if c.secure && !secure_ctx {
                return false;
            }
            let dm = if c.host_only || tenant {
                host == c.domain
            } else {
                domain_match(&host, &c.domain)
            };
            dm && path_match(&path, &c.path)
        })
        .collect();
    // RFC 6265 §5.4: longer paths first, then earlier creation first.
    matches.sort_by(|a, b| {
        b.path
            .len()
            .cmp(&a.path.len())
            .then(a.creation.cmp(&b.creation))
    });
    matches
        .iter()
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Cookies visible to `document.cookie` for `url` (non-HttpOnly, domain/path/secure matched).
pub fn cookies_for_document(url: &str) -> String {
    collect_cookies(url, false, false)
}

/// Cookies to send in the HTTP `Cookie` header for `url` (includes HttpOnly cookies).
pub fn cookies_for_request(url: &str) -> String {
    collect_cookies(url, true, false)
}

/// Store a cookie from `document.cookie = "..."` (a non-HTTP API). The `HttpOnly` attribute is
/// ignored, and an existing HttpOnly cookie with the same name/domain/path is left untouched.
pub fn set_cookie(url: &str, cookie_str: &str) -> bool {
    store_cookie(url, cookie_str, false)
}

/// Store a cookie received from a `Set-Cookie` HTTP response header (`HttpOnly` is honoured).
pub fn set_cookie_from_http(url: &str, cookie_str: &str) -> bool {
    store_cookie(url, cookie_str, true)
}

/// Parse a cookie string and store it against the request `url`, applying RFC 6265 attribute rules.
/// `from_http` distinguishes a `Set-Cookie` header (HttpOnly honoured) from a `document.cookie`
/// write (HttpOnly ignored; can't overwrite an existing HttpOnly cookie). Returns true unless the
/// input is unusable (bad URL or missing name). A cookie whose computed expiry is in the past
/// deletes any matching stored cookie (how the spec — and the WPT cleanup callbacks — express
/// deletion).
fn store_cookie(url: &str, cookie_str: &str, from_http: bool) -> bool {
    let u = match wurl::Url::parse(url) {
        Ok(u) => u,
        Err(()) => return false,
    };
    let host = u.hostname();
    if host.is_empty() {
        return false;
    }
    let req_path = request_path(&u);

    let mut parts = cookie_str.split(';');
    let first = parts.next().unwrap_or("");
    let eq = match first.find('=') {
        Some(i) => i,
        None => return false, // no name=value pair
    };
    // A no-name cookie is valid (`=value`); an empty name is allowed, so `=; expires=…` still flows to
    // the past-expiry deletion path that removes the stored no-name cookie.
    let name = first[..eq].trim().to_string();
    let value = first[eq + 1..].trim().to_string();

    let mut domain_attr: Option<String> = None;
    let mut path_attr: Option<String> = None;
    let mut secure = false;
    let mut http_only = false;
    let mut same_site: Option<String> = None;
    let mut max_age: Option<i64> = None;
    let mut expires_attr: Option<u64> = None;

    for attr in parts {
        let attr = attr.trim();
        let (key, val) = match attr.find('=') {
            Some(i) => (attr[..i].trim(), attr[i + 1..].trim()),
            None => (attr, ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "domain" => {
                // Strip a single leading dot; an empty value means "no Domain" (host-only).
                let d = val.trim_start_matches('.').to_ascii_lowercase();
                if !d.is_empty() {
                    domain_attr = Some(d);
                }
            }
            "path" => {
                if val.starts_with('/') {
                    path_attr = Some(val.to_string());
                }
            }
            "secure" => secure = true,
            "httponly" => http_only = true,
            "max-age" => {
                let t = val.trim();
                if let Ok(n) = t.parse::<i64>() {
                    max_age = Some(n);
                } else if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
                    max_age = Some(i64::MAX); // positive value too large to parse → clamp below
                } else if t.starts_with('-')
                    && t.len() > 1
                    && t[1..].bytes().all(|b| b.is_ascii_digit())
                {
                    max_age = Some(-1); // negative value too large → already expired
                }
            }
            "expires" => expires_attr = parse_cookie_date(val),
            "samesite" => same_site = Some(val.to_ascii_lowercase()),
            _ => {}
        }
    }
    // A `document.cookie` write (non-HTTP API) that specifies HttpOnly is ignored entirely — the
    // cookie is not stored (RFC 6265bis §5.7 step 11).
    if !from_http && http_only {
        return false;
    }

    let now = now_secs();
    // A cookie's lifetime is capped at 400 days (RFC 6265bis §5.5); clamp Max-Age and Expires.
    const MAX_AGE_SECS: u64 = 400 * 24 * 60 * 60;
    let max_expiry = now.saturating_add(MAX_AGE_SECS);
    // Max-Age takes precedence over Expires (RFC 6265 §5.3). Non-positive Max-Age = expired.
    let expires = match max_age {
        Some(ma) if ma <= 0 => Some(0),
        Some(ma) => Some(now.saturating_add(ma as u64).min(max_expiry)),
        None => expires_attr.map(|e| e.min(max_expiry)),
    };

    // Resolve domain. A Domain attribute that does not domain-match the request host is rejected.
    let (domain, host_only) = match domain_attr {
        Some(d) => {
            if !domain_match(&host, &d) || (host != d && gateway::tenant(&host)) {
                return false;
            }
            (d, false)
        }
        None => (host, true),
    };
    let path = path_attr.unwrap_or_else(|| default_path(&req_path));

    // Cookie security rules (RFC 6265bis §4.1.3 + strict-secure).
    let secure_origin = is_secure_context(&u);
    // A `Secure` cookie may only be set over a secure transport.
    if secure && !secure_origin {
        return false;
    }
    // `SameSite=None` requires the `Secure` attribute (RFC 6265bis §5.4).
    if same_site.as_deref() == Some("none") && !secure {
        return false;
    }
    // Cookie name prefixes (RFC 6265bis §4.1.3, plus the __Http-/__Host-Http- prefixes which also
    // require HttpOnly). Checked most-specific first; a `document.cookie` write can't set HttpOnly,
    // so the __Http- prefixes never apply to it.
    let lname = name.to_ascii_lowercase();
    let prefix_violation = if lname.starts_with("__host-http-") {
        !secure || !http_only || !host_only || path != "/"
    } else if lname.starts_with("__http-") {
        !secure || !http_only
    } else if lname.starts_with("__host-") {
        !secure || !host_only || path != "/"
    } else if lname.starts_with("__secure-") {
        !secure
    } else {
        false
    };
    if prefix_violation {
        return false;
    }

    let mut guard = match jar().lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    // A host-only cookie and a Domain cookie with the same name/domain/path are distinct (RFC 6265bis
    // keys cookies on the host-only flag too), so include it in the identity.
    let existing = guard.iter().find(|c| {
        c.name == name && c.domain == domain && c.path == path && c.host_only == host_only
    });
    // A non-HTTP API (document.cookie) may not overwrite or delete an HttpOnly cookie.
    if !from_http && existing.is_some_and(|c| c.http_only) {
        return false;
    }
    // Preserve the original creation time on overwrite (RFC 6265 §5.3 step 11.3).
    let creation = existing.map(|c| c.creation);
    guard.retain(|c| {
        !(c.name == name && c.domain == domain && c.path == path && c.host_only == host_only)
    });

    // An already-expired cookie just deletes the matching entry (done above) — don't store it.
    if expires.is_some_and(|e| e <= now) {
        return true;
    }
    guard.push(StoredCookie {
        name,
        value,
        domain,
        host_only,
        path,
        secure,
        http_only,
        from_http,
        expires,
        same_site,
        creation: creation.unwrap_or_else(next_creation),
    });
    true
}

/// Clear all cookies (supports WebDriver "Delete All Cookies" for test cleanup).
pub fn clear_cookies() {
    revisit::clear();
    if let Ok(mut guard) = jar().lock() {
        guard.clear();
    }
}

/// Delete cookie(s) by name (best effort).
pub fn delete_cookie(name: &str) {
    if let Ok(mut guard) = jar().lock() {
        guard.retain(|c| c.name != name);
    }
}

/// Snapshot cookie for WebDriver protocol.
pub struct WebDriverCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub expiry: Option<u64>,
    /// SameSite attribute, capitalized for WebDriver (`Strict`/`Lax`/`None`); `None`/absent → `Lax`.
    pub same_site: String,
}

/// Return all (unexpired) cookies currently stored.
pub fn get_all_cookies() -> Vec<WebDriverCookie> {
    let now = now_secs();
    let guard = match jar().lock() {
        Ok(g) => g,
        Err(_) => return vec![],
    };
    guard
        .iter()
        .filter(|c| c.expires.is_none_or(|e| e > now))
        .map(|c| WebDriverCookie {
            name: c.name.clone(),
            value: c.value.clone(),
            domain: c.domain.clone(),
            path: c.path.clone(),
            secure: c.secure,
            http_only: c.http_only,
            expiry: c.expires,
            same_site: match c.same_site.as_deref() {
                Some("strict") => "Strict".to_string(),
                Some("none") => "None".to_string(),
                _ => "Lax".to_string(),
            },
        })
        .collect()
}

/// Parse a cookie `Expires` date into absolute unix seconds, per RFC 6265 §5.1.1. Tolerant of the
/// many real-world formats (e.g. `Sun, 06 Nov 1994 08:49:37 GMT`, `01-Jan-1970 00:00:00 GMT`).
/// Returns `None` if a complete, valid date can't be assembled. Dates before the unix epoch clamp
/// to 0 (so they read as already-expired).
fn parse_cookie_date(s: &str) -> Option<u64> {
    let mut hour: Option<u32> = None;
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut month: Option<u32> = None;
    let mut year: Option<i64> = None;

    for token in s.split(is_cookie_date_delimiter) {
        if token.is_empty() {
            continue;
        }
        if hour.is_none() {
            if let Some((h, m, sec)) = parse_hms(token) {
                hour = Some(h);
                minute = Some(m);
                second = Some(sec);
                continue;
            }
        }
        let (num, digits) = leading_digits(token);
        if day.is_none() && (1..=2).contains(&digits) && (1..=31).contains(&num) {
            day = Some(num as u32);
            continue;
        }
        if month.is_none() {
            if let Some(m) = parse_month(token) {
                month = Some(m);
                continue;
            }
        }
        if year.is_none() && (2..=4).contains(&digits) {
            year = Some(num as i64);
            continue;
        }
    }

    let (mut y, mo, d, h, mi, se) = (year?, month?, day?, hour?, minute?, second?);
    // Two-digit year handling (RFC 6265 §5.1.1).
    if (0..=69).contains(&y) {
        y += 2000;
    } else if (70..=99).contains(&y) {
        y += 1900;
    }
    if y < 1601 || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let days = days_from_civil(y, mo as i64, d as i64);
    let secs = days * 86_400 + (h as i64) * 3600 + (mi as i64) * 60 + se as i64;
    Some(secs.max(0) as u64)
}

/// RFC 6265 §5.1.1 date delimiter: %x09 / %x20-2F / %x3B-40 / %x5B-60 / %x7B-7E.
fn is_cookie_date_delimiter(c: char) -> bool {
    let b = c as u32;
    c == '\t'
        || (0x20..=0x2f).contains(&b)
        || (0x3b..=0x40).contains(&b)
        || (0x5b..=0x60).contains(&b)
        || (0x7b..=0x7e).contains(&b)
}

/// Parse a `hh:mm:ss` time token (each field is leading 1–2 digits; trailing junk is ignored).
fn parse_hms(token: &str) -> Option<(u32, u32, u32)> {
    let mut it = token.split(':');
    let h = it.next()?;
    let m = it.next()?;
    let s = it.next()?;
    if it.next().is_some() {
        return None;
    }
    let (h, hd) = leading_digits(h);
    let (m, md) = leading_digits(m);
    let (s, sd) = leading_digits(s);
    if hd == 0 || md == 0 || sd == 0 {
        return None;
    }
    Some((h as u32, m as u32, s as u32))
}

/// First 3 letters case-insensitively matched to a month (1–12), else `None`.
fn parse_month(token: &str) -> Option<u32> {
    if token.len() < 3 {
        return None;
    }
    let key = token[..3].to_ascii_lowercase();
    [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|m| *m == key)
    .map(|i| i as u32 + 1)
}

/// Value and count of the leading run of ASCII digits in `token` (count 0 if none).
fn leading_digits(token: &str) -> (u64, usize) {
    let mut n: u64 = 0;
    let mut count = 0;
    for ch in token.chars() {
        match ch.to_digit(10) {
            Some(d) => {
                n = n.saturating_mul(10).saturating_add(d as u64);
                count += 1;
            }
            None => break,
        }
    }
    (n, count)
}

/// Days from the unix epoch (1970-01-01) to `y-m-d` (proleptic Gregorian). Howard Hinnant's
/// `days_from_civil`. `m` in 1..=12.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

mod gateway;
pub use gateway::GatewayAddress;
mod issuers;
mod native_ipfs;

fn accept_language_override() -> &'static std::sync::RwLock<Option<String>> {
    static LANG: OnceLock<std::sync::RwLock<Option<String>>> = OnceLock::new();
    LANG.get_or_init(|| std::sync::RwLock::new(None))
}

/// Overrides the default `Accept-Language` header sent on HTTP requests (when the caller did not
/// supply an explicit `Accept-Language` header). Pass `None` to restore `"en-US,en;q=0.9"`.
pub fn set_accept_language(lang: Option<String>) {
    let cleaned = lang.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty() && trimmed.len() <= 256).then(|| trimmed.to_owned())
    });
    if let Ok(mut guard) = accept_language_override().write() {
        *guard = cleaned;
    }
}

/// Category set on [`RequestFailure`] when a navigation response was handed off to the registered
/// [`DownloadHandler`] instead of committing as a new document.
pub const DOWNLOAD_HANDOFF_CATEGORY: &str = "download";

/// Metadata for an HTTP `401 Unauthorized` Basic authentication challenge.
#[derive(Clone, Debug)]
pub struct AuthChallenge {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub realm: String,
    pub scheme: String,
    pub failed: bool,
}

/// Username and password returned by an [`AuthHandler`] to satisfy an HTTP authentication challenge.
#[derive(Clone, Debug)]
pub struct AuthCredentials {
    pub username: String,
    pub password: String,
}

pub type AuthHandler =
    std::sync::Arc<dyn Fn(AuthChallenge) -> Option<AuthCredentials> + Send + Sync>;

type AuthSlot = Option<(u64, AuthHandler)>;

fn next_auth_context_id() -> u64 {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn global_auth_handler() -> &'static std::sync::RwLock<AuthSlot> {
    static HANDLER: OnceLock<std::sync::RwLock<AuthSlot>> = OnceLock::new();
    HANDLER.get_or_init(|| std::sync::RwLock::new(None))
}

thread_local! {
    static THREAD_AUTH_HANDLER: std::cell::RefCell<AuthSlot> =
        const { std::cell::RefCell::new(None) };
}

/// Restores the previous thread-local [`AuthHandler`] on drop and evicts cached credentials
/// belonging to the retired handler context.
#[must_use]
pub struct AuthGuard(AuthSlot, std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for AuthGuard {
    fn drop(&mut self) {
        let retired = THREAD_AUTH_HANDLER
            .with(|slot| std::mem::replace(&mut *slot.borrow_mut(), self.0.take()));
        if let Some((ctx_id, _)) = retired {
            evict_auth_context(ctx_id);
        }
    }
}

/// Installs a process-wide fallback HTTP authentication handler.
pub fn set_auth_handler(handler: Option<AuthHandler>) {
    let next = handler.map(|h| (next_auth_context_id(), h));
    let retired = if let Ok(mut guard) = global_auth_handler().write() {
        std::mem::replace(&mut *guard, next)
    } else {
        None
    };
    if let Some((ctx_id, _)) = retired {
        evict_auth_context(ctx_id);
    }
}

/// Installs a thread-local HTTP authentication handler (e.g. for a specific tab worker thread),
/// taking precedence over the process-wide handler for the lifetime of the returned guard.
pub fn with_thread_auth_handler(handler: Option<AuthHandler>) -> AuthGuard {
    let next = handler.map(|h| (next_auth_context_id(), h));
    let prev = THREAD_AUTH_HANDLER.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), next));
    AuthGuard(prev, std::marker::PhantomData)
}

fn current_auth_context() -> Option<(u64, AuthHandler)> {
    THREAD_AUTH_HANDLER
        .with(|slot| slot.borrow().clone())
        .or_else(|| global_auth_handler().read().ok().and_then(|g| g.clone()))
}

type AuthRealmKey = (u64, String, String, u16, String);
type AuthCache = std::collections::HashMap<AuthRealmKey, String>;

fn auth_cache() -> &'static std::sync::Mutex<AuthCache> {
    static CACHE: OnceLock<std::sync::Mutex<AuthCache>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(AuthCache::default()))
}

fn evict_auth_context(ctx_id: u64) {
    if let Ok(mut cache) = auth_cache().lock() {
        cache.retain(|k, _| k.0 != ctx_id);
    }
}

/// Clears cached HTTP Basic authentication headers for the process.
pub fn clear_auth_cache() {
    if let Ok(mut cache) = auth_cache().lock() {
        cache.clear();
    }
}

// Each hop starts without credentials. Only the server's challenge can
// identify the protection space, even for two paths on the same origin.
#[derive(Default)]
struct BasicAuth {
    attempts: u8,
    sent: Option<(AuthRealmKey, String)>,
}

impl BasicAuth {
    fn header(&self) -> Option<&str> {
        let (key, value) = self.sent.as_ref()?;
        (current_auth_context()?.0 == key.0).then_some(value)
    }

    fn retry(&mut self, context: u64, url: &str, response: &ureq::Response) -> bool {
        let rejected = self.sent.take();
        if let Some((key, value)) = &rejected {
            if let Ok(mut cache) = auth_cache().lock() {
                if cache.get(key) == Some(value) {
                    cache.remove(key);
                }
            }
        }
        if self.attempts >= 3 {
            return false;
        }
        let (Some((id, handler)), Some(realm), Some((scheme, host, port))) = (
            current_auth_context().filter(|(id, _)| *id == context),
            parse_basic_auth_challenge(&response.all("WWW-Authenticate")),
            url_origin_key(url),
        ) else {
            return false;
        };
        self.attempts += 1;
        let key = (id, scheme, host.clone(), port, realm.clone());
        if let Some(value) = auth_cache()
            .lock()
            .ok()
            .and_then(|cache| cache.get(&key).cloned())
        {
            self.sent = Some((key, value));
            return true;
        }
        let failed = rejected.is_some_and(|(previous, _)| previous == key);
        let Some(creds) = handler(AuthChallenge {
            url: url.to_owned(),
            host,
            port,
            realm,
            scheme: "Basic".into(),
            failed,
        }) else {
            return false;
        };
        self.sent = Some((key, encode_basic_auth(&creds)));
        true
    }

    fn accepted(&mut self) {
        let Some((key, value)) = self.sent.take() else {
            return;
        };
        if current_auth_context().is_some_and(|(id, _)| id == key.0) {
            if let Ok(mut cache) = auth_cache().lock() {
                cache.insert(key, value);
            }
        }
    }
}

fn encode_basic_auth(creds: &AuthCredentials) -> String {
    use base64::Engine as _;
    let raw = format!("{}:{}", creds.username, creds.password);
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
    )
}

/// Parses `WWW-Authenticate` header values and returns `Some(realm)` if and only if an HTTP
/// `Basic` challenge is present. Returns `None` for missing headers or non-Basic schemes (such as
/// `Bearer` or `Digest`).
fn parse_basic_auth_challenge(headers: &[&str]) -> Option<String> {
    for &raw in headers {
        if let Some(realm) = find_basic_challenge_in_header(raw) {
            return Some(realm);
        }
    }
    None
}

fn find_basic_challenge_in_header(raw: &str) -> Option<String> {
    // Split on top-level commas outside quotes; each segment is either a new challenge
    // (`Scheme [param=value]`) or a continuation parameter (`param=value`) of the current scheme.
    let mut current_is_basic = false;
    let mut found_basic = false;
    let mut basic_realm = String::new();

    for segment in split_unquoted_commas(raw) {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        // Check if this segment begins a new auth scheme (first token is NOT followed by `=`).
        let first_end = seg
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .unwrap_or(seg.len());
        let first = &seg[..first_end];
        let after_first = &seg[first_end..];
        let starts_param = after_first.trim_start().starts_with('=');

        let param_part = if !starts_param {
            current_is_basic = first.eq_ignore_ascii_case("basic");
            if current_is_basic {
                found_basic = true;
            }
            after_first.trim()
        } else {
            seg
        };

        if current_is_basic && !param_part.is_empty() {
            if let Some((k, v)) = param_part.split_once('=') {
                if k.trim().eq_ignore_ascii_case("realm") {
                    basic_realm = unquote_http_param(v.trim());
                }
            }
        }
    }

    found_basic.then_some(basic_realm)
}

fn split_unquoted_commas(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b',' {
            out.push(&input[start..i]);
            start = i + 1;
        }
    }
    out.push(&input[start..]);
    out
}

fn unquote_http_param(val: &str) -> String {
    let Some(rest) = val.strip_prefix('"') else {
        return val
            .split(|c: char| c.is_ascii_whitespace() || c == ';')
            .next()
            .unwrap_or("")
            .to_string();
    };
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            break;
        } else {
            out.push(ch);
        }
    }
    out
}

fn url_origin_key(url: &str) -> Option<(String, String, u16)> {
    let parsed = wurl::Url::parse(url).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = parsed.hostname().to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = parsed
        .port_or_default()
        .unwrap_or_else(|| if scheme == "https" { 443 } else { 80 });
    Some((scheme, host, port))
}

fn stream_download_body(
    mut reader: impl Read,
    expected_len: Option<u64>,
    mut sink: Box<dyn DownloadSink>,
) -> Result<(), String> {
    let mut buf = [0u8; 32 * 1024];
    let mut total: u64 = 0;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                if let Some(expected) = expected_len {
                    if total != expected {
                        let msg =
                            format!("truncated download: expected {expected} bytes, got {total}");
                        sink.finish(Err(msg.clone()));
                        return Err(msg);
                    }
                }
                sink.finish(Ok(()));
                return Ok(());
            }
            Ok(n) => {
                total = total.saturating_add(n as u64);
                if !sink.write(&buf[..n]) {
                    sink.finish(Err("download cancelled".to_string()));
                    return Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let msg = format!("download read error: {e}");
                sink.finish(Err(msg.clone()));
                return Err(msg);
            }
        }
    }
}

/// Metadata passed to [`DownloadHandler::start`] when a navigation or explicit download begins.
#[derive(Clone, Debug)]
pub struct DownloadInfo {
    pub url: String,
    pub suggested_name: String,
    pub content_type: String,
    pub content_length: Option<u64>,
}

/// Streaming destination for an active download.
pub trait DownloadSink: Send {
    /// Receives the next body chunk. Return `false` to cancel the download immediately.
    fn write(&mut self, chunk: &[u8]) -> bool;
    /// Called once when the download finishes (`Ok(())`) or terminates due to an error or cancel.
    fn finish(self: Box<Self>, result: Result<(), String>);
}

/// Embedder hook that intercepts downloadable navigation responses and explicit `<a download>`
/// requests.
pub trait DownloadHandler: Send + Sync {
    /// Starts a download and returns a sink to receive streamed chunks, or `None` to decline.
    fn start(&self, info: DownloadInfo) -> Option<Box<dyn DownloadSink>>;
}

fn global_download_handler(
) -> &'static std::sync::RwLock<Option<std::sync::Arc<dyn DownloadHandler>>> {
    static HANDLER: OnceLock<std::sync::RwLock<Option<std::sync::Arc<dyn DownloadHandler>>>> =
        OnceLock::new();
    HANDLER.get_or_init(|| std::sync::RwLock::new(None))
}

thread_local! {
    static THREAD_DOWNLOAD_HANDLER: std::cell::RefCell<Option<std::sync::Arc<dyn DownloadHandler>>> =
        const { std::cell::RefCell::new(None) };
}

/// Restores the previous thread-local [`DownloadHandler`] on drop.
#[must_use]
pub struct DownloadGuard(
    Option<std::sync::Arc<dyn DownloadHandler>>,
    std::marker::PhantomData<std::rc::Rc<()>>,
);

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        THREAD_DOWNLOAD_HANDLER.with(|slot| {
            *slot.borrow_mut() = self.0.take();
        });
    }
}

/// Installs a process-wide fallback download handler.
pub fn set_download_handler(handler: Option<std::sync::Arc<dyn DownloadHandler>>) {
    if let Ok(mut guard) = global_download_handler().write() {
        *guard = handler;
    }
}

/// Returns whether a download handler is currently active on this thread or globally.
pub fn has_download_handler() -> bool {
    current_download_handler().is_some()
}

/// Installs a thread-local download handler (e.g. for a specific tab worker thread).
pub fn with_thread_download_handler(
    handler: Option<std::sync::Arc<dyn DownloadHandler>>,
) -> DownloadGuard {
    let prev =
        THREAD_DOWNLOAD_HANDLER.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), handler));
    DownloadGuard(prev, std::marker::PhantomData)
}

fn current_download_handler() -> Option<std::sync::Arc<dyn DownloadHandler>> {
    THREAD_DOWNLOAD_HANDLER
        .with(|slot| slot.borrow().clone())
        .or_else(|| {
            global_download_handler()
                .read()
                .ok()
                .and_then(|g| g.clone())
        })
}

fn percent_decode_bytes(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn percent_decode_utf8(input: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(input)).into_owned()
}

fn sanitize_download_name(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches('"')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    Some(trimmed.to_string())
}

fn filename_from_content_disposition(header: &str) -> Option<String> {
    // Prefer RFC 5987 `filename*=` when present, falling back to `filename=`.
    let mut plain: Option<String> = None;
    for part in header.split(';').skip(1) {
        let Some((key, value)) = part.trim().split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if key == "filename*" {
            let encoded = value
                .splitn(3, '\'')
                .nth(2)
                .unwrap_or(value)
                .trim_matches('"');
            if let Some(name) = sanitize_download_name(&percent_decode_utf8(encoded)) {
                return Some(name);
            }
        } else if key == "filename" && plain.is_none() {
            plain = sanitize_download_name(value);
        }
    }
    plain
}

fn filename_from_url(url: &str) -> String {
    if let Ok(parsed) = wurl::Url::parse(url) {
        let path = parsed.path_str();
        let seg = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
        if let Some(name) = sanitize_download_name(&percent_decode_utf8(seg)) {
            return name;
        }
    }
    "download".to_string()
}

fn should_download_navigation(content_disposition: Option<&str>, content_type: &str) -> bool {
    if let Some(cd) = content_disposition {
        let disp = cd
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if disp == "attachment" {
            return true;
        }
    }
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if essence.is_empty()
        || essence.starts_with("text/")
        || essence.starts_with("image/")
        || matches!(
            essence.as_str(),
            "application/xhtml+xml"
                | "application/xml"
                | "application/json"
                | "application/javascript"
                | "application/ecmascript"
                | "application/x-javascript"
        )
        || essence.ends_with("+xml")
        || essence.ends_with("+json")
    {
        return false;
    }
    true
}

/// Fetches `url` and streams the response body into the active [`DownloadHandler`] (e.g. for
/// `<a download>` links or explicit host-initiated downloads).
pub fn download_url(url: &str, suggested_name: Option<&str>) -> Result<(), String> {
    let handler =
        current_download_handler().ok_or_else(|| "no download handler installed".to_string())?;
    let upgraded = hsts_upgrade(url);
    let url = upgraded.as_ref();

    if let Some(path) = url.strip_prefix("file://") {
        let resp = fetch_file(path, url)?;
        let name = suggested_name
            .and_then(sanitize_download_name)
            .unwrap_or_else(|| filename_from_url(url));
        let info = DownloadInfo {
            url: resp.final_url,
            suggested_name: name,
            content_type: resp.content_type,
            content_length: Some(resp.body.len() as u64),
        };
        if let Some(mut sink) = handler.start(info) {
            let ok = sink.write(&resp.body);
            sink.finish(if ok {
                Ok(())
            } else {
                Err("download cancelled".to_string())
            });
        }
        return Ok(());
    }

    if let Some(rest) = url.strip_prefix("data:") {
        let Some((meta, data)) = rest.split_once(',') else {
            return Err("invalid data URL".to_string());
        };
        let is_base64 = meta.split(';').any(|p| p.eq_ignore_ascii_case("base64"));
        let content_type = meta
            .split(';')
            .next()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("base64"))
            .unwrap_or("application/octet-stream")
            .to_string();
        let body = if is_base64 {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .map_err(|e| format!("invalid base64 data URL: {e}"))?
        } else {
            percent_decode_bytes(data)
        };
        let name = suggested_name
            .and_then(sanitize_download_name)
            .unwrap_or_else(|| "download".to_string());
        let info = DownloadInfo {
            url: url.to_string(),
            suggested_name: name,
            content_type,
            content_length: Some(body.len() as u64),
        };
        if let Some(mut sink) = handler.start(info) {
            let ok = sink.write(&body);
            sink.finish(if ok {
                Ok(())
            } else {
                Err("download cancelled".to_string())
            });
        }
        return Ok(());
    }

    let mut destination = url.to_string();
    let mut redirects = 0usize;
    let auth_context = current_auth_context().map(|(id, _)| id);
    let mut auth = BasicAuth::default();
    let resp = loop {
        let hop_url = destination.as_str();
        // Always disable automatic redirects here so each hop re-evaluates proxy rules,
        // cookies, HSTS, and per-origin auth cache isolation.
        if hop_url.starts_with("https://") {
            prepare_tls();
        }
        let ag = agent_for_url(hop_url, AgentPool::Manual)?;
        let cookie_header = cookies_for_request(hop_url);
        let mut req = ag
            .get(hop_url)
            .set("User-Agent", browser_identity::user_agent());
        let lang = accept_language_override()
            .read()
            .ok()
            .and_then(|g| g.clone());
        req = req.set(
            "Accept-Language",
            lang.as_deref().unwrap_or("en-US,en;q=0.9"),
        );
        if !cookie_header.is_empty() {
            req = req.set("Cookie", &cookie_header);
        }
        if let Some(hdr) = auth.header() {
            req = req.set("Authorization", hdr);
        }
        match req.call() {
            Ok(resp) if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) => {
                auth.accepted();
                let Some(location) = resp.header("Location") else {
                    break resp;
                };
                let next = wurl::Url::parse(hop_url)
                    .and_then(|base| wurl::Url::parse_with_base(location, &base))
                    .ok()
                    .filter(|u| {
                        matches!(u.scheme(), "http" | "https")
                            && u.username().is_empty()
                            && u.password().is_empty()
                            && redirects < 20
                    })
                    .ok_or_else(|| "invalid or excessive download redirect".to_string())?;
                for sc in resp.all("set-cookie") {
                    set_cookie_from_http(hop_url, sc);
                }
                destination = hsts_upgrade(&next.href()).into_owned();
                auth = BasicAuth::default();
                redirects += 1;
            }
            Ok(resp) => {
                auth.accepted();
                break resp;
            }
            Err(ureq::Error::Status(401, resp)) => {
                if auth_context.is_some_and(|id| auth.retry(id, hop_url, &resp)) {
                    continue;
                }
                return Err(format!("HTTP error status 401 for {hop_url}"));
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(format!("HTTP error status {code} for {hop_url}"));
            }
            Err(e) => return Err(format!("download failed: {e}")),
        }
    };

    let final_url = {
        let u = resp.get_url();
        if u.is_empty() {
            destination.clone()
        } else {
            u.to_string()
        }
    };
    let content_type = resp
        .header("Content-Type")
        .unwrap_or("application/octet-stream")
        .to_string();
    let content_length = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let name = suggested_name
        .and_then(sanitize_download_name)
        .or_else(|| {
            resp.header("Content-Disposition")
                .and_then(filename_from_content_disposition)
        })
        .unwrap_or_else(|| filename_from_url(&final_url));
    let info = DownloadInfo {
        url: final_url,
        suggested_name: name,
        content_type,
        content_length,
    };
    let Some(sink) = handler.start(info) else {
        return Ok(());
    };
    stream_download_body(resp.into_reader(), content_length, sink)
}

#[derive(Clone, Default)]
struct ProxyRules {
    http: Option<String>,
    https: Option<String>,
    other: Option<String>,
    bypass: Vec<String>,
}

impl ProxyRules {
    fn parse(server: &str, bypass_list: Option<&str>) -> Result<Self, String> {
        let is_sep = |c: char| c == ';' || c.is_whitespace();
        let normalize = |raw: &str, default_scheme: &str| -> Result<String, String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("empty proxy endpoint".to_string());
            }
            if trimmed.contains("://") {
                Ok(trimmed.to_owned())
            } else {
                Ok(format!("{default_scheme}://{trimmed}"))
            }
        };
        let mut rules = Self::default();
        for entry in server.split(is_sep).filter(|s| !s.is_empty()) {
            match entry.split_once('=') {
                Some((scheme, spec)) => match scheme.to_ascii_lowercase().as_str() {
                    "http" => rules.http = Some(normalize(spec, "http")?),
                    "https" => rules.https = Some(normalize(spec, "http")?),
                    other => return Err(format!("unsupported proxy scheme prefix '{other}'")),
                },
                None => rules.other = Some(normalize(entry, "http")?),
            }
        }
        if rules.http.is_none() && rules.https.is_none() && rules.other.is_none() {
            return Err("proxy specification contained no valid endpoints".to_string());
        }
        for spec in [
            rules.http.as_deref(),
            rules.https.as_deref(),
            rules.other.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            validate_proxy_spec(spec)?;
        }
        if let Some(bypass) = bypass_list {
            rules.bypass = bypass
                .split(|c| is_sep(c) || c == ',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        Ok(rules)
    }

    fn is_bypassed(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.bypass.iter().any(|pattern| {
            if pattern == "<local>" {
                // wurl retains the brackets around IPv6 literals.
                let address = host
                    .strip_prefix('[')
                    .and_then(|h| h.strip_suffix(']'))
                    .unwrap_or(&host);
                match address.parse::<std::net::IpAddr>() {
                    Ok(ip) => ip.to_canonical().is_loopback(),
                    Err(_) => !host.contains(['.', ':']),
                }
            } else if let Some(suffix) = pattern.strip_prefix("*.") {
                host == suffix || host.ends_with(&format!(".{suffix}"))
            } else if let Some(suffix) = pattern.strip_prefix('.') {
                host == suffix || host.ends_with(pattern)
            } else {
                host == *pattern
            }
        })
    }

    fn proxy_for_url(&self, url: &str) -> Option<&str> {
        let parsed = wurl::Url::parse(url).ok()?;
        if self.is_bypassed(&parsed.hostname()) {
            return None;
        }
        match parsed.scheme().to_ascii_lowercase().as_str() {
            "http" => self.http.as_deref().or(self.other.as_deref()),
            "https" => self.https.as_deref().or(self.other.as_deref()),
            _ => self.other.as_deref(),
        }
    }
}

// Keep image bursts off the document connection even through a proxy.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum AgentPool {
    Automatic,
    Manual,
    ImageBatch,
}

struct ProxyState {
    rules: Option<ProxyRules>,
    agents: std::collections::HashMap<(String, AgentPool), ureq::Agent>,
}

fn proxy_state() -> &'static std::sync::RwLock<ProxyState> {
    static STATE: OnceLock<std::sync::RwLock<ProxyState>> = OnceLock::new();
    STATE.get_or_init(|| {
        std::sync::RwLock::new(ProxyState {
            rules: None,
            agents: std::collections::HashMap::new(),
        })
    })
}

fn has_proxy_rules() -> bool {
    proxy_state()
        .read()
        .ok()
        .is_some_and(|state| state.rules.is_some())
}

/// Configures a process-wide Chromium-style `--proxy-server` and optional `--proxy-bypass-list`.
/// Pass `None` for `server` to restore direct connections. Returns `Err` if any configured proxy
/// endpoint is invalid, leaving the previous proxy configuration untouched.
pub fn set_proxy(server: Option<String>, bypass_list: Option<String>) -> Result<(), String> {
    let parsed = match server.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(spec) => Some(ProxyRules::parse(spec, bypass_list.as_deref())?),
        None => None,
    };
    if let Ok(mut guard) = proxy_state().write() {
        guard.rules = parsed;
        guard.agents.clear();
    }
    Ok(())
}

fn validate_proxy_spec(spec: &str) -> Result<ureq::Proxy, String> {
    let Some((scheme, rest)) = spec.split_once("://") else {
        return Err(format!("invalid proxy URL '{spec}': missing scheme"));
    };
    let scheme_lc = scheme.to_ascii_lowercase();
    if !matches!(scheme_lc.as_str(), "http" | "https") {
        return Err(format!(
            "invalid proxy URL '{spec}': unsupported scheme '{scheme}'"
        ));
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty()
        || authority.contains('/')
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("invalid proxy URL '{spec}': invalid authority"));
    }
    let hostport = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    if hostport.is_empty() {
        return Err(format!("invalid proxy URL '{spec}': missing host"));
    }
    if let Some(after_open) = hostport.strip_prefix('[') {
        let Some((host, after_close)) = after_open.split_once(']') else {
            return Err(format!("invalid proxy URL '{spec}': unclosed IPv6 host"));
        };
        if host.is_empty() {
            return Err(format!("invalid proxy URL '{spec}': empty IPv6 host"));
        }
        if !after_close.is_empty() {
            let Some(port_str) = after_close.strip_prefix(':') else {
                return Err(format!("invalid proxy URL '{spec}': malformed port"));
            };
            let port: u16 = port_str
                .parse()
                .map_err(|_| format!("invalid proxy URL '{spec}': invalid port '{port_str}'"))?;
            if port == 0 {
                return Err(format!("invalid proxy URL '{spec}': port must be non-zero"));
            }
        }
    } else if let Some((host, port_str)) = hostport.split_once(':') {
        if host.is_empty() || port_str.contains(':') {
            return Err(format!("invalid proxy URL '{spec}': malformed host:port"));
        }
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid proxy URL '{spec}': invalid port '{port_str}'"))?;
        if port == 0 {
            return Err(format!("invalid proxy URL '{spec}': port must be non-zero"));
        }
    }
    ureq::Proxy::new(spec).map_err(|e| format!("invalid proxy URL '{spec}': {e}"))
}

fn build_agent(follow_redirects: bool, proxy_spec: Option<&str>) -> Result<ureq::Agent, String> {
    let mut builder = ureq::AgentBuilder::new()
        .resolver(gateway::socket_addresses)
        .timeout_connect(std::time::Duration::from_secs(10))
        .timeout_read(std::time::Duration::from_secs(15))
        .max_idle_connections_per_host(16);
    if !follow_redirects {
        builder = builder.redirects(0);
    }
    if let Some(spec) = proxy_spec {
        let proxy = validate_proxy_spec(spec)?;
        builder = builder.proxy(proxy);
    }
    if let Some(cfg) = wpt_tls_config().or_else(issuers::config) {
        builder = builder.tls_config(std::sync::Arc::new(cfg));
    }
    Ok(builder.build())
}

fn agent_for_url(url: &str, pool: AgentPool) -> Result<ureq::Agent, String> {
    let follow_redirects = pool == AgentPool::Automatic;
    let proxy_spec = proxy_state()
        .read()
        .ok()
        .and_then(|state| state.rules.as_ref()?.proxy_for_url(url).map(str::to_owned));
    if let Some(spec) = proxy_spec {
        let key = (spec.clone(), pool);
        if let Ok(state) = proxy_state().read() {
            if let Some(cached) = state.agents.get(&key) {
                return Ok(cached.clone());
            }
        }
        let built = build_agent(follow_redirects, Some(&spec))?;
        if let Ok(mut state) = proxy_state().write() {
            state.agents.insert(key, built.clone());
        }
        return Ok(built);
    }
    Ok(if follow_redirects {
        agent().clone()
    } else {
        agent_no_redirect(pool == AgentPool::ImageBatch).clone()
    })
}

/// A single shared HTTP agent: it pools TCP/TLS connections and caches DNS per host, so many
/// concurrent fetches to the same origin (e.g. a 200+ module graph) reuse connections instead
/// of each doing its own DNS lookup + handshake — which previously overwhelmed flaky resolvers
/// ("failed to lookup address") and was slow.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| build_agent(true, None).expect("direct agent build"))
}

/// A sibling of [`agent`] configured to NOT follow redirects (`redirects(0)`). ureq's redirect
/// policy is agent-level, so no-redirect requests (CORS preflights) use this pooled agent instead;
/// a 3xx then surfaces as a normal 3xx response rather than being transparently followed.
fn agent_no_redirect(image_batch: bool) -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    static IMAGES: OnceLock<ureq::Agent> = OnceLock::new();
    let pool = if image_batch { &IMAGES } else { &AGENT };
    pool.get_or_init(|| build_agent(false, None).expect("direct no-redirect agent build"))
}

// Select AWS-LC explicitly even if another dependency enables a second provider.
fn tls_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

// Overlap the provider's process-wide first-use setup with DNS and TCP.
// The handshake still requests its own randomness through rustls. If the
// worker cannot start, initialization happens on demand as usual.
fn prepare_tls() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("tls-init".into())
            .spawn(|| {
                let _ = tls_provider().secure_random.fill(&mut [0u8; 1]);
            });
    });
}

/// A test-only rustls client config, or `None` to use normal browser verification.
/// `WPT_INSECURE_TLS=1` disables certificate verification entirely; otherwise `WPT_CA_FILE` adds an
/// extra trusted CA on top of the usual webpki roots. A missing/unparseable `WPT_CA_FILE` degrades
/// gracefully to `None`.
fn wpt_tls_config() -> Option<rustls::ClientConfig> {
    let provider = tls_provider();

    if insecure_tls_enabled(std::env::var("WPT_INSECURE_TLS").ok().as_deref()) {
        return rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .ok()?
            .dangerous()
            .with_custom_certificate_verifier(std::sync::Arc::new(insecure::NoVerify(provider)))
            .with_no_client_auth()
            .into();
    }

    let ca_path = std::env::var("WPT_CA_FILE").ok()?;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let pem = std::fs::read(ca_path).ok()?;
    for cert in rustls_pemfile::certs(&mut &pem[..]).flatten() {
        let _ = roots.add(cert);
    }
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth()
        .into()
}

fn insecure_tls_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

/// A rustls verifier that accepts any server certificate — for driving WPT (`wpt serve` uses a
/// self-signed cert) under `WPT_INSECURE_TLS` only. Signature checks still run against the provider.
mod insecure {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::CryptoProvider;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, Error, SignatureScheme};
    use std::sync::Arc;

    #[derive(Debug)]
    pub struct NoVerify(pub Arc<CryptoProvider>);

    impl ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }
        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
}

/// Maximum response body we will buffer. Deliberately well above 4 GiB: a tab is just heap
/// in our single 64-bit process (we don't cap tabs at 4 GiB the way Chrome's V8-isolate /
/// pointer-compression model effectively does), so the only ceiling is the machine's
/// RAM+swap. This cap exists only as a backstop against a truly unbounded/malicious stream.
const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB

/// A fetched HTTP response.
pub struct Response {
    pub status: u16,
    /// The HTTP reason phrase exactly as sent by the server (e.g. `OK`, `OHAI`, `StatusText`).
    /// Empty for the non-HTTP paths. XHR's `statusText` and `fetch()`'s `Response.statusText`
    /// report this verbatim rather than a synthesized phrase.
    pub status_text: String,
    pub content_type: String,
    pub body: Vec<u8>,
    pub final_url: String,
    /// All response headers, in receipt order, as `(name, value)` with the names lowercased and
    /// duplicate fields combined with `, ` (per the Fetch standard's header combine). Empty for the
    /// non-HTTP paths (`file://`, `about:blank`, cache hits) that have no real header block.
    pub headers: Vec<(String, String)>,
}

/// Response metadata (everything except the body), for streaming callers.
#[derive(Clone)]
pub struct ResponseMeta {
    pub status: u16,
    /// The server's HTTP reason phrase — see [`Response::status_text`].
    pub status_text: String,
    pub content_type: String,
    pub final_url: String,
    /// All response headers (lowercased name, combined value) — see [`Response::headers`].
    pub headers: Vec<(String, String)>,
    /// True when the response makes the document cross-origin isolated: a `same-origin`
    /// Cross-Origin-Opener-Policy AND a `require-corp`/`credentialless` Cross-Origin-Embedder-Policy.
    /// Drives `self.crossOriginIsolated` in page JS. Non-HTTP responses (about:/file:/cache) are
    /// never isolated.
    pub cross_origin_isolated: bool,
    /// Set only by the native transport after verifying the complete document.
    pub verified_ipfs: bool,
}

/// Result of [`fixup_url`]: the normalized URL plus whether we supplied a default `https://` scheme
/// (so the caller may fall back to `http://` if the https attempt can't connect).
pub struct Fixup {
    pub url: String,
    pub https_defaulted: bool,
}

/// Resolve decentralized addresses before ordinary URL fixup. Never retry a
/// gateway over cleartext or send unresolved names to DNS.
pub fn navigation_target(input: &str) -> Result<Fixup, RequestFailure> {
    if native_ipfs::selected(input.trim()) {
        return Ok(Fixup {
            url: native_ipfs::target(input.trim())?,
            https_defaulted: false,
        });
    }
    match gateway::resolve(input.trim()) {
        Ok(Some(gateway)) => Ok(Fixup {
            url: gateway.target,
            https_defaulted: false,
        }),
        Ok(None) => Ok(fixup_url(input)),
        Err(()) => Err(RequestFailure {
            status: 0,
            category: "gateway",
            message: "Invalid decentralized address or missing gateway configuration".into(),
        }),
    }
}

/// Turn user-typed address-bar text into a URL, the way a browser's "URL fixup" does — shared by
/// every shell (desktop app, WebDriver, …) so address handling is identical across platforms:
///   * schemeless input ("example.com", "localhost:8080/x") becomes `https://…`, recorded in
///     `https_defaulted` so the caller can fall back to http on a *connection* failure;
///   * input that already carries a scheme passes through untouched — including the authority-less
///     schemes (`about:blank`, `data:…`, `mailto:…`, …) that have no `://` and must NOT be treated
///     as a bare host.
pub fn fixup_url(input: &str) -> Fixup {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Fixup {
            url: String::new(),
            https_defaulted: false,
        };
    }
    // `scheme://authority…` (http, https, file, ws, …): already a full URL.
    if trimmed.contains("://") {
        return Fixup {
            url: trimmed.to_string(),
            https_defaulted: false,
        };
    }
    // Schemes with no `://` authority are real URLs, not bare hosts.
    const SCHEMELESS: [&str; 7] = [
        "about:",
        "data:",
        "javascript:",
        "mailto:",
        "tel:",
        "blob:",
        "view-source:",
    ];
    let lower = trimmed.to_ascii_lowercase();
    if SCHEMELESS.iter().any(|s| lower.starts_with(s)) {
        return Fixup {
            url: trimmed.to_string(),
            https_defaulted: false,
        };
    }
    // A bare host defaults to https (with the caller free to fall back to http on connect failure).
    Fixup {
        url: format!("https://{trimmed}"),
        https_defaulted: true,
    }
}

/// Whether an `Err` from the fetch functions is a connection-level failure (DNS/connect/TLS/reset/
/// timeout) rather than an HTTP error *status*. Lets a defaulted-https navigation decide to retry
/// over http: an unreachable/refused https port falls back, a real 4xx/5xx page does not.
pub fn is_connection_error(err: &str) -> bool {
    err.starts_with("request failed:")
}

/// Whether HSTS currently forces https for `url`'s host (so a defaulted-https navigation must NOT
/// fall back to http for it).
pub fn hsts_pinned_url(url: &str) -> bool {
    host_of(url).map(|h| hsts::is_pinned(&h)).unwrap_or(false)
}

/// The lowercased registrable host of an `http(s)` URL (no port, no userinfo), or `None` for IP
/// literals / malformed authorities (which never carry HSTS).
fn host_of(url: &str) -> Option<String> {
    let after = url.split_once("://")?.1;
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    // IPv6 literal (`[::1]`) or empty authority: not an HSTS host.
    if authority.is_empty() || authority.starts_with('[') {
        return None;
    }
    let host = authority.split(':').next().unwrap_or(authority);
    if host.is_empty() {
        return None;
    }
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// Rewrite an `http://` URL to `https://` when its host is HSTS-pinned; otherwise return it
/// unchanged. Applied to every request (documents AND subresources) so a pinned host is never
/// contacted over plaintext.
fn hsts_upgrade(url: &str) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = url.strip_prefix("http://") {
        if let Some(host) = host_of(url) {
            if hsts::is_pinned(&host) {
                return std::borrow::Cow::Owned(format!("https://{rest}"));
            }
        }
    }
    std::borrow::Cow::Borrowed(url)
}

/// HTTP Strict Transport Security: remember hosts that sent a `Strict-Transport-Security` header
/// over https and force https for them thereafter (persisted across runs). A security control, so
/// it lives in the network layer and applies to every fetch.
mod hsts {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Entry {
        expiry: u64, // unix seconds
        include_subdomains: bool,
    }

    fn store() -> &'static Mutex<HashMap<String, Entry>> {
        static STORE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
        STORE.get_or_init(|| Mutex::new(load()))
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Whether `host` (exact, or covered by an ancestor's `includeSubDomains`) is pinned to https.
    pub fn is_pinned(host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let Ok(guard) = store().lock() else {
            return false;
        };
        let t = now();
        if let Some(e) = guard.get(&host) {
            if e.expiry > t {
                return true;
            }
        }
        // includeSubDomains: any unexpired ancestor entry that set the flag covers this host.
        let mut rest = host.as_str();
        while let Some(idx) = rest.find('.') {
            rest = &rest[idx + 1..];
            if let Some(e) = guard.get(rest) {
                if e.expiry > t && e.include_subdomains {
                    return true;
                }
            }
        }
        false
    }

    /// Record a `Strict-Transport-Security` header value for `host` (max-age=0 clears the pin).
    pub fn record(host: &str, header: &str) {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let mut max_age: Option<u64> = None;
        let mut include_sub = false;
        for part in header.split(';') {
            let p = part.trim().to_ascii_lowercase();
            if let Some(v) = p.strip_prefix("max-age=") {
                max_age = v.trim().trim_matches('"').parse::<u64>().ok();
            } else if p == "includesubdomains" {
                include_sub = true;
            }
        }
        let Some(age) = max_age else {
            return; // a directive-less / max-age-less header is ignored
        };
        let Ok(mut guard) = store().lock() else {
            return;
        };
        if age == 0 {
            guard.remove(&host);
        } else {
            guard.insert(
                host,
                Entry {
                    expiry: now().saturating_add(age),
                    include_subdomains: include_sub,
                },
            );
        }
        save(&guard);
    }

    /// On-disk store path (one `host\texpiry\tincludeSubDomains` line per entry), under the same
    /// cache root as the disk cache; `None` (in-memory only) when caching is disabled.
    fn path() -> Option<std::path::PathBuf> {
        match std::env::var("NET_CACHE_DIR") {
            Ok(v) if v.is_empty() || v == "off" || v == "0" => return None,
            Ok(v) => return Some(std::path::PathBuf::from(v).join("hsts.txt")),
            Err(_) => {}
        }
        let home = std::env::var_os("HOME")?;
        Some(std::path::Path::new(&home).join("Library/Caches/dev.imlunahey.browser/hsts.txt"))
    }

    fn load() -> HashMap<String, Entry> {
        let mut map = HashMap::new();
        let Some(p) = path() else {
            return map;
        };
        let Ok(text) = std::fs::read_to_string(&p) else {
            return map;
        };
        let t = now();
        for line in text.lines() {
            let mut it = line.split('\t');
            if let (Some(h), Some(exp), Some(flag)) = (it.next(), it.next(), it.next()) {
                if let Ok(expiry) = exp.parse::<u64>() {
                    if expiry > t {
                        map.insert(
                            h.to_string(),
                            Entry {
                                expiry,
                                include_subdomains: flag == "1",
                            },
                        );
                    }
                }
            }
        }
        map
    }

    fn save(map: &HashMap<String, Entry>) {
        let Some(p) = path() else {
            return;
        };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut out = String::new();
        for (h, e) in map {
            out.push_str(h);
            out.push('\t');
            out.push_str(&e.expiry.to_string());
            out.push('\t');
            out.push(if e.include_subdomains { '1' } else { '0' });
            out.push('\n');
        }
        let _ = std::fs::write(&p, out);
    }
}

/// One entry in the network activity log (for the devtools Network tab).
#[derive(Clone)]
pub struct NetEntry {
    pub method: String,
    pub url: String,
    pub status: u16, // 0 = transport failure / no response
    /// Stable diagnostic category only. Raw transport errors can contain request details.
    pub error: Option<&'static str>,
    pub ok: bool,
    pub duration_ms: u64,
    pub size: usize,
    pub content_type: String,
}

/// A request emits a pending row and a completion with the same ID.
pub struct NetworkRequest {
    pub id: u64,
    pub pending: bool,
    pub entry: NetEntry,
    pub started: std::time::Instant,
    pub final_url: String,
    pub response_headers: Vec<(String, String)>,
    /// Prefix of the decoded stream, never re-fetched for inspection.
    pub body: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct NetworkObserver(Option<std::sync::Arc<dyn Fn(NetworkRequest) + Send + Sync>>);

thread_local! {
    static OBSERVER: std::cell::RefCell<NetworkObserver> = const { std::cell::RefCell::new(NetworkObserver(None)) };
}

/// Restore the previous observer on this thread, including during unwinding.
#[must_use]
pub struct NetworkScope(NetworkObserver, std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for NetworkScope {
    fn drop(&mut self) {
        OBSERVER.set(std::mem::take(&mut self.0));
    }
}

impl NetworkObserver {
    pub fn new(callback: impl Fn(NetworkRequest) + Send + Sync + 'static) -> Self {
        Self(Some(std::sync::Arc::new(callback)))
    }

    pub fn current() -> Self {
        OBSERVER.with_borrow(Clone::clone)
    }

    pub fn enter(&self) -> NetworkScope {
        NetworkScope(OBSERVER.replace(self.clone()), std::marker::PhantomData)
    }
}

/// Global network activity log. Shared across the process (the engine clears it per navigation).
/// Bounded so a runaway page can't grow it without limit.
static NET_LOG: std::sync::Mutex<Vec<NetEntry>> = std::sync::Mutex::new(Vec::new());
const NET_LOG_CAP: usize = 1000;

/// Clear the network log (called by the engine on navigation).
pub fn clear_network_log() {
    if let Ok(mut log) = NET_LOG.lock() {
        log.clear();
    }
}

/// Snapshot of the network log.
pub fn network_log() -> Vec<NetEntry> {
    NET_LOG.lock().map(|l| l.clone()).unwrap_or_default()
}

fn record_net(entry: NetEntry) {
    if let Ok(mut log) = NET_LOG.lock() {
        if log.len() < NET_LOG_CAP {
            log.push(entry);
        }
    }
}

/// GET `url` and return a [`Response`], or an `Err(String)` describing the failure.
/// Supports `http(s)://` (via the reused HTTP client) and `file://` (local read), so
/// local test pages can be loaded without a server.
///
/// Thin wrapper over [`request`] that preserves the historical GET surface.
pub fn fetch(url: &str) -> Result<Response, String> {
    request("GET", url, None, &[])
}

/// Per-request knobs for [`request_ext`]. The defaults reproduce [`request`]'s historical behaviour
/// (a non-2xx status is an `Err`; redirects are followed), so navigation/subresource callers are
/// unaffected. The `fetch()`/XHR request fetcher opts into the spec behaviour instead: a 4xx/5xx is
/// a real response (`ok:false`), and a CORS preflight must NOT follow redirects (a 3xx is a failure).
#[derive(Clone, Copy)]
pub struct RequestOpts {
    /// Return the response for a 4xx/5xx status instead of mapping it to `Err` (no status-based
    /// retry). The Fetch model treats an HTTP error status as a perfectly good response.
    pub allow_error_status: bool,
    /// Follow 3xx redirects (the default). A CORS preflight sets this false so a redirected
    /// preflight surfaces as a 3xx response the caller can reject.
    pub follow_redirects: bool,
    /// Send the shared jar's cookies and store the response's `Set-Cookie` (the default). A
    /// non-credentialed CORS request (XHR `withCredentials=false` / fetch credentials != include,
    /// cross-origin) sets this false so it neither sends nor stores cookies.
    pub credentials: bool,
}

impl Default for RequestOpts {
    fn default() -> Self {
        RequestOpts {
            allow_error_status: false,
            follow_redirects: true,
            credentials: true,
        }
    }
}

// The URL-only disk cache synthesizes 200 and drops response headers. Fetch/XHR
// need actual statuses and headers (including CORS), even for a simple GET.
// Bypass both reads and writes for requests with different semantics.
fn can_use_body_cache(
    method: &str,
    headers: &[(String, String)],
    opts: RequestOpts,
    auth_context: Option<u64>,
) -> bool {
    method == "GET"
        && headers.is_empty()
        && !opts.allow_error_status
        && opts.follow_redirects
        && opts.credentials
        // Both caches key by URL and cannot distinguish embedder credentials.
        && auth_context.is_none()
}

/// Like [`request`] but with explicit [`RequestOpts`]. Backs the `fetch()`/XHR request fetcher.
pub fn request_ext(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(String, String)],
    opts: RequestOpts,
) -> Result<Response, String> {
    buffered_request(method, url, body, headers, RequestKind::Resource, opts)
}

/// Fetch stylesheets, CSS fonts and page images in the document pool.
/// Conditional GETs require explicit redirects, so using this pool on
/// the initial request also leaves its connection available to validators.
pub fn fetch_page_resource(url: &str) -> Result<Response, String> {
    buffered_request(
        "GET",
        url,
        None,
        &[],
        RequestKind::PageResource,
        RequestOpts::default(),
    )
}

/// Fetch an image on the document connection after a blocking stylesheet.
pub fn fetch_page_image(url: &str) -> Result<Response, String> {
    buffered_request(
        "GET",
        url,
        None,
        &[],
        RequestKind::Image { batch: false },
        RequestOpts::default(),
    )
}

/// Keep concurrent image batches off the blocking stylesheet connection,
/// including on revalidation. Apply the same explicit redirect policy.
pub fn fetch_batch_image(url: &str) -> Result<Response, String> {
    buffered_request(
        "GET",
        url,
        None,
        &[],
        RequestKind::Image { batch: true },
        RequestOpts::default(),
    )
}

fn buffered_request(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(String, String)],
    kind: RequestKind,
    opts: RequestOpts,
) -> Result<Response, String> {
    let mut buf = Vec::new();
    let meta = request_streaming_core(method, url, body, headers, kind, opts, &mut |chunk, _| {
        buf.extend_from_slice(chunk);
    })
    .map_err(|err| err.message)?;
    Ok(Response {
        status: meta.status,
        status_text: meta.status_text,
        content_type: meta.content_type,
        body: buf,
        final_url: meta.final_url,
        headers: meta.headers,
    })
}

/// Issue an HTTP request with an arbitrary `method` and return a [`Response`], or an
/// `Err(String)` describing the failure. Supports GET/POST/PUT/PATCH/DELETE/HEAD/OPTIONS over
/// `http(s)://` (via the reused HTTP client) and `file://` reads (GET-like, body/headers ignored).
///
/// `body` is sent (via `send_bytes`) for methods that carry a payload (POST/PUT/PATCH/DELETE);
/// other methods use `.call()`. `headers` are applied verbatim (callers set Content-Type etc.).
/// The opt-in disk cache (`NET_CACHE_DIR`) applies to GET only; non-GET requests bypass it.
/// Records the request in the network log (for the devtools Network tab).
pub fn request(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(String, String)],
) -> Result<Response, String> {
    // Accumulate the streamed body into a Vec so the historical buffered `Response` surface is
    // identical. The shared core records the network log exactly once (here), so we pass
    // `log = true` and don't record again.
    request_ext(method, url, body, headers, RequestOpts::default())
}

/// Perform `url` like `request("GET", ...)` but deliver the body INCREMENTALLY: `on_chunk` is
/// called with each block of bytes as it is read from the socket (do not buffer the whole body
/// first). Returns the response metadata once the body is fully read, or Err on failure.
pub fn fetch_streaming(url: &str, on_chunk: &mut dyn FnMut(&[u8])) -> Result<ResponseMeta, String> {
    request_streaming_core(
        "GET",
        url,
        None,
        &[],
        RequestKind::Resource,
        RequestOpts::default(),
        &mut |chunk, _| on_chunk(chunk),
    )
    .map_err(|err| err.message)
}

/// Stream a navigation while retaining the status and safe diagnostic category.
pub fn fetch_navigation(
    url: &str,
    on_chunk: &mut dyn FnMut(&[u8]),
) -> Result<ResponseMeta, RequestFailure> {
    fetch_navigation_until(url, None, on_chunk)
}

/// Stream a navigation with a deadline shared across attempts and retry delays.
pub fn fetch_navigation_until(
    url: &str,
    deadline: Option<std::time::Instant>,
    on_chunk: &mut dyn FnMut(&[u8]),
) -> Result<ResponseMeta, RequestFailure> {
    fetch_navigation_chunks(url, deadline, &mut |chunk, _| on_chunk(chunk))
}

/// Live and cached responses carry the final URL and MIME type when known.
/// Legacy body-only entries and synthetic responses omit the hint.
pub type NavigationSink<'a> = dyn FnMut(&[u8], Option<(&str, &str)>) + 'a;

pub fn fetch_navigation_chunks(
    url: &str,
    deadline: Option<std::time::Instant>,
    on_chunk: &mut NavigationSink<'_>,
) -> Result<ResponseMeta, RequestFailure> {
    navigate_with_body(url, deadline, None, on_chunk)
}

/// URL-encoded, same-origin form submissions use the usual navigation
/// response path but never replay a POST on transport errors.
pub fn navigate_with_body(
    url: &str,
    deadline: Option<std::time::Instant>,
    body: Option<&str>,
    on_chunk: &mut NavigationSink<'_>,
) -> Result<ResponseMeta, RequestFailure> {
    if let Some(body) = body {
        let target = wurl::Url::parse(url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .ok_or_else(|| RequestFailure {
                status: 0,
                category: "url",
                message: "invalid form target".into(),
            })?;
        return request_streaming_core(
            "POST",
            url,
            Some(body.as_bytes()),
            &[
                (
                    "Content-Type".into(),
                    "application/x-www-form-urlencoded".into(),
                ),
                ("Origin".into(), target.origin()),
            ],
            RequestKind::Navigation(deadline),
            RequestOpts::default(),
            on_chunk,
        );
    }
    request_streaming_core(
        "GET",
        url,
        None,
        &[],
        RequestKind::Navigation(deadline),
        RequestOpts::default(),
        on_chunk,
    )
}

type MediaReader = Box<dyn Read + Send + Sync>;

#[derive(Clone, Copy)]
enum RequestKind<'a> {
    Media(&'a OnceLock<MediaReader>),
    Resource,
    PageResource,
    Image { batch: bool },
    Bounded(usize),
    Navigation(Option<std::time::Instant>),
}

const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

// Subresource retries share the original request deadline. A navigation
// has its own caller-supplied deadline and a media stream can outlive it.
fn request_deadline(kind: RequestKind, start: std::time::Instant) -> Option<std::time::Instant> {
    match kind {
        RequestKind::Resource
        | RequestKind::Image { .. }
        | RequestKind::PageResource
        | RequestKind::Bounded(_) => Some(start + REQUEST_TIMEOUT),
        RequestKind::Navigation(end) => end,
        RequestKind::Media(_) => None,
    }
}

// A subresource with an unresolved host should not hold the whole page
// open for another backoff interval. Keep the retry for user navigations.
fn retry_transport(kind: RequestKind, error: ureq::ErrorKind, has_body: bool) -> bool {
    match kind {
        RequestKind::Navigation(_) => !has_body,
        _ => !matches!(error, ureq::ErrorKind::Dns),
    }
}

/// Open an HTTP media body for incremental reads. The consumer owns the
/// socket and can stop before EOF. Never cache a partially consumed body.
pub fn open_media(url: &str) -> Option<Box<dyn Read + Send + Sync>> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let reader = OnceLock::new();
    request_streaming_core(
        "GET",
        url,
        None,
        &[],
        RequestKind::Media(&reader),
        RequestOpts::default(),
        &mut |_, _| {},
    )
    .ok()?;
    reader.into_inner()
}

/// Read a small HTTP resource, stopping at the first byte over budget.
/// Never cache a partial response or materialize an unbounded cache hit.
pub fn fetch_bounded_http(url: &str, limit: usize) -> Option<Vec<u8>> {
    Some(fetch_bounded_http_response(url, limit)?.body)
}

/// Preserve the final URL for media consumers that gate pixel access.
pub fn fetch_bounded_http_response(url: &str, limit: usize) -> Option<Response> {
    bounded_response(url, limit, &[], RequestOpts::default())
}

/// Fetch an anonymous icon. Never forward a validator to a redirect target.
pub fn fetch_icon(
    url: &str,
    limit: usize,
    etag: Option<&str>,
    modified: Option<&str>,
) -> Option<Response> {
    let headers = if let Some(tag) = etag {
        vec![("If-None-Match".into(), tag.to_owned())]
    } else if let Some(date) = modified {
        vec![("If-Modified-Since".into(), date.to_owned())]
    } else {
        Vec::new()
    };
    let opts = RequestOpts {
        allow_error_status: true,
        credentials: false,
        follow_redirects: headers.is_empty(),
    };
    let response = bounded_response(url, limit, &headers, opts)?;
    if !headers.is_empty() && matches!(response.status, 301 | 302 | 303 | 307 | 308) {
        return bounded_response(
            url,
            limit,
            &[],
            RequestOpts {
                follow_redirects: true,
                ..opts
            },
        );
    }
    Some(response)
}

fn bounded_response(
    url: &str,
    limit: usize,
    headers: &[(String, String)],
    opts: RequestOpts,
) -> Option<Response> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let response =
        buffered_request("GET", url, None, headers, RequestKind::Bounded(limit), opts).ok()?;
    (response.body.len() <= limit).then_some(response)
}

/// Respect the network cache switch and isolate custom browser profiles.
pub fn favicon_cache_dir() -> Option<std::path::PathBuf> {
    let root = cache_dir().or_else(|| {
        if std::env::var_os("NET_CACHE_DIR").is_some() {
            return None;
        }
        std::env::var_os("LOCALAPPDATA")
            .map(|d| std::path::PathBuf::from(d).join("dev.imlunahey.browser"))
    })?;
    Some(
        std::env::var_os("BROWSER_STORAGE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or(root)
            .join("favicons-v1"),
    )
}

pub fn http_date_seconds(value: &str) -> Option<u64> {
    parse_cookie_date(value)
}

/// Stream the response and record one network log entry per logical request.
fn request_streaming_core(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(String, String)],
    kind: RequestKind,
    opts: RequestOpts,
    on_chunk: &mut NavigationSink<'_>,
) -> Result<ResponseMeta, RequestFailure> {
    let start = std::time::Instant::now();
    let observer = NetworkObserver::current().0.map(|notify| {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        notify(NetworkRequest {
            id,
            pending: true,
            started: start,
            entry: NetEntry {
                method: method.to_owned(),
                url: url.to_owned(),
                status: 0,
                error: None,
                ok: false,
                duration_ms: 0,
                size: 0,
                content_type: String::new(),
            },
            final_url: String::new(),
            response_headers: Vec::new(),
            body: Vec::new(),
        });
        (id, notify)
    });
    // Count the total bytes streamed (sum of chunk lengths) for the network log.
    let mut total: usize = 0;
    let mut preview = Vec::new();
    let mut result = request_streaming_inner(
        method,
        url,
        body,
        headers,
        kind,
        opts,
        &mut |chunk, hint| {
            total += chunk.len();
            if observer.is_some() {
                const LIMIT: usize = 16 * 1024;
                let take = chunk.len().min(LIMIT - preview.len());
                preview.extend_from_slice(&chunk[..take]);
            }
            on_chunk(chunk, hint);
        },
    );
    // Keep the local error page for a denial with no document to render.
    if matches!(kind, RequestKind::Navigation(_)) && total == 0 {
        if let Ok(meta) = &result {
            if meta.status >= 400 {
                result = Err(RequestFailure {
                    status: meta.status,
                    category: "http",
                    message: format!("HTTP error status {} for {url}", meta.status),
                });
            }
        }
    }
    let (status, ok, ct) = match &result {
        Ok(m) => (
            m.status,
            (200..300).contains(&m.status),
            m.content_type.clone(),
        ),
        Err(err) => (err.status, false, String::new()),
    };
    let entry = NetEntry {
        method: method.to_owned(),
        url: url.to_string(),
        status,
        error: result.as_ref().err().map(|err| err.category),
        ok,
        duration_ms: start.elapsed().as_millis() as u64,
        size: total,
        content_type: ct,
    };
    if let Some((id, observer)) = observer {
        let meta = result.as_ref().ok();
        observer(NetworkRequest {
            id,
            pending: false,
            body: preview,
            entry: entry.clone(),
            started: start,
            final_url: meta.map(|m| m.final_url.clone()).unwrap_or_default(),
            response_headers: meta
                .into_iter()
                .flat_map(|m| &m.headers)
                .filter(|(name, _)| !name.eq_ignore_ascii_case("set-cookie"))
                .take(64)
                .map(|(name, value)| (name.clone(), value.chars().take(1024).collect()))
                .collect(),
        });
    }
    record_net(entry);
    result
}

#[derive(Debug)]
pub struct RequestFailure {
    pub status: u16,
    pub category: &'static str,
    message: String,
}

impl RequestFailure {
    fn http(status: u16, url: &str) -> Self {
        Self {
            status,
            category: "http",
            message: format!("HTTP error status {status} for {url}"),
        }
    }

    pub fn is_connection_error(&self) -> bool {
        // A server that presented an invalid certificate is reachable. Do not
        // fall back to cleartext HTTP when the user omitted the scheme.
        self.category != "certificate" && is_connection_error(&self.message)
    }
}

fn transport_category(
    kind: ureq::ErrorKind,
    cause: Option<&(dyn std::error::Error + 'static)>,
) -> &'static str {
    // ureq exposes rustls handshake failures as a transport error whose
    // source is an io::Error. Inspect the payload, never the URL or message.
    let tls = cause.and_then(|error| {
        error
            .downcast_ref::<std::io::Error>()?
            .get_ref()?
            .downcast_ref::<rustls::Error>()
    });
    if matches!(tls, Some(rustls::Error::InvalidCertificate(_))) {
        return "certificate";
    }
    use ureq::ErrorKind::*;
    match kind {
        Dns => "dns",
        InvalidUrl | UnknownScheme => "url",
        ConnectionFailed => "connection",
        TooManyRedirects => "redirect",
        BadStatus | BadHeader => "protocol",
        InvalidProxyUrl | ProxyConnect | ProxyUnauthorized => "proxy",
        Io => "io",
        _ => "transport",
    }
}

/// Inner request implementation: handles `file://`, the disk cache, and the network send/retry
/// loop, then streams the response body through `on_chunk`. Does NOT touch the network log
/// (that's the caller's job, exactly once per logical request).
fn request_streaming_inner(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(String, String)],
    kind: RequestKind,
    opts: RequestOpts,
    on_chunk: &mut NavigationSink<'_>,
) -> Result<ResponseMeta, RequestFailure> {
    let method_uc = method.to_ascii_uppercase();

    if native_ipfs::selected(url) {
        return native_ipfs::fetch(&method_uc, url, kind, &mut |chunk| on_chunk(chunk, None));
    }

    // HSTS: force https for any http URL whose host is pinned (documents AND subresources), so a
    // pinned host is never contacted over plaintext. No-op for non-http(s) URLs.
    let upgraded = hsts_upgrade(url);
    let url: &str = &upgraded;

    // `about:blank` (and bare `about:`) is the empty initial document every browsing context starts
    // on. There's no network involved — serve a minimal empty HTML document so the engine has a real
    // scriptable `about:blank` (used by new windows / WebDriver sessions before the first navigation).
    if url == "about:blank" || url == "about:" {
        let html = b"<!DOCTYPE html><html><head></head><body></body></html>";
        on_chunk(html, None);
        return Ok(ResponseMeta {
            status: 200,
            status_text: "OK".to_string(),
            content_type: "text/html; charset=utf-8".to_string(),
            final_url: url.to_string(),
            headers: Vec::new(),
            cross_origin_isolated: false,
            verified_ipfs: false,
        });
    }

    if let Some(path) = url.strip_prefix("file://") {
        // file:// is a local read; method/body/headers don't apply. A local read isn't
        // meaningfully chunked, so deliver the whole content in a single `on_chunk` call.
        let resp = fetch_file(path, url).map_err(|message| RequestFailure {
            status: 0,
            category: "file",
            message,
        })?;
        on_chunk(&resp.body, None);
        return Ok(ResponseMeta {
            status: resp.status,
            status_text: resp.status_text,
            content_type: resp.content_type,
            final_url: resp.final_url,
            headers: resp.headers,
            cross_origin_isolated: false,
            verified_ipfs: false,
        });
    }

    let navigation = matches!(kind, RequestKind::Navigation(_));
    let mut cookie_header = if opts.credentials {
        cookies_for_request(url)
    } else {
        String::new()
    };
    // A handler installed during this request belongs to a different context.
    let auth_context = if opts.credentials {
        current_auth_context().map(|(id, _)| id)
    } else {
        None
    };
    // A cached body or a 304 can omit Content-Disposition, even for an HTML
    // attachment. Use the same handler for cache eligibility and handoff.
    let download_handler = navigation.then(current_download_handler).flatten();
    let cache_path = if download_handler.is_none()
        && !matches!(kind, RequestKind::Bounded(_) | RequestKind::Media(_))
        && can_use_body_cache(&method_uc, headers, opts, auth_context)
    {
        cache_path(url)
    } else {
        None
    };
    // Never persist credential-dependent responses in the URL-only disk cache.
    let cache = cache_path
        .as_ref()
        .filter(|_| !navigation || cookie_header.is_empty());
    // Bind credentialed memory entries to the exact cookie and request type.
    let page_resource = matches!(kind, RequestKind::Image { .. } | RequestKind::PageResource);
    let memory_key = cache_path
        .as_deref()
        .filter(|_| url.starts_with("https://") && !url.contains('?'));
    let anonymous = cookie_header.is_empty();
    if let Some((meta, bytes)) = memory_key.and_then(|key| {
        revisit::lookup_scoped(
            key,
            url,
            navigation.then_some(cookie_header.as_str()),
            page_resource.then_some(cookie_header.as_str()),
        )
    }) {
        on_chunk(&bytes, Some((&meta.final_url, &meta.content_type)));
        return Ok(meta);
    }
    if let Some(p) = cache {
        if let Ok(bytes) = std::fs::read(p) {
            // Cache hit. New-format entries carry the post-redirect final URL and content-type in a
            // small header (see the write path) so a cached navigation reports the SAME address as a
            // live one — e.g. en.wikipedia.org/ → /wiki/Main_Page. Legacy (header-less) entries fall
            // back to deriving both from the requested URL, the old behaviour.
            let (final_url, content_type) = deliver_cached_body(url, &bytes, on_chunk);
            return Ok(ResponseMeta {
                status: 200,
                status_text: "OK".to_string(),
                content_type,
                final_url,
                headers: Vec::new(),
                cross_origin_isolated: false,
                verified_ipfs: false,
            });
        }
    }

    // Only an anonymous, cache-enabled plain subresource GET can reuse
    // a missing response. Images can display the response body even on
    // an HTTP error, so a cached status alone cannot satisfy an image GET.
    let missing_key = memory_key.filter(|_| {
        anonymous
            && matches!(kind, RequestKind::Resource | RequestKind::PageResource)
            && !url.contains('@')
            && url.len() <= 4096
    });
    if missing_key.is_some_and(|key| revisit::missing(key, url)) {
        return Err(RequestFailure::http(404, url));
    }

    // Whether this method carries a request body.
    let mut method = method;
    let mut headers = std::borrow::Cow::Borrowed(headers);
    let mut has_body = matches!(method_uc.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");

    // Retry policy is asymmetric, because retry cost differs hugely by failure type:
    //   * Retry rate limits (429) and server failures (5xx) with backoff. A 403
    //     denies access, so surface it without repeating the same request.
    //   * Retry a transient transport failure once, only if there is
    //     still time for a new attempt after backoff.
    let deadline = request_deadline(kind, std::time::Instant::now());
    let remaining = || {
        deadline.map_or(std::time::Duration::MAX, |end| {
            end.saturating_duration_since(std::time::Instant::now())
        })
    };
    // ureq ties redirect policy to the pool. Follow hops explicitly for
    // documents and their page resources, selecting cookies per URL.
    let explicit_redirects =
        navigation || matches!(kind, RequestKind::PageResource | RequestKind::Image { .. });
    let mut conditional =
        memory_key.and_then(|key| revisit::conditional(key, url, navigation, &cookie_header));
    let mut destination = conditional
        .as_ref()
        .map_or_else(|| url.to_owned(), |(meta, _)| meta.final_url.clone());
    let mut redirect_expiry = None;
    let mut credentialed_redirect = None;
    let mut moved_homepage = None;
    let mut temporary_target = None;
    // Cache only the permanent HTTP hop, never the response it points at.
    // The destination can rotate cookies on every visit. Reselect them
    // for its current (possibly HSTS-upgraded) URL on every request.
    let http_alias = cache_path
        .as_deref()
        .filter(|_| navigation && url.starts_with("http://") && !url.contains(['?', '@', '#']));
    if let Some(next) = http_alias.and_then(|key| revisit::http_destination(key, url)) {
        destination = next;
        cookie_header = cookies_for_request(&destination);
    }
    if navigation && anonymous && conditional.is_none() {
        if let Some((next, expires, cookie)) =
            memory_key.and_then(|key| revisit::redirect(key, url))
        {
            cookie_header = cookie;
            // Only canonical aliases may share response bodies or validators.
            redirect_expiry = revisit::canonical_redirect(url, &next).then_some(expires);
            if redirect_expiry.is_none() {
                // Revalidate only the exact destination. A cached alias of
                // that URL must not silently introduce another redirect.
                moved_homepage = self::cache_path(&next);
                conditional = moved_homepage
                    .as_deref()
                    .and_then(|path| revisit::conditional(path, &next, false, ""));
            }
            destination = next;
        }
    }
    let mut redirects = usize::from(destination != url);
    let mut attempt = 0;
    let mut auth = BasicAuth::default();
    let resp = loop {
        let url = destination.as_str();
        let timeout = remaining().min(REQUEST_TIMEOUT);
        if timeout.is_zero() {
            return Err(RequestFailure {
                status: 0,
                category: "timeout",
                message: if navigation {
                    "navigation deadline exceeded"
                } else {
                    "resource deadline exceeded"
                }
                .into(),
            });
        }
        if url.starts_with("https://") {
            prepare_tls();
        }
        // Select the proxy and credentials for each hop. A 401 must challenge
        // the origin that issued it, even after a redirect.
        let manual_redirects = opts.follow_redirects
            && (explicit_redirects || auth_context.is_some() || has_proxy_rules())
            && conditional.is_none();
        let pool = if matches!(kind, RequestKind::Image { batch: true }) {
            AgentPool::ImageBatch
        } else if opts.follow_redirects && !manual_redirects && conditional.is_none() {
            AgentPool::Automatic
        } else {
            AgentPool::Manual
        };
        let ag = agent_for_url(url, pool).map_err(|message| RequestFailure {
            status: 0,
            category: "proxy",
            message,
        })?;
        // A default header is sent only when the caller did not set one of its own (case-insensitive)
        // — an author-supplied `Accept` / `Accept-Language` (e.g. an XHR `setRequestHeader`) must be
        // the only such header on the wire, not be shadowed or duplicated by our default.
        let has = |n: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
        let mut req = ag.request(method, url);
        if let Some((meta, _)) = &conditional {
            if let Some((_, tag)) = meta.headers.iter().find(|(k, _)| k == "etag") {
                req = req.set("If-None-Match", tag);
            } else if let Some((_, date)) = meta.headers.iter().find(|(k, _)| k == "last-modified")
            {
                req = req.set("If-Modified-Since", date);
            }
        }
        // Media reads are paced by playback. Keep the agent's connect and
        // idle-read timeouts, but no deadline for the entire recording.
        if !matches!(kind, RequestKind::Media(_)) {
            req = req.timeout(timeout);
        }
        if !has("User-Agent") {
            req = req.set("User-Agent", browser_identity::user_agent());
        }
        if !has("Accept") {
            req = req.set(
                "Accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            );
        }
        if !has("Accept-Language") {
            let lang = accept_language_override()
                .read()
                .ok()
                .and_then(|guard| guard.clone());
            req = req.set(
                "Accept-Language",
                lang.as_deref().unwrap_or("en-US,en;q=0.9"),
            );
        }
        if !cookie_header.is_empty() {
            req = req.set("Cookie", &cookie_header);
        }
        if opts.credentials && !has("Authorization") {
            if let Some(hdr) = auth.header() {
                req = req.set("Authorization", hdr);
            }
        }
        for (name, value) in headers.iter() {
            // Proxy credentials belong to the transport, never the origin.
            if !name.eq_ignore_ascii_case("Proxy-Authorization") {
                req = req.set(name, value);
            }
        }
        let result = if has_body {
            req.send_bytes(body.unwrap_or(&[]))
        } else {
            req.call()
        };
        let backoff = |a: u32| {
            std::time::Duration::from_millis(match a {
                1 => 200,
                2 => 500,
                _ => 1000,
            })
        };
        if let (Some((cached, bytes)), Ok(response)) = (&conditional, &result) {
            if let Some(meta) = revisit::validated(cached.clone(), response) {
                // Reading to EOF returns this connection to the pool.
                if let Ok(resp) = result {
                    let _ = resp.into_reader().read(&mut [0]);
                }
                on_chunk(bytes, Some((&meta.final_url, &meta.content_type)));
                return Ok(meta);
            }
            revisit::invalidate(bytes);
            conditional = None;
            if (300..400).contains(&response.status()) {
                // Retry unconditionally so no validator follows a redirect.
                continue;
            }
        }
        match result {
            Ok(resp)
                if manual_redirects && matches!(resp.status(), 301 | 302 | 303 | 307 | 308) =>
            {
                auth.accepted();
                let Some(location) = resp.header("Location") else {
                    break resp;
                };
                let next = wurl::Url::parse(url)
                    .and_then(|base| wurl::Url::parse_with_base(location, &base))
                    .ok()
                    .filter(|u| {
                        matches!(u.scheme(), "http" | "https")
                            && u.username().is_empty()
                            && u.password().is_empty()
                            && redirects < 20
                    })
                    .ok_or_else(|| RequestFailure {
                        status: resp.status(),
                        category: "redirect",
                        message: "invalid or excessive redirect".into(),
                    })?;
                let next_url = hsts_upgrade(&next.href()).into_owned();
                let same_origin = || {
                    wurl::Url::parse(url)
                        .and_then(|from| {
                            wurl::Url::parse(&next_url).map(|to| from.origin() == to.origin())
                        })
                        .unwrap_or(false)
                };
                if has_body {
                    if matches!(resp.status(), 301..=303) {
                        method = "GET";
                        headers = std::borrow::Cow::Borrowed(&[]);
                        has_body = false;
                    } else if !same_origin() {
                        return Err(RequestFailure {
                            status: resp.status(),
                            category: "redirect",
                            message: "refused cross-origin form body redirect".into(),
                        });
                    }
                } else if !headers.is_empty() && !same_origin() {
                    // Strip caller credentials permanently, even if a later hop
                    // returns to the initial origin. Jar cookies are reselected below.
                    headers.to_mut().retain(|(name, _)| {
                        !name.eq_ignore_ascii_case("Authorization")
                            && !name.eq_ignore_ascii_case("Proxy-Authorization")
                            && !name.eq_ignore_ascii_case("Cookie")
                    });
                }
                if navigation && redirects == 0 {
                    let target = next.href();
                    if !anonymous && memory_key.is_some() {
                        credentialed_redirect =
                            revisit::credentialed_redirect_expiry(&resp, url, &target)
                                .map(|expires| (cookie_header.clone(), expires));
                    }
                    let canonical = revisit::canonical_redirect(url, &target);
                    if canonical
                        && anonymous
                        && memory_key.is_some()
                        && matches!(resp.status(), 302 | 303 | 307)
                    {
                        temporary_target = self::cache_path(&target);
                    }
                    if let Some(key) = http_alias {
                        if canonical
                            && target.starts_with("http://")
                            && matches!(resp.status(), 301 | 308)
                        {
                            if let Some(expiry) = revisit::expiry(&resp) {
                                revisit::remember_redirect(key, url, &target, expiry);
                            }
                        }
                    }
                    if canonical || revisit::homepage_move(url, &target) {
                        if let (Some(key), Some(expires)) =
                            (memory_key.filter(|_| anonymous), revisit::expiry(&resp))
                        {
                            revisit::remember_redirect(key, url, &target, expires);
                            redirect_expiry = canonical.then_some(expires);
                            if !canonical {
                                moved_homepage = self::cache_path(&target);
                            }
                        }
                    }
                }
                if opts.credentials {
                    for sc in resp.all("set-cookie") {
                        set_cookie_from_http(url, sc);
                    }
                }
                // Creating the reader returns an empty response's connection
                // to the pool without waiting for a redirect body.
                if resp.header("Content-Length") == Some("0") {
                    drop(resp.into_reader());
                }
                destination = next_url;
                cookie_header = if opts.credentials {
                    cookies_for_request(&destination)
                } else {
                    String::new()
                };
                auth = BasicAuth::default();
                // Always request a temporary redirect again. Its exact target
                // can independently have a fresh anonymous representation.
                if redirects == 0 && cookie_header.is_empty() && auth_context.is_none() {
                    if !navigation
                        && anonymous
                        && memory_key.is_some()
                        && destination.starts_with("https://")
                        && !destination.contains(['@', '#'])
                        && destination.len() <= 4096
                    {
                        // Key the image by the complete target, including its
                        // query. Never reuse the redirect itself for this.
                        temporary_target = self::cache_path(&destination);
                    }
                    if let Some((meta, bytes)) = temporary_target
                        .as_deref()
                        .and_then(|key| revisit::redirect_target(key, &destination, navigation))
                    {
                        on_chunk(&bytes, Some((&meta.final_url, &meta.content_type)));
                        return Ok(meta);
                    }
                }
                redirects += 1;
                attempt = 0;
            }
            Ok(resp) => {
                auth.accepted();
                break resp;
            }
            Err(ureq::Error::Status(401, resp))
                if auth_context.is_some()
                    && (navigation || !opts.allow_error_status)
                    && !has("Authorization") =>
            {
                if auth_context.is_some_and(|id| auth.retry(id, url, &resp)) {
                    continue;
                }
                let error_document = matches!(kind, RequestKind::Navigation(_))
                    && resp.header("Content-Type").is_some_and(|ct| {
                        ct.split(';')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .eq_ignore_ascii_case("text/html")
                    });
                if opts.allow_error_status || error_document {
                    break resp;
                }
                return Err(RequestFailure::http(401, url));
            }
            // A 4xx/5xx status. The Fetch model (fetch()/XHR) wants the response itself — return it
            // verbatim, no status-based retry. Other callers keep the historical Err mapping (with a
            // backoff retry for rate-limit/server statuses).
            Err(ureq::Error::Status(code, resp)) => {
                // HTML error documents belong to the responding site. Allow
                // navigation to display them without retrying or treating the
                // same response as a successful subresource.
                let error_document = matches!(kind, RequestKind::Navigation(_))
                    && resp.header("Content-Type").is_some_and(|ct| {
                        ct.split(';')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .eq_ignore_ascii_case("text/html")
                    });
                // Image decoders can display a fallback supplied with a
                // failing HTTP status. Keep the status for observers and
                // never put this body in the success-only resource cache.
                let error_image = matches!(kind, RequestKind::Image { .. })
                    && resp.header("Content-Type").is_some_and(|ct| {
                        ct.trim_start()
                            .get(..6)
                            .is_some_and(|v| v.eq_ignore_ascii_case("image/"))
                    });
                if opts.allow_error_status || error_document || error_image {
                    break resp;
                }
                if !(navigation && has_body)
                    && (code == 429 || code >= 500)
                    && attempt < 3
                    && remaining() > backoff(attempt + 1)
                {
                    attempt += 1;
                    std::thread::sleep(backoff(attempt).min(remaining()));
                    continue;
                }
                if let Some(key) = missing_key.filter(|_| conditional.is_none()) {
                    revisit::remember_missing(key, url, &resp);
                }
                return Err(RequestFailure::http(code, url));
            }
            // Transport/connection error (reset, timeout, DNS): a single quick retry only, so a
            // stalled resource can't multiply an 8s timeout into a minute-long page-load freeze.
            Err(e) => {
                if attempt == 0
                    && retry_transport(kind, e.kind(), has_body)
                    && remaining() > backoff(1)
                {
                    attempt += 1;
                    std::thread::sleep(backoff(attempt).min(remaining()));
                    continue;
                }
                return Err(RequestFailure {
                    status: 0,
                    category: transport_category(e.kind(), std::error::Error::source(&e)),
                    message: format!("request failed: {e}"),
                });
            }
        }
    };

    let status = resp.status();
    let status_text = resp.status_text().to_string();
    // The URL the response actually came from — ureq follows redirects, so this is the post-redirect
    // location (e.g. en.wikipedia.org/ → /wiki/Main_Page). Falls back to the requested URL.
    let final_url = {
        let u = resp.get_url();
        if u.is_empty() {
            url.to_string()
        } else {
            u.to_string()
        }
    };

    if (200..400).contains(&status) {
        revisit::forget_missing(url);
    }

    // Store any Set-Cookie headers from the final response into our shared jar so that
    // document.cookie can see them (and subsequent requests will send them). A non-credentialed
    // request (`opts.credentials == false`) ignores them.
    if opts.credentials {
        for sc in resp.all("set-cookie") {
            // A Set-Cookie response header (HttpOnly honoured), against the URL that sent it
            // (final_url after redirects).
            let _ = set_cookie_from_http(&final_url, sc);
        }
    }

    let content_type = resp
        .header("Content-Type")
        .unwrap_or("application/octet-stream")
        .to_string();

    // Intercept downloadable top-level navigations (`Content-Disposition: attachment` or
    // non-renderable binary MIME types) and stream directly into the registered download handler
    // without touching `on_chunk` or replacing the current page.
    if let Some(handler) = download_handler {
        if (200..300).contains(&status)
            && should_download_navigation(resp.header("Content-Disposition"), &content_type)
        {
            let content_length = resp
                .header("Content-Length")
                .and_then(|v| v.trim().parse::<u64>().ok());
            let suggested_name = resp
                .header("Content-Disposition")
                .and_then(filename_from_content_disposition)
                .unwrap_or_else(|| filename_from_url(&final_url));
            let info = DownloadInfo {
                url: final_url.clone(),
                suggested_name,
                content_type: content_type.clone(),
                content_length,
            };
            if let Some(sink) = handler.start(info) {
                let _ = stream_download_body(resp.into_reader(), content_length, sink);
                return Err(RequestFailure {
                    status,
                    category: DOWNLOAD_HANDOFF_CATEGORY,
                    message: "handed off to download handler".to_string(),
                });
            }
        }
    }

    // Snapshot every response header (lowercased name, duplicate fields combined with `, ` per the
    // Fetch standard) before the response is consumed by `into_reader`. Powers `fetch()`/XHR header
    // access (`Response.headers`, `getResponseHeader`) and the CORS layer that reads
    // `Access-Control-*` off the response.
    let resp_headers: Vec<(String, String)> = resp
        .headers_names()
        .into_iter()
        .map(|name| {
            // Strip leading/trailing HTTP OWS (SP/HT only — not VT/FF/CR/LF) from each field value
            // before combining, exactly as a conformant header parser does. The CORS layer compares
            // `Access-Control-Allow-Origin` byte-for-byte, so e.g. `" *  "` must read back as `"*"`.
            let values = resp
                .all(&name)
                .iter()
                .map(|v| v.trim_matches([' ', '\t']))
                .collect::<Vec<_>>()
                .join(", ");
            (name.to_ascii_lowercase(), values)
        })
        .collect();

    // Cross-origin isolation: COOP `same-origin` + COEP `require-corp`/`credentialless` (first token
    // of each, case-insensitive). Drives `self.crossOriginIsolated` for the loaded document.
    let cross_origin_isolated = {
        let first = |v: Option<&str>| {
            v.unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        };
        let coop = first(resp.header("Cross-Origin-Opener-Policy"));
        let coep = first(resp.header("Cross-Origin-Embedder-Policy"));
        coop == "same-origin" && (coep == "require-corp" || coep == "credentialless")
    };

    // Record HSTS pins, but only from an https response (a header sent over plain http is ignored
    // per the spec, since it could be injected by a network attacker).
    if url.starts_with("https://") {
        if let Some(sts) = resp.header("Strict-Transport-Security") {
            if let Some(host) = host_of(url) {
                hsts::record(&host, sts);
            }
        }
    }

    // Stream the body: read into a fixed buffer and hand each block to `on_chunk` as it arrives,
    // never buffering the whole body here. On a cache MISS we accumulate a copy locally so the
    // disk cache can still be populated after a successful read.
    // The body-only cache cannot replay cookies or revalidate responses.
    let tagged_navigation = navigation
        && memory_key.is_some()
        && redirects == 0
        && final_url == destination
        && revisit::navigation_tag(&resp);
    let want_cache = status == 200
        && cache.is_some()
        && redirects == 0
        && resp.header("Set-Cookie").is_none()
        // A body-only hit would lose the document's script referrer policy.
        && resp.header("Referrer-Policy").is_none()
        && !resp.all("Cache-Control").iter().any(|value| {
            value.split(',').any(|directive| {
                let key = directive.split('=').next().unwrap_or_default().trim();
                key.eq_ignore_ascii_case("no-store")
                    || key.eq_ignore_ascii_case("no-cache")
                    || (navigation && (key.eq_ignore_ascii_case("private")
                        || directive.trim().eq_ignore_ascii_case("max-age=0")))
            })
        });
    let (validator_key, validator_url) = match (redirects, moved_homepage.as_deref()) {
        (1, Some(path)) => (Some(path), destination.as_str()),
        _ => (memory_key, url),
    };
    let mut revalidate = validator_key
        .filter(|_| {
            tagged_navigation
                || !want_cache
                    && anonymous
                    && cookie_header.is_empty()
                    && final_url == destination
                    && revisit::validator(&resp)
        })
        .and_then(|key| {
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
            match redirects {
                0 | 1 if destination == validator_url => Some((key, limit)),
                1 => Some((key, limit.min(redirect_expiry?))),
                _ => None,
            }
        });
    let mut memory_expiry = memory_key.and_then(|_| {
        if want_cache || status != 200 || final_url != destination {
            return None;
        }
        if !anonymous && redirects == 0 && cookies_for_request(url) == cookie_header {
            if let Some(expiry) = revisit::direct_expiry(&resp, navigation, page_resource) {
                return Some(expiry);
            }
        }
        if navigation && !anonymous {
            let expiry = revisit::public_document_expiry(&resp)?;
            // Do not cache across a login, logout or cookie rotation. For
            // a redirect the original request, destination request and both
            // current cookie scopes must all select the same credentials.
            if cookies_for_request(url) != cookie_header {
                return None;
            }
            return match redirects {
                0 => Some(expiry),
                1 => {
                    let (sent, until) = credentialed_redirect?;
                    (sent == cookie_header && cookies_for_request(&destination) == sent)
                        .then_some(expiry.min(until))
                }
                _ => None,
            };
        }
        if !anonymous || !cookie_header.is_empty() {
            return None;
        }
        let expiry = revisit::expiry(&resp)?;
        match redirects {
            1 if temporary_target.is_some()
                && (navigation
                    || (resp.has("Cache-Control") && revisit::is_image(&content_type))) =>
            {
                Some(expiry)
            }
            0 => Some(expiry),
            1 => Some(expiry.min(redirect_expiry?)),
            _ => None,
        }
    });
    if let RequestKind::Media(reader) = kind {
        if status == 200 {
            let _ = reader.set(resp.into_reader());
        }
        return Ok(ResponseMeta {
            status,
            status_text,
            content_type,
            final_url,
            headers: resp_headers,
            cross_origin_isolated,
            verified_ipfs: false,
        });
    }
    let memory_limit = revisit::body_limit(&content_type);
    let mut cache_buf: Vec<u8> = Vec::new();
    // CORS preflight is decided from the status and headers. Do not wait
    // for a body that might never end, even on a rejected preflight.
    let preflight = method == "OPTIONS"
        && headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("access-control-request-method"));
    let cap = match kind {
        _ if preflight => 0,
        RequestKind::Bounded(n) => (n as u64).saturating_add(1).min(MAX_BODY_BYTES),
        _ => MAX_BODY_BYTES,
    };
    let mut reader = resp.into_reader().take(cap);
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            // Many servers (e.g. Python's wptserve) close the TLS connection without sending the
            // `close_notify` alert; rustls reports that as `UnexpectedEof`. The HTTP body has already
            // been received (and streamed via `on_chunk`), so — like real browsers — treat the
            // unclean close as a clean end-of-stream instead of a fatal load error.
            Err(e)
                if e.kind() == std::io::ErrorKind::UnexpectedEof
                    || e.to_string().contains("close_notify") =>
            {
                break;
            }
            Err(e) => {
                return Err(RequestFailure {
                    status,
                    category: "body",
                    message: format!("failed to read body: {e}"),
                })
            }
        };
        if n == 0 {
            break;
        }
        if cache_buf.len() + n > memory_limit {
            memory_expiry = None;
            if tagged_navigation {
                revalidate = None;
            }
        }
        if want_cache || memory_expiry.is_some() || revalidate.is_some() {
            cache_buf.extend_from_slice(&buf[..n]);
        }
        on_chunk(
            &buf[..n],
            (status == 200).then_some((&final_url, &content_type)),
        );
    }

    // Populate the opt-in disk cache on success (GET only). Persist the post-redirect final URL and
    // content-type in a header ahead of the body, so a later cache hit reports the same address (and
    // type) as a live load instead of the requested URL. URLs and content-types never contain a
    // newline, so the line-delimited header is unambiguous.
    if want_cache {
        if let Some(p) = cache {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut entry = Vec::with_capacity(
                CACHE_MAGIC.len() + final_url.len() + content_type.len() + 2 + cache_buf.len(),
            );
            entry.extend_from_slice(CACHE_MAGIC);
            entry.extend_from_slice(final_url.as_bytes());
            entry.push(b'\n');
            entry.extend_from_slice(content_type.as_bytes());
            entry.push(b'\n');
            entry.extend_from_slice(&cache_buf);
            let _ = std::fs::write(p, &entry);
        }
    }

    let meta = ResponseMeta {
        status,
        status_text,
        content_type,
        final_url,
        headers: resp_headers,
        cross_origin_isolated,
        verified_ipfs: false,
    };
    if let (Some(key), Some(expiry)) = (memory_key, memory_expiry) {
        let (key, url) = temporary_target
            .as_deref()
            .map_or((key, url), |path| (path, destination.as_str()));
        revisit::store(
            key,
            url,
            expiry,
            &meta,
            cache_buf,
            (!anonymous).then_some(cookie_header),
        );
    } else if let Some((key, expiry)) = revalidate {
        revisit::remember(
            key,
            validator_url,
            expiry,
            &meta,
            cache_buf,
            tagged_navigation.then_some(cookie_header),
        );
    }
    Ok(meta)
}

/// Root directory of the on-disk HTTP cache. Like other browsers, this defaults to a per-user OS
/// cache location (macOS: `~/Library/Caches/dev.imlunahey.browser/net`) — never the working
/// directory. `NET_CACHE_DIR` overrides it; setting it empty / `off` / `0` disables the cache.
fn cache_dir() -> Option<std::path::PathBuf> {
    match std::env::var("NET_CACHE_DIR") {
        Ok(v) if v.is_empty() || v == "off" || v == "0" => return None,
        Ok(v) => return Some(std::path::PathBuf::from(v)),
        Err(_) => {}
    }
    let home = std::env::var_os("HOME")?;
    Some(std::path::Path::new(&home).join("Library/Caches/dev.imlunahey.browser/net"))
}

/// Magic prefix marking a cache entry that carries a metadata header (final URL + content-type)
/// ahead of the body. The trailing digit is the format version; bump it when the header layout
/// changes so older builds don't misread a newer entry.
const CACHE_MAGIC: &[u8] = b"BRWC2\n";

/// Parse the header of a metadata-carrying cache entry: [`CACHE_MAGIC`], then `final_url\n`, then
/// `content_type\n`, then the raw body. Returns `(final_url, content_type, body_offset)`, or `None`
/// for a legacy (body-only) entry written before the header existed.
fn parse_cache_header(bytes: &[u8]) -> Option<(String, String, usize)> {
    let rest = bytes.strip_prefix(CACHE_MAGIC)?;
    let nl1 = rest.iter().position(|&b| b == b'\n')?;
    let final_url = std::str::from_utf8(&rest[..nl1]).ok()?.to_string();
    let after = &rest[nl1 + 1..];
    let nl2 = after.iter().position(|&b| b == b'\n')?;
    let content_type = std::str::from_utf8(&after[..nl2]).ok()?.to_string();
    let body_offset = CACHE_MAGIC.len() + nl1 + 1 + nl2 + 1;
    Some((final_url, content_type, body_offset))
}

fn deliver_cached_body(
    url: &str,
    bytes: &[u8],
    on_chunk: &mut NavigationSink<'_>,
) -> (String, String) {
    if let Some((final_url, content_type, offset)) = parse_cache_header(bytes) {
        on_chunk(&bytes[offset..], Some((&final_url, &content_type)));
        (final_url, content_type)
    } else {
        on_chunk(bytes, None);
        (url.to_owned(), content_type_from_url(url))
    }
}

/// Scheduling hint for anonymous subresources that need a conditional GET.
/// The actual request still checks cookies, expiry and server confirmation.
pub fn has_resource_validator(url: &str) -> bool {
    cache_path(url).is_some_and(|path| revisit::conditional(&path, url, false, "").is_some())
}

/// Read a previously cached subresource without opening a connection.
pub fn cached_body(url: &str) -> Option<Vec<u8>> {
    cached_body_with_type(url).map(|(body, _)| body)
}

/// Preserve the media type when a caller will reuse a cached response for CSSOM.
pub fn cached_body_with_type(url: &str) -> Option<(Vec<u8>, String)> {
    let path = cache_path(url)?;
    if let Some((meta, bytes)) = revisit::lookup(&path, url) {
        return Some((bytes.to_vec(), meta.content_type));
    }
    let mut bytes = std::fs::read(path).ok()?;
    let (_, content_type, offset) = parse_cache_header(&bytes)?;
    bytes.drain(..offset);
    Some((bytes, content_type))
}

/// Disk-cache file path for `url` (a stable hash of the URL under [`cache_dir`]), or `None` when the
/// cache is disabled or the URL shouldn't be cached.
fn cache_path(url: &str) -> Option<std::path::PathBuf> {
    // Never disk-cache local dev servers (e.g. the WPT runner): they serve mutable content at stable
    // URLs, so a cache hit would mask edits. This includes the WPT hostnames (`web-platform.test` &
    // friends), which resolve to loopback and serve per-run-regenerated tests/endpoints — caching
    // them replays a previous run's body and silently corrupts conformance results.
    if url.contains("://localhost")
        || url.contains("://127.0.0.1")
        || url.contains("://[::1]")
        || url.contains("web-platform.test")
    {
        return None;
    }
    let dir = cache_dir()?;
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // Fold the format version into the key so a layout change (e.g. adding the metadata header)
    // produces fresh filenames — older body-only entries are simply never looked up again, rather
    // than read and misinterpreted (which would resurrect the requested-URL-as-final_url bug).
    CACHE_MAGIC.hash(&mut h);
    browser_identity::user_agent().hash(&mut h);
    url.hash(&mut h);
    Some(dir.join(format!("{:016x}", h.finish())))
}

/// Guess a content type from a URL's file extension (used for cached responses).
fn content_type_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    match path.rsplit('.').next() {
        Some("js") | Some("mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("html") | Some("htm") => "text/html",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// Convert the portion of a `file://` URL after the scheme into a filesystem path. On Windows a
/// `file:///C:/dir/x` URL leaves `/C:/dir/x` here; the leading slash before the drive letter must be
/// removed (`C:/dir/x`) or the OS rejects it (error 123, invalid name). A no-op on Unix.
fn file_url_to_path(path: &str) -> &str {
    #[cfg(windows)]
    {
        let b = path.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            return &path[1..];
        }
    }
    path
}

/// Read a `file://` URL from local disk. `path` is the part after `file://`.
fn fetch_file(path: &str, original: &str) -> Result<Response, String> {
    let path = file_url_to_path(path);
    let body = std::fs::read(path).map_err(|e| format!("failed to read {path}: {e}"))?;
    let content_type = match path.rsplit('.').next() {
        Some("html") | Some("htm") => "text/html",
        Some("css") => "text/css",
        Some("js") => "text/javascript",
        Some("json") => "application/json",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
    .to_string();
    Ok(Response {
        status: 200,
        status_text: "OK".to_string(),
        content_type,
        body,
        final_url: original.to_string(),
        headers: Vec::new(),
    })
}

// ---------------------------------------------------------------------------------------------
// WebSocket client (pure Rust, via `tungstenite`).
//
// Mirrors the async-fetch model: the JS runtime spawns a dedicated thread per socket that runs
// [`ws_run`] for the whole lifetime of the connection. The thread talks to the rest of the engine
// over two `std::sync::mpsc` channels carrying PRIMITIVE tuples only (so the `js` crate never has to
// depend on `net`):
//   * `evt_tx`  — events FROM the socket: `(id, kind, payload)`.
//       kind 0 = open       (payload = negotiated subprotocol)
//       kind 1 = text msg   (payload = the UTF-8 text)
//       kind 2 = binary msg (payload = base64 of the bytes — a binary message is bridged as base64)
//       kind 3 = close      (payload = "code:reason")
//       kind 4 = error      (payload = a human-readable message)
//   * `out_rx`  — outgoing commands TO the socket: `(kind, payload)`.
//       kind 0 = send text   (payload = the text)
//       kind 1 = send binary (payload = base64 of the bytes)
//       kind 2 = close
//
// The loop is a non-blocking poll: drain any queued outgoing commands, attempt one non-blocking
// read, then sleep ~10ms so we never busy-spin. `WouldBlock` from the read is the normal "no data
// yet" case and is ignored.
// ---------------------------------------------------------------------------------------------

use base64::Engine as _;

/// How long to wait for the TCP connect + WebSocket handshake before giving up.
const WS_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Idle sleep between poll iterations so a quiet socket doesn't burn a core.
const WS_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// Run a whole WebSocket connection on the CALLING thread (the engine/Session spawns the thread).
/// Handles both `ws://` and `wss://`. See the module-level comment above for the tuple protocol.
///
/// On a fatal error (connect/handshake failure or a mid-stream socket error) this emits an `error`
/// event (kind 4) followed by a `close` event (kind 3) and returns, so the JS object fires
/// `onerror` then `onclose`. Binary frames are base64-bridged across the primitive channel.
pub fn ws_run(
    url: String,
    id: u64,
    evt_tx: std::sync::mpsc::Sender<(u64, u8, String)>,
    out_rx: std::sync::mpsc::Receiver<(u8, String)>,
) {
    ws_run_with_protocols(url, String::new(), id, evt_tx, out_rx)
}

/// Like [`ws_run`], offering a comma-separated list of WebSocket subprotocols.
pub fn ws_run_with_protocols(
    url: String,
    protocols: String,
    id: u64,
    evt_tx: std::sync::mpsc::Sender<(u64, u8, String)>,
    out_rx: std::sync::mpsc::Receiver<(u8, String)>,
) {
    use tungstenite::Message;

    // Helper: emit error + close, then we're done.
    let fail = |evt_tx: &std::sync::mpsc::Sender<(u64, u8, String)>, msg: String| {
        let _ = evt_tx.send((id, 4, msg));
        let _ = evt_tx.send((id, 3, "1006:".to_string()));
    };

    // --- Connect (bounded). We resolve + connect the TCP socket ourselves with a timeout so a dead
    // host can't hang this thread forever, then let tungstenite do the (TLS +) WS handshake. The
    // read timeout bounds the handshake; we switch to non-blocking once it succeeds.
    let (mut socket, protocol) = match ws_connect(&url, &protocols) {
        Ok(s) => s,
        Err(e) => {
            fail(&evt_tx, e);
            return;
        }
    };

    // Make the underlying TcpStream non-blocking so `read()` returns `WouldBlock` instead of
    // parking the thread (which would stall outgoing sends).
    if let Err(e) = set_ws_nonblocking(socket.get_mut(), true) {
        fail(&evt_tx, format!("failed to set non-blocking: {e}"));
        return;
    }

    // Handshake done: the socket is open.
    let _ = evt_tx.send((id, 0, protocol));

    loop {
        // (a) Flush any queued outgoing commands.
        let mut closing = false;
        loop {
            match out_rx.try_recv() {
                Ok((0, text)) => {
                    if socket.send(Message::Text(text.into())).is_err() {
                        let _ = evt_tx.send((id, 4, "send failed".to_string()));
                        closing = true;
                        break;
                    }
                }
                Ok((1, b64)) => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64.as_bytes())
                        .unwrap_or_default();
                    if socket.send(Message::Binary(bytes.into())).is_err() {
                        let _ = evt_tx.send((id, 4, "send failed".to_string()));
                        closing = true;
                        break;
                    }
                }
                Ok((2, _)) | Ok(_) => {
                    let _ = socket.close(None);
                    closing = true;
                    break;
                }
                // No more queued commands right now.
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                // The sender (the JS object's out-channel) was dropped: the page is gone. Close.
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    closing = true;
                    break;
                }
            }
        }
        let _ = socket.flush();

        // (b) Attempt one non-blocking read.
        match socket.read() {
            Ok(Message::Text(t)) => {
                let _ = evt_tx.send((id, 1, t.to_string()));
            }
            Ok(Message::Binary(b)) => {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&b);
                let _ = evt_tx.send((id, 2, b64));
            }
            Ok(Message::Close(frame)) => {
                let payload = match frame {
                    Some(f) => format!("{}:{}", u16::from(f.code), f.reason),
                    None => "1005:".to_string(),
                };
                let _ = evt_tx.send((id, 3, payload));
                return;
            }
            // Ping/Pong are handled by tungstenite internally on the next send/read; ignore.
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // No data available yet — the normal idle case.
            }
            Err(tungstenite::Error::ConnectionClosed) | Err(tungstenite::Error::AlreadyClosed) => {
                let _ = evt_tx.send((id, 3, "1000:".to_string()));
                return;
            }
            Err(e) => {
                let _ = evt_tx.send((id, 4, format!("{e}")));
                let _ = evt_tx.send((id, 3, "1006:".to_string()));
                return;
            }
        }

        // If we initiated a close above, give the close handshake one read cycle then exit.
        if closing {
            let _ = socket.flush();
            let _ = evt_tx.send((id, 3, "1000:".to_string()));
            return;
        }

        // (c) Don't busy-spin.
        std::thread::sleep(WS_POLL_INTERVAL);
    }
}

/// Connect + run the WebSocket handshake for `url`, with a bounded TCP connect/handshake. Returns
/// the live socket (TLS already negotiated for `wss://`) or an error string.
fn ws_connect(
    url: &str,
    protocols: &str,
) -> Result<
    (
        tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
        String,
    ),
    String,
> {
    use std::net::{TcpStream, ToSocketAddrs};

    let parsed = wurl::Url::parse(url).map_err(|()| "invalid WebSocket URL".to_string())?;
    let host = parsed.hostname();
    if host.is_empty() {
        return Err("WebSocket URL has no host".to_string());
    }
    let port = parsed.port_or_default().unwrap_or(match parsed.scheme() {
        "wss" => 443,
        _ => 80,
    });

    // Resolve + connect with a timeout so a dead host can't hang the thread indefinitely.
    let addrs: Vec<_> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {host}: {e}"))?
        .collect();
    let mut last_err = "no addresses resolved".to_string();
    let mut stream: Option<TcpStream> = None;
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, WS_CONNECT_TIMEOUT) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last_err = format!("connect to {addr} failed: {e}"),
        }
    }
    let stream = stream.ok_or(last_err)?;
    // Bound the handshake reads/writes too (cleared to non-blocking by the caller on success).
    let _ = stream.set_read_timeout(Some(WS_CONNECT_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WS_CONNECT_TIMEOUT));

    use tungstenite::client::IntoClientRequest;
    use tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL;
    let mut request = url.into_client_request().map_err(|e| e.to_string())?;
    request.headers_mut().insert(
        tungstenite::http::header::USER_AGENT,
        tungstenite::http::HeaderValue::from_static(browser_identity::user_agent()),
    );
    if !protocols.is_empty() {
        request.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            tungstenite::http::HeaderValue::from_str(protocols).map_err(|e| e.to_string())?,
        );
    }
    // Use the same test CA configuration as HTTP, with tungstenite defaults otherwise.
    let connector =
        wpt_tls_config().map(|c| tungstenite::Connector::Rustls(std::sync::Arc::new(c)));
    match tungstenite::client_tls_with_config(request, stream, None, connector) {
        Ok((socket, resp)) => {
            let protocol = resp
                .headers()
                .get(SEC_WEBSOCKET_PROTOCOL)
                .and_then(|h| h.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            Ok((socket, protocol))
        }
        Err(e) => Err(format!("WebSocket handshake failed: {e}")),
    }
}

/// Set the underlying `TcpStream` (whether plain or wrapped in rustls) to (non-)blocking mode.
fn set_ws_nonblocking(
    stream: &mut tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
    nonblocking: bool,
) -> std::io::Result<()> {
    match stream {
        tungstenite::stream::MaybeTlsStream::Plain(s) => s.set_nonblocking(nonblocking),
        tungstenite::stream::MaybeTlsStream::Rustls(s) => s.get_mut().set_nonblocking(nonblocking),
        // Other variants aren't reachable with our feature set, but stay non-fatal.
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_offers_hybrid_and_classical_key_exchange() {
        let config = issuers::config().expect("browser TLS configuration");
        let groups = &config.crypto_provider().kx_groups;
        for name in [
            rustls::NamedGroup::X25519MLKEM768,
            rustls::NamedGroup::X25519,
        ] {
            assert!(groups.iter().any(|group| group.name() == name), "{name:?}");
        }
    }

    #[test]
    fn insecure_tls_requires_explicit_opt_in() {
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("FALSE"),
            Some("typo"),
        ] {
            assert!(!insecure_tls_enabled(value), "{value:?}");
        }
        for value in [Some("1"), Some("true"), Some("TRUE")] {
            assert!(insecure_tls_enabled(value), "{value:?}");
        }
    }

    #[test]
    fn invalid_url_is_err() {
        assert!(fetch("not a url").is_err());
        assert!(fetch("http://").is_err());
    }

    // The cookie jar is a process-global; serialize the cookie tests (which clear and mutate it)
    // so they don't interfere when the test runner executes them in parallel.
    pub(super) static COOKIE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn has(cookies: &str, pair: &str) -> bool {
        cookies.split("; ").any(|c| c == pair)
    }

    #[test]
    fn cookie_domain_attribute_matches_host_is_visible() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "https://web-platform.test:8443/cookies/domain/x.html";
        // Domain attribute equal to the host => a (non-host-only) domain cookie.
        assert!(set_cookie(
            page,
            "domain-attribute-matches-host=b; Path=/; Domain=web-platform.test"
        ));
        assert!(has(
            &cookies_for_document(page),
            "domain-attribute-matches-host=b"
        ));
        // ...and it is sent to a subdomain (domain cookie, not host-only).
        let sub = "https://sub.web-platform.test:8443/cookies/resources/list.py";
        assert!(has(
            &cookies_for_request(sub),
            "domain-attribute-matches-host=b"
        ));
    }

    #[test]
    fn cookie_domain_leading_period_stripped_and_equivalent() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "https://web-platform.test:8443/x.html";
        // A leading "." is stripped; with and without it must be the same stored cookie.
        assert!(set_cookie(page, "c=1; Path=/; Domain=.web-platform.test"));
        assert!(set_cookie(page, "c=2; Path=/; Domain=web-platform.test"));
        let doc = cookies_for_document(page);
        assert!(has(&doc, "c=2"), "second value should overwrite: {doc:?}");
        assert!(!has(&doc, "c=1"), "old value should be gone: {doc:?}");
    }

    #[test]
    fn cookie_no_domain_attribute_is_host_only() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "http://web-platform.test:8000/x.html";
        assert!(set_cookie(page, "host-only=b; Path=/"));
        assert!(has(&cookies_for_document(page), "host-only=b"));
        // Host-only: NOT sent to a subdomain.
        let sub = "http://sub.web-platform.test:8000/x";
        assert!(!has(&cookies_for_request(sub), "host-only=b"));
    }

    #[test]
    fn cookie_domain_not_matching_host_is_rejected() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "https://web-platform.test:8443/x.html";
        assert!(!set_cookie(page, "evil=1; Domain=example.com"));
        assert!(cookies_for_document(page).is_empty());
    }

    #[test]
    fn cookie_secure_hidden_on_insecure_origin() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let secure = "https://web-platform.test:8443/x.html";
        assert!(set_cookie(secure, "s=1; Path=/; Secure"));
        assert!(has(&cookies_for_document(secure), "s=1"));
        let insecure = "http://web-platform.test:8000/x.html";
        assert!(!has(&cookies_for_document(insecure), "s=1"));
    }

    #[test]
    fn cookie_expired_in_past_deletes() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "https://web-platform.test:8443/x.html";
        assert!(set_cookie(page, "k=v; Path=/"));
        assert!(has(&cookies_for_document(page), "k=v"));
        // The WPT cleanup form: a past Expires date removes the cookie.
        assert!(set_cookie(
            page,
            "k=0; Path=/; expires=01-jan-1970 00:00:00 GMT"
        ));
        assert!(!has(&cookies_for_document(page), "k=v"));
        assert!(!has(&cookies_for_document(page), "k=0"));
    }

    #[test]
    fn cookie_max_age_zero_deletes() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "https://web-platform.test:8443/x.html";
        assert!(set_cookie(page, "k=v; Path=/"));
        assert!(set_cookie(page, "k=v; Path=/; Max-Age=0"));
        assert!(cookies_for_document(page).is_empty());
    }

    #[test]
    fn cookie_date_parser_handles_common_formats() {
        // Epoch.
        assert_eq!(parse_cookie_date("01-Jan-1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_cookie_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        // A known timestamp: 1994-11-06 08:49:37 UTC = 784111777.
        assert_eq!(
            parse_cookie_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        // Pre-epoch clamps to 0 (reads as already-expired).
        assert_eq!(parse_cookie_date("Tue, 01 Jan 1963 00:00:00 GMT"), Some(0));
        // Garbage => no date.
        assert_eq!(parse_cookie_date("not a date"), None);
    }

    #[test]
    fn cookie_secure_only_over_secure_transport() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let insecure = "http://web-platform.test:8000/x.html";
        // A Secure cookie set from a non-secure origin is rejected.
        assert!(!set_cookie(insecure, "s=1; Path=/; Secure"));
        assert!(cookies_for_document(insecure).is_empty());
        // From a secure origin it is stored.
        let secure = "https://web-platform.test:8443/x.html";
        assert!(set_cookie(secure, "s=1; Path=/; Secure"));
        assert!(has(&cookies_for_document(secure), "s=1"));
    }

    #[test]
    fn cookie_secure_prefix() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let secure = "https://web-platform.test:8443/x.html";
        // __Secure- requires the Secure attribute (case-insensitive prefix).
        assert!(!set_cookie(secure, "__Secure-a=1; Path=/"));
        assert!(!set_cookie(secure, "__SeCuRe-a=1; Path=/"));
        assert!(set_cookie(secure, "__Secure-a=1; Path=/; Secure"));
        assert!(has(&cookies_for_document(secure), "__Secure-a=1"));
        // From a non-secure origin, even with Secure it cannot be set (strict-secure).
        clear_cookies();
        let insecure = "http://web-platform.test:8000/x.html";
        assert!(!set_cookie(insecure, "__Secure-a=1; Path=/; Secure"));
        assert!(cookies_for_document(insecure).is_empty());
    }

    #[test]
    fn cookie_host_prefix() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let secure = "https://web-platform.test:8443/x.html";
        // __Host- requires Secure + Path=/ + no Domain.
        assert!(!set_cookie(secure, "__Host-a=1; Path=/")); // not Secure
        assert!(!set_cookie(
            secure,
            "__Host-a=1; Secure; Path=/; Domain=web-platform.test"
        )); // has Domain
        assert!(!set_cookie(secure, "__Host-a=1; Secure; Path=/foo")); // path not /
        assert!(set_cookie(secure, "__Host-a=1; Secure; Path=/"));
        assert!(has(&cookies_for_document(secure), "__Host-a=1"));
    }

    #[test]
    fn cookie_http_prefix_requires_secure_and_httponly() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let secure = "https://web-platform.test:8443/x.html";
        // __Http- requires Secure + HttpOnly (path may be non-root).
        assert!(!set_cookie_from_http(secure, "__Http-a=1; Secure; Path=/")); // no HttpOnly
        assert!(set_cookie_from_http(
            secure,
            "__Http-a=1; Secure; Path=/; HttpOnly"
        ));
        assert!(set_cookie_from_http(
            secure,
            "__Http-b=1; Secure; Path=/cookies/; HttpOnly"
        ));
        // __Host-Http- additionally requires host-only + Path=/.
        assert!(!set_cookie_from_http(
            secure,
            "__Host-Http-c=1; Secure; Path=/cookies/; HttpOnly"
        )); // path not /
        assert!(set_cookie_from_http(
            secure,
            "__Host-Http-c=1; Secure; Path=/; HttpOnly"
        ));
        // document.cookie can't set HttpOnly, so the __Http- prefixes never apply to it.
        assert!(!set_cookie(secure, "__Http-d=1; Secure; Path=/; HttpOnly"));
    }

    #[test]
    fn cookie_dom_cannot_set_or_overwrite_httponly() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let page = "https://web-platform.test:8443/x.html";
        // HttpOnly set via HTTP is hidden from document.cookie but kept.
        assert!(set_cookie_from_http(page, "k=server; Path=/; HttpOnly"));
        assert!(!has(&cookies_for_document(page), "k=server"));
        // A document.cookie write may not overwrite the HttpOnly cookie.
        assert!(!set_cookie(page, "k=dom; Path=/"));
        assert!(has(&cookies_for_request(page), "k=server"));
        // And document.cookie can't create an HttpOnly cookie — the write is ignored entirely.
        clear_cookies();
        assert!(!set_cookie(page, "j=1; Path=/; HttpOnly"));
        assert!(!has(&cookies_for_document(page), "j=1")); // not stored at all
    }

    #[test]
    fn cookie_samesite_none_requires_secure() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let secure = "https://web-platform.test:8443/x.html";
        // SameSite=None without Secure is rejected; with Secure it is stored.
        assert!(!set_cookie_from_http(secure, "n=1; Path=/; SameSite=None"));
        assert!(set_cookie_from_http(
            secure,
            "n=1; Path=/; SameSite=None; Secure"
        ));
        assert!(has(&cookies_for_document(secure), "n=1"));
        // SameSite=Lax without Secure is fine.
        assert!(set_cookie_from_http(secure, "l=1; Path=/; SameSite=Lax"));
        assert!(has(&cookies_for_document(secure), "l=1"));
    }

    #[test]
    fn cookie_path_scoping() {
        let _g = COOKIE_TEST_LOCK.lock().unwrap();
        clear_cookies();
        let base = "https://web-platform.test:8443";
        assert!(set_cookie(&format!("{base}/a/b.html"), "p=1; Path=/a"));
        assert!(has(
            &cookies_for_document(&format!("{base}/a/c.html")),
            "p=1"
        ));
        assert!(!has(
            &cookies_for_document(&format!("{base}/x/c.html")),
            "p=1"
        ));
    }

    #[test]
    fn fixup_defaults_bare_host_to_https() {
        let f = fixup_url("example.com");
        assert_eq!(f.url, "https://example.com");
        assert!(f.https_defaulted);

        let f = fixup_url("  localhost:8080/x  "); // trims, keeps port + path
        assert_eq!(f.url, "https://localhost:8080/x");
        assert!(f.https_defaulted);
    }

    #[test]
    fn fixup_preserves_explicit_and_authorityless_schemes() {
        for s in [
            "http://httpforever.com",
            "https://example.com",
            "file:///tmp/x.html",
            "about:blank",
            "About:Blank", // scheme match is case-insensitive
            "data:text/html,hi",
            "mailto:a@b.com",
            "view-source:https://example.com",
        ] {
            let f = fixup_url(s);
            assert_eq!(f.url, s.trim());
            assert!(!f.https_defaulted, "{s} must not be marked https-defaulted");
        }
        assert_eq!(fixup_url("   ").url, "");
    }

    #[test]
    fn certificate_rejection_prevents_http_fallback() {
        let cause = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        let failure = RequestFailure {
            status: 0,
            category: transport_category(ureq::ErrorKind::ConnectionFailed, Some(&cause)),
            message: format!("request failed: {cause}"),
        };
        assert_eq!(failure.category, "certificate");
        assert!(!failure.is_connection_error());

        let plain = std::io::Error::other("invalid peer certificate: UnknownIssuer");
        assert_eq!(
            transport_category(ureq::ErrorKind::ConnectionFailed, Some(&plain)),
            "connection"
        );
    }

    #[test]
    fn subresource_retries_share_the_original_timeout() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        for kind in [
            RequestKind::Resource,
            RequestKind::PageResource,
            RequestKind::Image { batch: true },
            RequestKind::Bounded(64),
        ] {
            let end = request_deadline(kind, start).unwrap();
            let after_reset = start + Duration::from_millis(250);
            assert_eq!(
                end.saturating_duration_since(after_reset),
                REQUEST_TIMEOUT - Duration::from_millis(250)
            );
            assert_eq!(
                end.saturating_duration_since(start + REQUEST_TIMEOUT),
                Duration::ZERO
            );
        }
        let navigation = start + Duration::from_secs(30);
        assert_eq!(
            request_deadline(RequestKind::Navigation(Some(navigation)), start),
            Some(navigation)
        );
        assert_eq!(request_deadline(RequestKind::Navigation(None), start), None);
        let reader = OnceLock::new();
        assert_eq!(request_deadline(RequestKind::Media(&reader), start), None);
    }

    #[test]
    fn unresolved_subresources_skip_transport_backoff() {
        use ureq::ErrorKind::{ConnectionFailed, Dns};
        assert!(!retry_transport(RequestKind::Resource, Dns, false));
        assert!(!retry_transport(RequestKind::Bounded(4096), Dns, false));
        assert!(retry_transport(
            RequestKind::Resource,
            ConnectionFailed,
            false
        ));
        assert!(retry_transport(RequestKind::Navigation(None), Dns, false));
        assert!(!retry_transport(RequestKind::Navigation(None), Dns, true));
    }

    #[test]
    fn network_log_distinguishes_dns_and_other_failures() {
        assert_eq!(transport_category(ureq::ErrorKind::Dns, None), "dns");
        assert_eq!(
            transport_category(ureq::ErrorKind::ConnectionFailed, None),
            "connection"
        );
        let url = format!(
            "file:///missing-browser-log-test-{}/absent.css",
            std::process::id()
        );
        assert!(fetch(&url).is_err());
        let row = network_log().into_iter().find(|e| e.url == url).unwrap();
        assert_eq!(row.error, Some("file"));
        assert_eq!(row.status, 0);
        assert!(!row.ok);
    }

    #[test]
    fn inspector_limits_the_preview_without_truncating_the_response() {
        let path = std::env::temp_dir().join(format!("body-preview-{}.txt", std::process::id()));
        let body = vec![b'a'; 64 * 1024];
        std::fs::write(&path, &body).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _scope = NetworkObserver::new(move |request| tx.send(request).unwrap()).enter();
        let response = fetch(&format!("file://{}", path.display())).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(response.body, body);
        let start = rx.try_recv().unwrap();
        let end = rx.try_recv().unwrap();
        assert!(start.pending && start.body.is_empty());
        assert_eq!(start.id, end.id);
        assert_eq!(end.entry.size, body.len());
        assert_eq!(end.body, body[..16 * 1024]);
    }

    #[test]
    fn fetch_negotiates_and_decodes_brotli_scripts() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/module.js", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut advertised = false;
            for line in BufReader::new(&stream).lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    advertised |= name.eq_ignore_ascii_case("accept-encoding")
                        && value.split(',').any(|s| s.trim() == "br");
                }
            }
            // Brotli-compressed "window.ready=true;".
            let body = b"\x1b\x11\x00\x00\xa4\x76\x7a\x52\x91\x42\x06\xa9\x4b\x1b\xf4\x17\x03";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Encoding: br\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
            advertised
        });
        let response = fetch(&url).unwrap();
        assert!(server.join().unwrap());
        assert_eq!(response.body, b"window.ready=true;");
    }

    #[test]
    fn bounded_fetch_rejects_oversize_and_does_not_cache_a_prefix() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/clip.mp4", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nclip",
                    )
                    .unwrap();
            }
        });
        assert_eq!(fetch_bounded_http(&url, 2), None);
        assert_eq!(fetch_bounded_http(&url, 4), Some(b"clip".to_vec()));
        server.join().unwrap();
    }

    #[test]
    fn preflight_finishes_at_headers_without_reading_an_unterminated_body() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for line in BufReader::new(&stream).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n").unwrap();
            // The server withholds EOF until the client has stopped reading.
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
        let result = request(
            "OPTIONS",
            &url,
            None,
            &[("Access-Control-Request-Method".into(), "PUT".into())],
        )
        .unwrap();
        assert_eq!(result.status, 200);
        assert!(result.body.is_empty());
        server.join().unwrap();
    }

    #[test]
    fn sends_one_user_agent_and_respects_explicit_headers() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for expected in [browser_identity::user_agent(), "Test/1"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut agents = Vec::new();
                for line in BufReader::new(&stream).lines() {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("user-agent") {
                            agents.push(value.trim().to_owned());
                        }
                    }
                }
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
                assert_eq!(agents, [expected]);
            }
        });
        fetch(&url).unwrap();
        request("GET", &url, None, &[("uSeR-aGeNt".into(), "Test/1".into())]).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn css_import_and_images_reuse_the_document_socket() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            for (path, body) in [
                ("/", "doc"),
                ("/redirect", ""),
                ("/main.css", "@import 'base.css';"),
                ("/base.css", "body{}"),
                ("/banner.gif", "image"),
            ] {
                let mut lines = BufReader::new(&connection).lines().map(Result::unwrap);
                assert_eq!(lines.next().unwrap(), format!("GET {path} HTTP/1.1"));
                assert!(lines.any(|line| line.is_empty()));
                if path == "/redirect" {
                    write!(connection, "HTTP/1.1 307 Temporary Redirect\r\nLocation: /main.css\r\nContent-Length: 0\r\n\r\n").unwrap();
                    continue;
                }
                write!(connection,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        fetch_navigation(&format!("{origin}/"), &mut |_| {}).unwrap();
        assert_eq!(
            fetch_page_resource(&format!("{origin}/redirect"))
                .unwrap()
                .body,
            b"@import 'base.css';"
        );
        assert_eq!(
            fetch_page_resource(&format!("{origin}/base.css"))
                .unwrap()
                .body,
            b"body{}"
        );
        assert_eq!(
            fetch_page_resource(&format!("{origin}/banner.gif"))
                .unwrap()
                .body,
            b"image"
        );
        server.join().unwrap();
    }

    #[test]
    fn page_resource_reselects_cookies_after_redirect() {
        check_redirect_cookies(|url| fetch_page_resource(url).unwrap().final_url);
        check_redirect_cookies(|url| fetch_batch_image(url).unwrap().final_url);
    }

    #[test]
    fn navigation_selects_cookies_again_after_a_redirect() {
        check_redirect_cookies(|url| fetch_navigation(url, &mut |_| {}).unwrap().final_url);
    }

    fn check_redirect_cookies(fetch_url: impl FnOnce(&str) -> String) {
        use std::io::{BufRead, BufReader, Write};
        let _guard = COOKIE_TEST_LOCK.lock().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let start = format!("{origin}/from/start");
        assert!(set_cookie(&start, "original=1; Path=/from"));
        let server = std::thread::spawn(move || {
            for (cookie, response) in [
                ("original=1", "302 Found\r\nLocation: ../to/end\r\nSet-Cookie: redirected=1; HttpOnly; Path=/to"),
                ("redirected=1", "200 OK"),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let headers = BufReader::new(&stream).lines().map(Result::unwrap)
                    .take_while(|line| !line.is_empty()).collect::<Vec<_>>();
                write!(stream, "HTTP/1.1 {response}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                assert!(headers.iter().any(|h| h.eq_ignore_ascii_case(&format!("Cookie: {cookie}"))), "{headers:?}");
            }
        });
        let final_url = fetch_url(&start);
        assert_eq!(final_url, format!("{origin}/to/end"));
        assert!(!cookies_for_document(&final_url).contains("redirected="));
        server.join().unwrap();
        clear_cookies();
    }

    #[test]
    fn image_requests_preserve_http_error_images_on_both_connections() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fallback.svg", listener.local_addr().unwrap());
        let body = r#"<svg xmlns="http://www.w3.org/2000/svg" width="17" height="29"/>"#;
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Type: Image/SVG+xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        assert!(fetch_page_resource(&url).is_err());
        for fetch in [fetch_page_image, fetch_batch_image] {
            let response = fetch(&url).unwrap();
            assert_eq!(response.status, 404);
            assert_eq!(response.body, body.as_bytes());
        }
        server.join().unwrap();
    }

    #[test]
    fn navigation_streams_html_errors_but_subresources_still_fail() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/error-document", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for body in ["<h1>Missing</h1>", "<h1>Missing</h1>", ""] {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Type: Text/HTML; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut html = Vec::new();
        let meta = fetch_navigation(&url, &mut |chunk| html.extend_from_slice(chunk)).unwrap();
        assert_eq!(meta.status, 404);
        assert_eq!(meta.final_url, url);
        assert_eq!(html, b"<h1>Missing</h1>");
        let row = network_log().into_iter().find(|e| e.url == url).unwrap();
        assert_eq!(row.status, 404);
        assert!(!row.ok);
        assert!(fetch_streaming(&url, &mut |_| panic!("error body leaked")).is_err());
        assert_eq!(
            fetch_navigation(&url, &mut |_| {}).err().unwrap().status,
            404
        );
        server.join().unwrap();
    }

    #[test]
    fn rejected_http_status_is_preserved_without_retrying() {
        // A second request would hit the closed listener and mask the HTTP
        // denial with a transport error.
        for (expected, status) in [(403, "403 Forbidden"), (404, "404 Not Found")] {
            use std::io::{BufRead, BufReader, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/missing.css", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .unwrap();
            });
            let failure = fetch_navigation(&url, &mut |_| {}).err().unwrap();
            assert_eq!(failure.status, expected);
            let row = network_log().into_iter().find(|e| e.url == url).unwrap();
            assert_eq!(row.error, Some("http"));
            assert_eq!(row.status, expected);
            assert!(!row.ok);
            server.join().unwrap();
        }
    }

    #[test]
    fn connection_errors_are_distinguished_from_statuses() {
        assert!(is_connection_error("request failed: connection refused"));
        assert!(!is_connection_error("HTTP error status 404 for https://x"));
        assert!(!is_connection_error("failed to read body: reset"));
    }

    #[test]
    fn host_of_extracts_host_without_port_or_userinfo() {
        assert_eq!(
            host_of("https://Example.COM/path").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            host_of("http://user:pw@example.com:8080/x").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            host_of("https://example.com.").as_deref(),
            Some("example.com")
        ); // trailing dot
        assert_eq!(host_of("https://[::1]:443/x"), None); // IPv6 literal: no HSTS
        assert_eq!(host_of("about:blank"), None);
    }

    #[test]
    fn hsts_records_pins_and_covers_subdomains() {
        // Use an isolated in-memory store (no persistence) for the test.
        std::env::set_var("NET_CACHE_DIR", "off");
        let host = "hsts-test-example.invalid";
        let sub = "deep.sub.hsts-test-example.invalid";
        assert!(!hsts::is_pinned(host));

        hsts::record(host, "max-age=31536000; includeSubDomains");
        assert!(hsts::is_pinned(host));
        assert!(hsts::is_pinned(sub)); // includeSubDomains covers descendants
        assert!(hsts_pinned_url(&format!("http://{host}/x")));

        // hsts_upgrade rewrites http→https for a pinned host, leaves https/others alone.
        assert_eq!(
            hsts_upgrade(&format!("http://{host}/x")),
            format!("https://{host}/x")
        );
        assert_eq!(
            hsts_upgrade("http://not-pinned.invalid/x"),
            "http://not-pinned.invalid/x"
        );

        // max-age=0 clears the pin.
        hsts::record(host, "max-age=0");
        assert!(!hsts::is_pinned(host));
        assert!(!hsts::is_pinned(sub));
    }

    #[test]
    fn missing_file_is_err() {
        assert!(fetch("file:///nonexistent/path/xyz.html").is_err());
    }

    #[test]
    fn body_cap_exceeds_4gib() {
        // Tabs are not capped at 4 GiB; the body backstop must sit comfortably above it.
        const _: () = assert!(MAX_BODY_BYTES > 4 * 1024 * 1024 * 1024);
    }

    #[test]
    fn request_get_delegates_to_file_read() {
        // `request("GET", file://…)` reads local disk exactly like `fetch` (delegation path).
        let mut path = std::env::temp_dir();
        path.push(format!("net_request_test_{}.txt", std::process::id()));
        std::fs::write(&path, b"hello body").unwrap();
        let url = format!("file://{}", path.display());
        let r = request("GET", &url, None, &[]).expect("file read");
        assert_eq!(r.body, b"hello body");
        // fetch() delegates to request("GET", …): identical result.
        let r2 = fetch(&url).expect("fetch delegate");
        assert_eq!(r2.body, b"hello body");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn request_post_to_file_is_read() {
        // Non-GET to file:// still reads (method/body ignored for local files); proves the
        // method/body/headers plumbing compiles and routes through `request`.
        let mut path = std::env::temp_dir();
        path.push(format!("net_request_post_{}.txt", std::process::id()));
        std::fs::write(&path, b"payload").unwrap();
        let url = format!("file://{}", path.display());
        let headers = vec![("Content-Type".to_string(), "text/plain".to_string())];
        let r = request("POST", &url, Some(b"ignored"), &headers).expect("file read");
        assert_eq!(r.body, b"payload");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn fetch_streaming_file_concatenates_to_contents() {
        // Streaming a file:// URL: concatenated chunks equal the file, status is 200.
        let mut path = std::env::temp_dir();
        path.push(format!("net_stream_small_{}.txt", std::process::id()));
        std::fs::write(&path, b"streamed contents").unwrap();
        let url = format!("file://{}", path.display());

        let mut acc = Vec::new();
        let meta =
            fetch_streaming(&url, &mut |chunk| acc.extend_from_slice(chunk)).expect("stream");
        assert_eq!(acc, b"streamed contents");
        assert_eq!(meta.status, 200);
        assert_eq!(meta.final_url, url);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn body_cache_only_serves_plain_gets() {
        let plain = RequestOpts::default();
        assert!(can_use_body_cache("GET", &[], plain, None));
        assert!(!can_use_body_cache("POST", &[], plain, None));
        let flight = [("RSC".into(), "1".into())];
        assert!(!can_use_body_cache("GET", &flight, plain, None));
        let origin = [("Origin".into(), "https://example.org".into())];
        assert!(!can_use_body_cache("GET", &origin, plain, None));
        // Even a headerless same-origin fetch needs the original HTTP metadata.
        for opts in [
            RequestOpts {
                allow_error_status: true,
                ..plain
            },
            RequestOpts {
                follow_redirects: false,
                ..plain
            },
            RequestOpts {
                credentials: false,
                ..plain
            },
        ] {
            assert!(!can_use_body_cache("GET", &[], opts, None));
        }
    }

    #[test]
    fn auth_context_bypasses_shared_body_cache() {
        let plain = RequestOpts::default();
        {
            let _guard = with_thread_auth_handler(Some(std::sync::Arc::new(|_| None)));
            let context = current_auth_context().map(|(id, _)| id);
            assert!(!can_use_body_cache("GET", &[], plain, context));
        }
        let context = current_auth_context().map(|(id, _)| id);
        assert!(can_use_body_cache("GET", &[], plain, context));
    }

    #[test]
    fn cache_header_round_trips_and_falls_back() {
        // A new-format entry: the header carries the post-redirect URL + content-type, the body
        // follows it byte-for-byte (the redirect target is recovered on a cache hit).
        let mut entry = Vec::new();
        entry.extend_from_slice(CACHE_MAGIC);
        entry.extend_from_slice(b"https://en.wikipedia.org/wiki/Main_Page\n");
        entry.extend_from_slice(b"text/html; charset=utf-8\n");
        entry.extend_from_slice(b"<!doctype html>body");
        let (url, ct, off) = parse_cache_header(&entry).expect("header parses");
        assert_eq!(url, "https://en.wikipedia.org/wiki/Main_Page");
        assert_eq!(ct, "text/html; charset=utf-8");
        assert_eq!(&entry[off..], b"<!doctype html>body");

        let mut delivered = false;
        deliver_cached_body("https://example.org/", &entry, &mut |body, hint| {
            assert_eq!(hint, Some((url.as_str(), ct.as_str())));
            assert_eq!(body, b"<!doctype html>body");
            delivered = true;
        });
        assert!(delivered);
        deliver_cached_body("https://example.org/", b"legacy", &mut |body, hint| {
            assert_eq!(body, b"legacy");
            assert!(hint.is_none());
        });

        // A legacy body-only entry (no magic) → None, so the caller derives both from the requested
        // URL exactly as before. A body that merely starts like the magic but isn't is also legacy.
        assert!(parse_cache_header(b"<!doctype html>raw body").is_none());
        assert!(parse_cache_header(b"BRWC1").is_none());
    }

    #[test]
    fn fetch_streaming_large_file_round_trips() {
        // A body larger than the 32 KiB read buffer. Per the spec, file:// delivers in a single
        // chunk, so we assert the single-chunk accumulation equals the full file contents
        // (kept offline/deterministic — no live network).
        let mut path = std::env::temp_dir();
        path.push(format!("net_stream_large_{}.bin", std::process::id()));
        let data: Vec<u8> = (0..100 * 1024).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let url = format!("file://{}", path.display());

        let mut acc = Vec::new();
        let mut chunks = 0usize;
        let meta = fetch_streaming(&url, &mut |chunk| {
            chunks += 1;
            acc.extend_from_slice(chunk);
        })
        .expect("stream large");
        assert_eq!(acc, data);
        assert_eq!(meta.status, 200);
        // file:// is delivered in exactly one chunk per the spec.
        assert_eq!(chunks, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ws_run_unreachable_emits_error_then_close() {
        // Deterministic + offline: connecting to a port nothing listens on must produce an error
        // event (kind 4) followed by a close event (kind 3) — never an open. This is the same
        // failure path the JS WebSocket relies on to fire onerror/onclose.
        let (evt_tx, evt_rx) = std::sync::mpsc::channel::<(u64, u8, String)>();
        let (_out_tx, out_rx) = std::sync::mpsc::channel::<(u8, String)>();
        ws_run("ws://127.0.0.1:1/".to_string(), 7, evt_tx, out_rx);
        let events: Vec<_> = evt_rx.try_iter().collect();
        assert!(
            events.iter().any(|(_, k, _)| *k == 4),
            "expected an error event, got {events:?}"
        );
        assert!(
            events.iter().any(|(_, k, _)| *k == 3),
            "expected a close event, got {events:?}"
        );
        assert!(
            !events.iter().any(|(_, k, _)| *k == 0),
            "must not open on an unreachable host, got {events:?}"
        );
    }

    #[test]
    fn ws_local_text_and_binary_round_trip() {
        use std::net::TcpListener;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let text = socket.read().unwrap();
            assert_eq!(text, tungstenite::Message::Text("hello 🦀".into()));
            socket.send(text).unwrap();
            let binary = socket.read().unwrap();
            assert_eq!(
                binary,
                tungstenite::Message::Binary(vec![0, 255, 128, 1].into())
            );
            socket.send(binary).unwrap();
            assert!(matches!(
                socket.read().unwrap(),
                tungstenite::Message::Close(_)
            ));
            // Reading Close queues the reply. Dropping the stream before flushing it
            // can let the client observe TCP EOF without a WebSocket close frame.
            assert!(matches!(
                socket.flush(),
                Err(tungstenite::Error::ConnectionClosed)
            ));
        });
        let (events, incoming) = channel();
        let (outgoing, commands) = channel();
        let client =
            std::thread::spawn(move || ws_run(format!("ws://{addr}"), 42, events, commands));
        let receive = || incoming.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(receive(), (42, 0, String::new()));
        outgoing.send((0, "hello 🦀".into())).unwrap();
        assert_eq!(receive(), (42, 1, "hello 🦀".into()));
        let payload = base64::engine::general_purpose::STANDARD.encode([0, 255, 128, 1]);
        outgoing.send((1, payload.clone())).unwrap();
        assert_eq!(receive(), (42, 2, payload));
        outgoing.send((2, String::new())).unwrap();
        let closed = receive();
        assert_eq!(closed.1, 3, "expected a close event, got {closed:?}");
        client.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    #[ignore = "requires network; run manually with --ignored"]
    fn ws_run_echo_round_trips() {
        // Manual/online check against a public echo server. Tolerant: either we round-trip the
        // message, or we cleanly error (no network) — we never hang or panic.
        let (evt_tx, evt_rx) = std::sync::mpsc::channel::<(u64, u8, String)>();
        let (out_tx, out_rx) = std::sync::mpsc::channel::<(u8, String)>();
        let handle = std::thread::spawn(move || {
            ws_run(
                "wss://ws.postman-echo.com/raw".to_string(),
                1,
                evt_tx,
                out_rx,
            );
        });
        // Wait for open (or error), bounded.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        let mut opened = false;
        while std::time::Instant::now() < deadline {
            if let Ok((_, kind, _)) = evt_rx.recv_timeout(std::time::Duration::from_millis(200)) {
                if kind == 0 {
                    opened = true;
                    break;
                }
                if kind == 4 || kind == 3 {
                    // Clean failure (no network): acceptable.
                    let _ = out_tx.send((2, String::new()));
                    let _ = handle.join();
                    return;
                }
            }
        }
        assert!(opened, "did not open within budget");
        let _ = out_tx.send((0, "hello".to_string()));
        let mut echoed = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            if let Ok((_, kind, payload)) =
                evt_rx.recv_timeout(std::time::Duration::from_millis(200))
            {
                if kind == 1 && payload == "hello" {
                    echoed = true;
                    break;
                }
            }
        }
        let _ = out_tx.send((2, String::new()));
        let _ = handle.join();
        assert!(echoed, "echo server did not return our message");
    }

    #[test]
    fn request_get_file_body_unchanged_regression() {
        // Regression: after refactoring `request` to share the streaming core, `request("GET", …)`
        // still returns the full body identical to the file contents.
        let mut path = std::env::temp_dir();
        path.push(format!("net_stream_regression_{}.txt", std::process::id()));
        let data: Vec<u8> = (0..70 * 1024).map(|i| (i % 97) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let url = format!("file://{}", path.display());

        let r = request("GET", &url, None, &[]).expect("file read");
        assert_eq!(r.body, data);
        assert_eq!(r.status, 200);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn http_basic_auth_401_retries_with_credentials() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                if req.contains("Authorization: Basic YWxpY2U6c2VjcmV0") {
                    let body = b"<h1>Welcome Alice</h1>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                } else {
                    let body = b"<h1>401 Unauthorized</h1>";
                    let resp = format!(
                        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"Vault\"\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                }
            }
        });

        let seen = Arc::new(Mutex::new(Vec::<AuthChallenge>::new()));
        let seen_cb = Arc::clone(&seen);
        let _guard = with_thread_auth_handler(Some(Arc::new(move |challenge| {
            seen_cb.lock().unwrap().push(challenge);
            Some(AuthCredentials {
                username: "alice".to_string(),
                password: "secret".to_string(),
            })
        })));

        let url = format!("http://{addr}/secret");
        let mut body = Vec::new();
        let meta = navigate_with_body(&url, None, None, &mut |chunk, _| {
            body.extend_from_slice(chunk);
        })
        .expect("authenticated navigation");
        assert_eq!(meta.status, 200);
        assert_eq!(body, b"<h1>Welcome Alice</h1>");
        let challenges = seen.lock().unwrap();
        assert_eq!(challenges.len(), 1);
        assert_eq!(challenges[0].realm, "Vault");
        assert_eq!(challenges[0].scheme, "Basic");
        assert!(!challenges[0].failed);
        server.join().unwrap();
    }

    #[test]
    fn direct_407_never_prompts_or_forwards_proxy_credentials() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::Arc;

        struct NoDownload;
        impl DownloadHandler for NoDownload {
            fn start(&self, _: DownloadInfo) -> Option<Box<dyn DownloadSink>> {
                panic!("407 must not start a download")
            }
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                for header in BufReader::new(&stream)
                    .lines()
                    .map(Result::unwrap)
                    .take_while(|s| !s.is_empty())
                {
                    assert!(!header.to_ascii_lowercase().contains("authorization:"));
                }
                stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"proxy\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        let _auth = with_thread_auth_handler(Some(Arc::new(|_| panic!("unexpected auth prompt"))));
        let _download = with_thread_download_handler(Some(Arc::new(NoDownload)));
        let headers = [("Proxy-Authorization".into(), "Basic dummy".into())];
        assert!(request("GET", &url, None, &headers).is_err());
        assert!(download_url(&url, None).is_err());
        server.join().unwrap();
    }

    #[test]
    fn basic_auth_waits_for_the_matching_realm_on_each_request() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::Arc;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for status in [
                "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"One\"",
                "200 OK",
                "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"Two\"",
                "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"One\"",
                "200 OK",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let headers: Vec<_> = BufReader::new(&stream)
                    .lines()
                    .map(Result::unwrap)
                    .take_while(|line| !line.is_empty())
                    .collect();
                seen.push(headers.iter().any(|h| h.starts_with("Authorization:")));
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
            seen
        });
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&prompts);
        let _guard = with_thread_auth_handler(Some(Arc::new(move |challenge| {
            log.lock().unwrap().push(challenge.realm.clone());
            (challenge.realm == "One").then(|| AuthCredentials {
                username: "alice".into(),
                password: "example".into(),
            })
        })));
        let first = format!("{origin}/one");
        request("GET", &first, None, &[]).unwrap();
        assert!(request("GET", &format!("{origin}/two"), None, &[]).is_err());
        request("GET", &first, None, &[]).unwrap();
        assert_eq!(server.join().unwrap(), [false, true, false, false, true]);
        assert_eq!(*prompts.lock().unwrap(), ["One", "Two"]);
    }

    #[test]
    fn redirected_auth_challenge_identifies_the_destination() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        let start = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/start", start.local_addr().unwrap());
        let addr = target.local_addr().unwrap();
        let destination = format!("http://{addr}/private");
        let redirect = format!("302 Found\r\nLocation: {destination}");
        let server = std::thread::spawn(move || {
            let challenge = "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"Destination\"";
            for (listener, status) in [(start, redirect.as_str()), (target, challenge)] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                assert!(lines.any(|line| line.is_empty()));
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let seen = Arc::new(OnceLock::new());
        let callback = Arc::clone(&seen);
        let _guard = with_thread_auth_handler(Some(Arc::new(move |challenge| {
            callback.set(challenge).unwrap();
            None
        })));
        assert!(request("GET", &url, None, &[]).is_err());
        server.join().unwrap();
        let challenge = seen.get().unwrap();
        assert_eq!(challenge.url, destination);
        assert_eq!(challenge.port, addr.port());
    }

    #[test]
    fn http_basic_auth_respects_credentials_flag_and_context_isolation() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_auth_headers = Arc::new(Mutex::new(Vec::<bool>::new()));
        let seen_srv = Arc::clone(&seen_auth_headers);
        let server = std::thread::spawn(move || {
            // 1: initial unauthenticated -> 401
            // 2: retry with Basic auth -> 200
            // 3: credentials=false request -> must NOT send Authorization -> 401
            // 4: second handler context -> must NOT reuse first context's cached creds -> 401
            // 5: second context prompts and retries -> 200
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let has_auth = req
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("authorization:"));
                seen_srv.lock().unwrap().push(has_auth);
                if req.contains("Authorization: Basic YWxpY2U6c2VjcmV0") {
                    let body = b"ok-alice";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                } else {
                    let body = b"denied";
                    let resp = format!(
                        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"Iso\"\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                }
            }
        });

        let url = format!("http://{addr}/iso");
        {
            let _guard1 = with_thread_auth_handler(Some(Arc::new(|_| {
                Some(AuthCredentials {
                    username: "alice".to_string(),
                    password: "secret".to_string(),
                })
            })));
            let r1 = request("GET", &url, None, &[]).expect("auth ctx 1");
            assert_eq!(r1.status, 200);
            assert_eq!(r1.body, b"ok-alice");

            // Credentials omitted must never attach cached Authorization or prompt.
            let r_anon = request_ext(
                "GET",
                &url,
                None,
                &[],
                RequestOpts {
                    allow_error_status: true,
                    follow_redirects: true,
                    credentials: false,
                },
            )
            .expect("anon request");
            assert_eq!(r_anon.status, 401);
        }

        // A separate handler context must not inherit cached credentials from the previous context.
        let prompts_ctx2 = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let prompts_cb = Arc::clone(&prompts_ctx2);
        {
            let _guard2 = with_thread_auth_handler(Some(Arc::new(move |_| {
                prompts_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(AuthCredentials {
                    username: "alice".to_string(),
                    password: "secret".to_string(),
                })
            })));
            let r2 = request("GET", &url, None, &[]).expect("auth ctx 2");
            assert_eq!(r2.status, 200);
        }
        assert_eq!(prompts_ctx2.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            *seen_auth_headers.lock().unwrap(),
            vec![false, true, false, false, true]
        );
        server.join().unwrap();
    }

    #[test]
    fn http_401_non_basic_challenge_does_not_prompt_or_send_basic() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 2048];
            let _ = stream.read(&mut req_buf);
            let resp = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"api\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes());
        });

        let called = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called_cb = Arc::clone(&called);
        let _guard = with_thread_auth_handler(Some(Arc::new(move |_| {
            called_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(AuthCredentials {
                username: "u".into(),
                password: "p".into(),
            })
        })));
        let url = format!("http://{addr}/bearer");
        assert!(request("GET", &url, None, &[]).is_err());
        assert_eq!(called.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.join().unwrap();
    }

    #[test]
    fn navigation_attachment_hands_off_to_download_handler() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        struct CaptureSink {
            buf: Arc<Mutex<Vec<u8>>>,
            done: Arc<Mutex<Option<Result<(), String>>>>,
        }
        impl DownloadSink for CaptureSink {
            fn write(&mut self, chunk: &[u8]) -> bool {
                self.buf.lock().unwrap().extend_from_slice(chunk);
                true
            }
            fn finish(self: Box<Self>, result: Result<(), String>) {
                *self.done.lock().unwrap() = Some(result);
            }
        }
        struct CaptureHandler {
            info: Arc<Mutex<Option<DownloadInfo>>>,
            buf: Arc<Mutex<Vec<u8>>>,
            done: Arc<Mutex<Option<Result<(), String>>>>,
        }
        impl DownloadHandler for CaptureHandler {
            fn start(&self, info: DownloadInfo) -> Option<Box<dyn DownloadSink>> {
                *self.info.lock().unwrap() = Some(info);
                Some(Box::new(CaptureSink {
                    buf: Arc::clone(&self.buf),
                    done: Arc::clone(&self.done),
                }))
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 2048];
            let _ = stream.read(&mut req_buf);
            let payload = b"hello-download-bytes";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"report.bin\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(payload);
        });

        let info = Arc::new(Mutex::new(None));
        let buf = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(Mutex::new(None));
        let _guard = with_thread_download_handler(Some(Arc::new(CaptureHandler {
            info: Arc::clone(&info),
            buf: Arc::clone(&buf),
            done: Arc::clone(&done),
        })));

        let url = format!("http://{addr}/download");
        let mut received_chunks = 0usize;
        let err = match navigate_with_body(&url, None, None, &mut |_, _| {
            received_chunks += 1;
        }) {
            Err(e) => e,
            Ok(_) => panic!("expected download handoff error"),
        };
        assert_eq!(err.category, DOWNLOAD_HANDOFF_CATEGORY);
        assert_eq!(received_chunks, 0);
        assert_eq!(buf.lock().unwrap().as_slice(), b"hello-download-bytes");
        assert_eq!(done.lock().unwrap().as_ref(), Some(&Ok(())));
        let dl = info.lock().unwrap().clone().expect("download info");
        assert_eq!(dl.suggested_name, "report.bin");
        assert_eq!(dl.content_length, Some(20));
        server.join().unwrap();
    }

    #[test]
    fn truncated_download_reports_single_error_completion() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        struct CountingSink {
            finishes: Arc<Mutex<Vec<Result<(), String>>>>,
        }
        impl DownloadSink for CountingSink {
            fn write(&mut self, _chunk: &[u8]) -> bool {
                true
            }
            fn finish(self: Box<Self>, result: Result<(), String>) {
                self.finishes.lock().unwrap().push(result);
            }
        }
        struct CountingHandler {
            finishes: Arc<Mutex<Vec<Result<(), String>>>>,
        }
        impl DownloadHandler for CountingHandler {
            fn start(&self, _info: DownloadInfo) -> Option<Box<dyn DownloadSink>> {
                Some(Box::new(CountingSink {
                    finishes: Arc::clone(&self.finishes),
                }))
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 2048];
                let _ = stream.read(&mut req_buf);
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"short.bin\"\r\nContent-Length: 100\r\nConnection: close\r\n\r\n0123456789";
                let _ = stream.write_all(resp.as_bytes());
                // Drop stream immediately without sending the remaining 90 bytes.
            }
        });

        let finishes = Arc::new(Mutex::new(Vec::new()));
        let _guard = with_thread_download_handler(Some(Arc::new(CountingHandler {
            finishes: Arc::clone(&finishes),
        })));

        let url = format!("http://{addr}/short.bin");
        let _ = navigate_with_body(&url, None, None, &mut |_, _| {});
        assert!(download_url(&url, None).is_err());

        let results = finishes.lock().unwrap();
        assert_eq!(results.len(), 2);
        assert!(
            results[0].is_err(),
            "navigation truncated download must fail"
        );
        assert!(results[1].is_err(), "direct truncated download must fail");
        server.join().unwrap();
    }

    #[test]
    fn data_download_preserves_non_utf8_bytes() {
        use std::sync::{Arc, Mutex};
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl DownloadHandler for Capture {
            fn start(&self, info: DownloadInfo) -> Option<Box<dyn DownloadSink>> {
                assert_eq!(info.content_length, Some(2));
                Some(Box::new(Capture(Arc::clone(&self.0))))
            }
        }
        impl DownloadSink for Capture {
            fn write(&mut self, bytes: &[u8]) -> bool {
                self.0.lock().unwrap().extend_from_slice(bytes);
                true
            }
            fn finish(self: Box<Self>, result: Result<(), String>) {
                result.unwrap();
            }
        }
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let _guard = with_thread_download_handler(Some(Arc::new(Capture(Arc::clone(&bytes)))));
        download_url("data:application/octet-stream,%FF%00", None).unwrap();
        assert_eq!(*bytes.lock().unwrap(), [0xff, 0]);
    }

    #[test]
    fn local_proxy_bypass_distinguishes_hostnames_and_ip_literals() {
        let proxy = "http://proxy.example:8080";
        let rules = ProxyRules::parse(proxy, Some("<local>")).unwrap();
        for url in [
            "http://printer/",
            "http://localhost/",
            "http://127.0.0.2/",
            "http://[::1]/",
        ] {
            assert_eq!(rules.proxy_for_url(url), None, "{url}");
        }
        for url in [
            "https://[2001:db8::1]/",
            "http://192.0.2.1/",
            "http://printer.example/",
        ] {
            assert_eq!(rules.proxy_for_url(url), Some(proxy), "{url}");
        }
    }

    fn proxy_test_lock() -> &'static std::sync::Mutex<()> {
        static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }

    #[test]
    fn proxy_rejects_invalid_config_and_routes_redirects_across_bypass_boundary() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        struct ProxyResetGuard;
        impl Drop for ProxyResetGuard {
            fn drop(&mut self) {
                let _ = set_proxy(None, None);
            }
        }
        let _lock = proxy_test_lock().lock().unwrap();
        let _reset = ProxyResetGuard;

        set_accept_language(Some("fr-CA,fr;q=0.9".into()));
        set_accept_language(None);
        assert!(set_proxy(Some("bad_scheme=proxy:8080".into()), None).is_err());
        assert!(set_proxy(Some("http://:invalid:port".into()), None).is_err());
        assert!(set_proxy(Some("ftp://proxy:21".into()), None).is_err());
        for scheme in ["socks4", "socks4a", "socks5", "socks5h"] {
            assert!(set_proxy(Some(format!("{scheme}://proxy:1080")), None).is_err());
        }

        // Origin A (127.0.0.1, bypassed): redirects to http://localhost:<port>/target (non-bypassed).
        let origin_a = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_a_addr = origin_a.local_addr().unwrap();
        // Proxy server: handles the redirected hop to `localhost` and serves `via-proxy`.
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy.local_addr().unwrap();

        let origin_handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = origin_a.accept().unwrap();
                let mut req_buf = [0u8; 2048];
                let _ = stream.read(&mut req_buf);
                let resp = "HTTP/1.1 302 Found\r\nLocation: http://localhost:9/target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let proxy_handle = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            let mut page_socket = None;
            for hop in 0..4 {
                let (mut stream, _) = proxy.accept().unwrap();
                let req = BufReader::new(&stream)
                    .lines()
                    .map(Result::unwrap)
                    .take_while(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    req.starts_with("GET http://localhost:9/target "),
                    "expected proxy-form request, got: {req}"
                );
                if hop == 0 {
                    assert!(req.contains("keep-this"));
                    assert!(!req.contains("origin-only"), "{req}");
                }
                let body = b"via-proxy";
                // Keep the page connection open while accepting the image
                // request to verify the proxy uses a separate image pool.
                let connection = if hop == 2 { "keep-alive" } else { "close" };
                write!(stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n",
                    body.len()
                ).unwrap();
                stream.write_all(body).unwrap();
                if hop == 2 {
                    page_socket = Some(stream);
                }
            }
            drop(page_socket);
        });

        set_proxy(
            Some(format!("http://127.0.0.1:{}", proxy_addr.port())),
            Some("127.0.0.1".into()),
        )
        .expect("valid proxy config");

        let start_url = format!("http://{origin_a_addr}/start");
        let headers = [
            ("aUtHoRiZaTiOn".into(), "Bearer origin-only".into()),
            ("Cookie".into(), "session=origin-only".into()),
            ("X-Test".into(), "keep-this".into()),
        ];
        let resp = request("GET", &start_url, None, &headers).expect("proxied redirect request");
        assert_eq!(resp.body, b"via-proxy");

        struct BufSink(Arc<Mutex<Vec<u8>>>);
        impl DownloadSink for BufSink {
            fn write(&mut self, chunk: &[u8]) -> bool {
                self.0.lock().unwrap().extend_from_slice(chunk);
                true
            }
            fn finish(self: Box<Self>, _result: Result<(), String>) {}
        }
        struct BufHandler(Arc<Mutex<Vec<u8>>>);
        impl DownloadHandler for BufHandler {
            fn start(&self, _info: DownloadInfo) -> Option<Box<dyn DownloadSink>> {
                Some(Box::new(BufSink(Arc::clone(&self.0))))
            }
        }
        let dl_buf = Arc::new(Mutex::new(Vec::new()));
        let _dl_guard =
            with_thread_download_handler(Some(Arc::new(BufHandler(Arc::clone(&dl_buf)))));
        download_url(&start_url, None).expect("proxied redirect download");
        assert_eq!(dl_buf.lock().unwrap().as_slice(), b"via-proxy");

        let resource = fetch_page_resource(&start_url).expect("proxied page resource redirect");
        assert_eq!(resource.body, b"via-proxy");
        let image = fetch_batch_image(&start_url).expect("proxied image batch redirect");
        assert_eq!(image.body, b"via-proxy");

        set_proxy(None, None).expect("clear proxy");
        origin_handle.join().unwrap();
        proxy_handle.join().unwrap();
    }
}
