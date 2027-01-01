//! Short-lived, metadata-preserving cache for static GET responses that
//! cannot be served by the body-only disk cache.
use super::{now_secs, parse_cookie_date, ResponseMeta};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Entry {
    path: PathBuf,
    url: String,
    expires: Instant,
    meta: ResponseMeta,
    bytes: Arc<[u8]>,
    request_cookie: Option<String>,
}
static ENTRIES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());
// Keep the original 64 × 512 KiB aggregate bound. A photograph or font can
// occupy more than one average slot without raising the resident budget.
const BODY_BUDGET: usize = 32 * 1024 * 1024;
pub(super) fn is_image(content_type: &str) -> bool {
    content_type
        .trim_start()
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("image/"))
}

pub(super) fn body_limit(content_type: &str) -> usize {
    if is_image(content_type)
        || content_type
            .trim_start()
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("font/"))
    {
        BODY_BUDGET
    } else {
        512 * 1024
    }
}

fn make_room(entries: &mut VecDeque<Entry>, size: usize, budget: usize) {
    let mut used = entries.iter().map(|e| e.bytes.len()).sum::<usize>();
    while entries.len() >= 64 || used + size > budget {
        let Some(old) = entries.pop_front() else {
            break;
        };
        used -= old.bytes.len();
    }
}

// The redirect and its destination have independent cache policies. A fresh
// redirect can save a hop even when the destination must be fetched each time.
struct Redirect {
    path: PathBuf,
    url: String,
    next: String,
    expires: Instant,
}
static REDIRECTS: Mutex<VecDeque<Redirect>> = Mutex::new(VecDeque::new());

pub(super) fn remember_redirect(path: &Path, url: &str, next: &str, expires: Instant) {
    if let Ok(mut entries) = REDIRECTS.lock() {
        let now = Instant::now();
        entries.retain(|e| e.expires > now && (e.path != path || e.url != url));
        if entries.len() >= 64 {
            entries.pop_front();
        }
        entries.push_back(Redirect {
            path: path.to_owned(),
            url: url.to_owned(),
            next: next.to_owned(),
            expires,
        });
    }
}

fn cached_redirect(path: &Path, url: &str) -> Option<(String, Instant)> {
    let entries = REDIRECTS.lock().ok()?;
    let entry = entries
        .iter()
        .find(|e| e.path == path && e.url == url && e.expires > Instant::now())?;
    Some((entry.next.clone(), entry.expires))
}

// No stored document, credentials or validators accompany an HTTP alias.
// Always let the network process the destination's current response.
pub(super) fn http_destination(path: &Path, url: &str) -> Option<String> {
    let (next, _) = cached_redirect(path, url)?;
    Some(super::hsts_upgrade(&next).into_owned())
}

// Only the source URL must be anonymous to reuse a permanent canonical
// hop. Select the target's cookies again, just as for a live redirect.
pub(super) fn redirect(path: &Path, url: &str) -> Option<(String, Instant, String)> {
    let (next, expires) = cached_redirect(path, url)?;
    let cookie = super::cookies_for_request(&next);
    if !cookie.is_empty() && !canonical_redirect(url, &next) {
        return None;
    }
    Some((next, expires, cookie))
}

// A miss has no reusable body. Keep it separate so neither navigation
// nor cached_body can turn it into an empty successful response.
#[derive(Default)]
struct MissingResources(VecDeque<(PathBuf, String, Instant)>);
static MISSING: Mutex<MissingResources> = Mutex::new(MissingResources(VecDeque::new()));

impl MissingResources {
    fn contains(&self, path: &Path, url: &str, now: Instant) -> bool {
        self.0
            .iter()
            .any(|(p, u, expires)| *expires > now && p == path && u == url)
    }

    fn remember(&mut self, path: &Path, url: &str, expires: Instant) {
        let now = Instant::now();
        self.0
            .retain(|(p, u, end)| *end > now && (p != path || u != url));
        if self.0.len() >= 64 {
            self.0.pop_front();
        }
        self.0.push_back((path.to_owned(), url.to_owned(), expires));
    }
}

pub(super) fn missing(path: &Path, url: &str) -> bool {
    MISSING
        .lock()
        .is_ok_and(|entries| entries.contains(path, url, Instant::now()))
}

pub(super) fn remember_missing(path: &Path, url: &str, resp: &ureq::Response) {
    if resp.status() == 404 && resp.get_url() == url {
        if let Some(end) = expiry(resp) {
            if let Ok(mut entries) = MISSING.lock() {
                entries.remember(path, url, end);
            }
        }
    }
}

pub(super) fn forget_missing(url: &str) {
    if let Ok(mut entries) = MISSING.lock() {
        entries.0.retain(|(_, u, _)| u != url);
    }
}

pub(super) fn clear() {
    if let Ok(mut entries) = MISSING.lock() {
        entries.0.clear();
    }
    if let Ok(mut entries) = REDIRECTS.lock() {
        entries.clear();
    }
    if let Ok(mut entries) = VALIDATORS.lock() {
        entries.clear();
    }
    if let Ok(mut entries) = ENTRIES.lock() {
        entries.clear();
    }
}

pub(super) fn lookup(path: &Path, url: &str) -> Option<(ResponseMeta, Arc<[u8]>)> {
    lookup_for_request(path, url, None)
}

// A cached alias must not introduce a second, unvalidated redirect.
pub(super) fn redirect_target(
    path: &Path,
    url: &str,
    navigation: bool,
) -> Option<(ResponseMeta, Arc<[u8]>)> {
    lookup(path, url).filter(|(meta, _)| {
        meta.final_url == url && meta.status == 200 && (navigation || is_image(&meta.content_type))
    })
}

pub(super) fn lookup_for_request(
    path: &Path,
    url: &str,
    navigation_cookie: Option<&str>,
) -> Option<(ResponseMeta, Arc<[u8]>)> {
    lookup_scoped(path, url, navigation_cookie, None)
}

pub(super) fn lookup_scoped(
    path: &Path,
    url: &str,
    navigation_cookie: Option<&str>,
    image_cookie: Option<&str>,
) -> Option<(ResponseMeta, Arc<[u8]>)> {
    let entries = ENTRIES.lock().ok()?;
    let entry = entries
        .iter()
        .rev()
        .find(|e| e.path == path && e.url == url && e.expires > Instant::now())?;
    // Cookie-bound documents are never exposed to subresources, cached_body
    // or a navigation with different credentials.
    if let Some(cookie) = &entry.request_cookie {
        let selected = if is_image(&entry.meta.content_type) {
            image_cookie
        } else {
            navigation_cookie
        };
        if Some(cookie.as_str()) != selected {
            return None;
        }
        let hit = (entry.meta.clone(), entry.bytes.clone());
        drop(entries);
        // A host-only or path-scoped destination cookie can change while
        // the original URL still selects exactly the cached credentials.
        if hit.0.final_url != url
            && Some(super::cookies_for_request(&hit.0.final_url).as_str()) != selected
        {
            return None;
        }
        return Some(hit);
    }
    let hit = (entry.meta.clone(), entry.bytes.clone());
    drop(entries);
    // Only the empty Cookie variant is stored. A script cookie also
    // changes that variant, even when no server cookie is present.
    let explicit_html = hit
        .0
        .content_type
        .split(';')
        .next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"))
        && hit
            .0
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("cache-control"));
    let server_only = !explicit_html
        && !hit.0.headers.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("vary")
                && value
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("cookie"))
        });
    if !super::collect_cookies(url, true, server_only).is_empty()
        || (hit.0.final_url != url
            && !super::collect_cookies(&hit.0.final_url, true, server_only).is_empty())
    {
        return None;
    }
    Some(hit)
}

pub(super) fn store(
    path: &Path,
    url: &str,
    expires: Instant,
    meta: &ResponseMeta,
    bytes: Vec<u8>,
    request_cookie: Option<String>,
) {
    let mut meta = meta.clone();
    // Set-Cookie was applied once by the network request. Never retain
    // or replay it when navigating back to a fresh representation.
    meta.headers
        .retain(|(key, _)| !key.eq_ignore_ascii_case("set-cookie"));
    if let Ok(mut entries) = ENTRIES.lock() {
        let now = Instant::now();
        entries.retain(|e| e.expires > now && (e.path != path || e.url != url));
        if bytes.len() > BODY_BUDGET {
            return;
        }
        make_room(&mut entries, bytes.len(), BODY_BUDGET);
        entries.push_back(Entry {
            path: path.to_owned(),
            url: url.to_owned(),
            expires,
            meta,
            bytes: bytes.into(),
            request_cookie,
        });
    }
}

// A validator never supplies bytes to lookup() or cached_body(). Only a
// successful conditional GET can authorize replay of a no-cache response.
const VALIDATOR_BUDGET: usize = 32 * 1024 * 1024;
static VALIDATORS: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

/// Only ordinary, header-free HTTPS navigations use this path. The URL,
/// cookie string and all default request fields stay fixed across validation.
/// A 304 with the same tag is required even for a private cache entry.
pub(super) fn navigation_tag(resp: &ureq::Response) -> bool {
    if resp.status() != 200
        || resp.all("ETag").len() != 1
        || [
            "Set-Cookie",
            "Clear-Site-Data",
            "Content-Range",
            "WWW-Authenticate",
        ]
        .iter()
        .any(|h| resp.has(h))
        || resp
            .all("Vary")
            .iter()
            .flat_map(|v| v.split(','))
            .any(|v| v.trim() == "*")
    {
        return false;
    }
    let mut revalidate = false;
    for item in resp.all("Cache-Control").iter().flat_map(|v| v.split(',')) {
        let directive = item.trim();
        if directive
            .split('=')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("no-store")
        {
            return false;
        }
        revalidate |= directive.eq_ignore_ascii_case("no-cache")
            || directive.eq_ignore_ascii_case("max-age=0");
    }
    let tag = resp.header("ETag").unwrap_or_default();
    let opaque = tag.strip_prefix("W/").unwrap_or(tag);
    revalidate
        && opaque
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .is_some_and(|v| v.bytes().all(|b| b.is_ascii_graphic() && b != b'"'))
}

pub(super) fn validator(resp: &ureq::Response) -> bool {
    // Anonymous, unencoded public assets can use the same strict ETag
    // confirmation as documents. Never serve them without a matching 304.
    if resp.has("ETag") {
        let mut public = false;
        for item in resp.all("Cache-Control").iter().flat_map(|v| v.split(',')) {
            if item.trim().eq_ignore_ascii_case("public") {
                public = true;
            } else if !item.trim().eq_ignore_ascii_case("no-cache") {
                return false;
            }
        }
        return public && navigation_tag(resp) && complete_representation(resp);
    }
    resp.status() == 200
        && resp.all("Cache-Control").len() == 1
        && resp
            .header("Cache-Control")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("no-cache"))
        && resp.all("Last-Modified").len() == 1
        && resp
            .header("Last-Modified")
            .and_then(parse_cookie_date)
            .is_some()
        && ![
            "Set-Cookie",
            "Clear-Site-Data",
            "Content-Range",
            "WWW-Authenticate",
        ]
        .iter()
        .any(|h| resp.has(h))
        && complete_representation(resp)
}

fn complete_representation(resp: &ureq::Response) -> bool {
    resp.all("Vary")
        .iter()
        .flat_map(|v| v.split(','))
        .all(|v| v.trim().eq_ignore_ascii_case("accept-encoding"))
        && resp
            .header("Content-Length")
            .and_then(|v| v.parse::<usize>().ok())
            .is_some_and(|n| n > 0 && n <= VALIDATOR_BUDGET)
        && !resp.has("Content-Encoding")
}

pub(super) fn remember(
    path: &Path,
    url: &str,
    expires: Instant,
    meta: &ResponseMeta,
    bytes: Vec<u8>,
    navigation_cookie: Option<String>,
) {
    let size = bytes.len();
    if size == 0 || size > VALIDATOR_BUDGET {
        return;
    }
    // The navigation path stores a complete decoded stream, whose size can
    // differ from the wire Content-Length. Date validators require a match.
    if navigation_cookie.is_none()
        && !meta
            .headers
            .iter()
            .any(|(k, v)| k == "content-length" && v.parse::<usize>().ok() == Some(size))
    {
        return;
    }
    if let Ok(mut entries) = VALIDATORS.lock() {
        let now = Instant::now();
        entries.retain(|e| e.expires > now && (e.path != path || e.url != url));
        make_room(&mut entries, size, VALIDATOR_BUDGET);
        entries.push_back(Entry {
            path: path.to_owned(),
            url: url.to_owned(),
            expires,
            meta: meta.clone(),
            bytes: bytes.into(),
            request_cookie: navigation_cookie,
        });
    }
}

pub(super) fn conditional(
    path: &Path,
    url: &str,
    navigation: bool,
    cookie: &str,
) -> Option<(ResponseMeta, Arc<[u8]>)> {
    let entries = VALIDATORS.lock().ok()?;
    let e = entries
        .iter()
        .find(|e| e.path == path && e.url == url && e.expires > Instant::now())?;
    if let Some(saved) = &e.request_cookie {
        return (navigation && saved == cookie && e.meta.final_url == url)
            .then(|| (e.meta.clone(), e.bytes.clone()));
    }
    if !cookie.is_empty() {
        return None;
    }
    if e.meta.final_url != url && (!navigation || !canonical_redirect(url, &e.meta.final_url)) {
        return None;
    }
    let hit = (e.meta.clone(), e.bytes.clone());
    drop(entries);
    super::cookies_for_request(&hit.0.final_url)
        .is_empty()
        .then_some(hit)
}

pub(super) fn invalidate(bytes: &Arc<[u8]>) {
    if let Ok(mut entries) = VALIDATORS.lock() {
        entries.retain(|e| !Arc::ptr_eq(&e.bytes, bytes));
    }
}

// Changed policy, representation or cookie headers require a normal fetch.
// Refresh the age metadata without dropping the original representation headers.
pub(super) fn validated(mut meta: ResponseMeta, resp: &ureq::Response) -> Option<ResponseMeta> {
    if resp.status() != 304 || resp.get_url() != meta.final_url {
        return None;
    }
    let etag = meta.headers.iter().find(|(name, _)| name == "etag");
    let tagged = etag.is_some();
    if let Some((_, tag)) = etag {
        if resp.all("ETag").len() != 1 || resp.header("ETag")? != tag {
            return None;
        }
    }
    for name in resp.headers_names() {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "connection" | "keep-alive" | "transfer-encoding" => continue,
            // Some servers describe the empty 304 rather than the selected
            // representation. Keep the original length after ETag confirmation.
            "content-length" if tagged && resp.all("Content-Length") == ["0"] => continue,
            // Transport advertisements and per-request trace identifiers
            // can change independently of the selected representation.
            field
                if matches!(
                    field,
                    "date" | "age" | "expires" | "alt-svc" | "x-guploader-uploadid"
                ) || field.ends_with("-request-id") =>
            {
                meta.headers.retain(|(k, _)| k != &name);
                let value = resp.header(&name)?.to_owned();
                meta.headers.push((name, value));
            }
            _ => {
                let value = resp.all(&name).join(", ");
                if !meta.headers.iter().any(|(k, v)| k == &name && v == &value) {
                    return None;
                }
            }
        }
    }
    Some(meta)
}

// A permanent move between HTTPS homepages can save the redirect
// request without allowing the new site's bytes under the old site's key.
// The destination has already been resolved and checked by navigation.
pub(super) fn homepage_move(url: &str, next: &str) -> bool {
    fn host(url: &str) -> Option<&str> {
        let authority = url.strip_prefix("https://")?;
        let host = authority.strip_suffix('/').unwrap_or(authority);
        (!host.is_empty() && !host.contains(['/', '@', ':', '?', '#'])).then_some(host)
    }
    matches!((host(url), host(next)), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
}

// Restrict replay to a single canonicalization. Both URLs still have to
// pass cookie checks, and both responses must be independently fresh.
pub(super) fn canonical_redirect(url: &str, next: &str) -> bool {
    if next.strip_suffix('/') == Some(url) {
        return true;
    }
    let scheme = if url.starts_with("http://") {
        "http://"
    } else {
        "https://"
    };
    let Some(host) = url
        .strip_prefix(scheme)
        .map(|s| s.strip_suffix('/').unwrap_or(s))
    else {
        return false;
    };
    !host.is_empty()
        && !host.contains(['/', '@', ':', '?', '#'])
        && next == format!("{scheme}www.{host}/")
}

// A browser may also reuse explicitly fresh anonymous responses
// without "public". Leave private, no-cache and no-store to the network.
fn explicit_lifetime(resp: &ureq::Response, anonymous_variant: bool) -> Option<u64> {
    let mut public = false;
    let mut lifetime = None;
    for directive in resp.all("Cache-Control").iter().flat_map(|v| v.split(',')) {
        let directive = directive.trim();
        if directive.eq_ignore_ascii_case("public") {
            public = true;
        } else if directive.eq_ignore_ascii_case("immutable") {
            // Immutable applies only while fresh. It supplies no lifetime
            // and cannot override a restrictive directive or upstream Age.
            continue;
        } else if !directive.eq_ignore_ascii_case("must-revalidate") {
            let (name, value) = directive.split_once('=')?;
            let value = value.trim();
            if !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let seconds = value.parse::<u64>().ok()?;
            // Shared caches and stale reuse have separate policies. None
            // of their windows extend or invalidate a fresh max-age hit.
            if ["s-maxage", "stale-while-revalidate", "stale-if-error"]
                .iter()
                .any(|key| name.trim().eq_ignore_ascii_case(key))
            {
                continue;
            }
            if !name.trim().eq_ignore_ascii_case("max-age")
                || lifetime.is_some_and(|old| old != seconds)
            {
                return None;
            }
            lifetime = Some(seconds);
        }
    }
    if public || anonymous_variant {
        lifetime
    } else {
        None
    }
}

// Without an explicit policy only reuse files unchanged for at least a day
// or permanent canonical redirects, with a brief exception for 404s. Never retain an entry for over a minute.
pub(super) fn expiry(resp: &ureq::Response) -> Option<Instant> {
    response_expiry(resp, false)
}

// Never replay a credentialed redirect on its own. Only a permanent
// canonical hop can accompany a fresh, public HTML representation.
pub(super) fn credentialed_redirect_expiry(
    resp: &ureq::Response,
    url: &str,
    next: &str,
) -> Option<Instant> {
    if !matches!(resp.status(), 301 | 308) || !canonical_redirect(url, next) {
        return None;
    }
    response_expiry(resp, true)
}

// For a direct GET with unchanged credentials, an explicit freshness
// lifetime can be honored by this private, cookie-partitioned memory cache.
// Do not extend heuristic freshness or replay a cookie-setting response.
pub(super) fn direct_expiry(
    resp: &ureq::Response,
    navigation: bool,
    page_resource: bool,
) -> Option<Instant> {
    let mime = resp.header("Content-Type")?.split(';').next()?.trim();
    if resp.status() != 200
        || !resp.has("Cache-Control")
        || !(navigation && mime.eq_ignore_ascii_case("text/html")
            || page_resource && is_image(mime))
    {
        return None;
    }
    expiry(resp)
}

// An HTML navigation can refresh cookies while explicitly allowing
// reuse. Require public max-age and all the ordinary freshness checks.
pub(super) fn public_document_expiry(resp: &ureq::Response) -> Option<Instant> {
    if resp.status() != 200
        || !resp
            .header("Content-Type")?
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("text/html")
    {
        return None;
    }
    if !resp.has("Cache-Control") {
        return None;
    }
    response_expiry(resp, true)
}

fn response_expiry(resp: &ureq::Response, cookie_bound: bool) -> Option<Instant> {
    // Only extend eligibility for direct, explicitly cacheable
    // responses. A valid max-age takes precedence over Expires.
    let mime = resp
        .header("Content-Type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let explicit = resp.status() == 200 && resp.has("Cache-Control");
    let document = explicit && mime == "text/html";
    let anonymous_variant = explicit
        && (matches!(mime.as_str(), "text/css" | "text/html")
            || mime.starts_with("image/")
            || mime.starts_with("font/"));
    // A normal document GET never sends React Server Component or
    // router state headers. Requests carrying those headers bypass
    // this cache in can_use_body_cache, so only the absent variant
    // can be stored or matched. Keep rejecting unknown fields and *.
    if (!cookie_bound && resp.has("Set-Cookie"))
        || [
            "Pragma",
            "Content-Range",
            "Clear-Site-Data",
            "WWW-Authenticate",
        ]
        .iter()
        .any(|h| resp.has(h))
        || (!resp.has("Cache-Control") && resp.has("Expires"))
        || resp.all("Vary").iter().flat_map(|v| v.split(',')).any(|v| {
            !(v.trim().eq_ignore_ascii_case("accept-encoding")
                || document
                    && [
                        "RSC",
                        "Next-Router-State-Tree",
                        "Next-Router-Prefetch",
                        "Next-Router-Segment-Prefetch",
                    ]
                    .iter()
                    .any(|name| v.trim().eq_ignore_ascii_case(name))
                || anonymous_variant
                    && (v.trim().eq_ignore_ascii_case("cookie")
                    // Only default GETs with no caller headers reach this cache.
                    // Accept-Language is fixed and Negotiate is always absent.
                    || v.trim().eq_ignore_ascii_case("accept-language")
                    || v.trim().eq_ignore_ascii_case("negotiate")))
        })
    {
        return None;
    }
    // When the origin omits Date, use receipt time. A malformed Date
    // still disqualifies the response, and upstream Age still counts.
    let now = now_secs();
    let date = resp.header("Date").map_or(Some(now), parse_cookie_date)?;
    let age = now
        .saturating_sub(date)
        .max(resp.header("Age").unwrap_or("0").parse().ok()?);
    let ttl = match resp.status() {
        200 if resp.has("Cache-Control") => {
            explicit_lifetime(resp, anonymous_variant && !cookie_bound)?
        }
        // RFC 9110 §15.5.5 allows heuristic freshness for 404. Limit the
        // lifetime even with explicit freshness so newly published files recover.
        404 if resp.has("Cache-Control") => explicit_lifetime(resp, true)?.min(10),
        404 => 10,
        // An explicit max-age also governs anonymous permanent moves.
        // Vary, cookies and the destination's own freshness are checked separately.
        301 | 308 if resp.has("Cache-Control") => explicit_lifetime(resp, true)?,
        _ if resp.has("Cache-Control") => return None,
        // Permanent canonical redirects can already be hours old at a CDN.
        // Allow a day of total age, still capped at one minute locally.
        301 | 308 => 86400,
        200 => {
            let modified = parse_cookie_date(resp.header("Last-Modified")?)?;
            let unchanged = date.saturating_sub(modified);
            if resp.header("Content-Type").is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("text/html")
            }) {
                // A short-lived document can still be fresh on a revisit.
                // Allow 10% of its modification interval, at most a day
                // including upstream age, with the same one-minute local cap.
                (unchanged / 10).min(86400)
            } else if unchanged >= 86400 {
                60
            } else {
                return None;
            }
        }
        _ => return None,
    };
    (ttl > age).then(|| Instant::now() + Duration::from_secs((ttl - age).min(60)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_resources_are_scoped_bounded_and_expire() {
        let now = Instant::now();
        let end = now + Duration::from_secs(10);
        let mut cache = MissingResources::default();
        let key = Path::new("profile/a");
        cache.remember(key, "a", end);
        assert!(cache.contains(key, "a", now));
        assert!(!cache.contains(key, "a", end));
        assert!(!cache.contains(Path::new("other/a"), "a", now));
        assert!(!cache.contains(key, "b", now));
        for n in 0..64 {
            cache.remember(key, &n.to_string(), end);
        }
        assert!(!cache.contains(key, "a", now));
        assert_eq!(cache.0.len(), 64);
    }

    #[test]
    fn missing_resource_freshness_respects_origin_policy_and_age() {
        let lifetime = |headers: &str| {
            let response = format!("HTTP/1.1 404 Not Found\r\n{headers}\r\n\r\n")
                .parse()
                .unwrap();
            expiry(&response)
        };
        assert!(lifetime("").is_some());
        assert!(
            lifetime("Cache-Control: max-age=2").unwrap()
                <= Instant::now() + Duration::from_secs(2)
        );
        for header in [
            "Cache-Control: no-store",
            "Cache-Control: private",
            "Cache-Control: no-cache",
            "Cache-Control: max-age=0",
            "Vary: Cookie",
            "Set-Cookie: a=b",
            "Expires: 0",
            "Age: 10",
            "Cache-Control: max-age=2\r\nAge: 2",
        ] {
            assert!(lifetime(header).is_none(), "{header}");
        }
    }

    #[test]
    fn canonical_redirect_only_adds_slash_or_www_at_root() {
        assert!(canonical_redirect(
            "https://example.org/a",
            "https://example.org/a/"
        ));
        assert!(canonical_redirect(
            "http://example.org/",
            "http://www.example.org/"
        ));
        assert!(!canonical_redirect(
            "http://example.org/",
            "https://www.example.org/"
        ));
        for url in ["https://example.org", "https://example.org/"] {
            assert!(canonical_redirect(url, "https://www.example.org/"));
            for next in [
                "http://www.example.org/",
                "https://www.example.org.evil.test/",
                "https://www.example.org/login",
                "https://www.example.org/?id=1",
            ] {
                assert!(!canonical_redirect(url, next));
            }
        }
        assert!(!canonical_redirect(
            "https://example.org/a",
            "https://www.example.org/a"
        ));
    }

    #[test]
    fn public_assets_require_strict_etag_revalidation() {
        let response = |policy: &str, extra: &str| -> ureq::Response {
            format!("HTTP/1.1 200 OK\r\nCache-Control: {policy}\r\nETag: \"one\"\r\nContent-Length: 3\r\n{extra}\r\n\r\n").parse().unwrap()
        };
        let policy = "public,no-cache";
        let original = response(policy, "Vary: Accept-Encoding");
        assert!(validator(&original));
        assert!(expiry(&original).is_none());
        for other in [
            "private,no-cache",
            "public,no-store,no-cache",
            "public",
            "no-cache",
        ] {
            assert!(!validator(&response(other, "")));
        }
        for extra in [
            "Set-Cookie: id=1",
            "Vary: Cookie",
            "ETag: \"two\"",
            "Content-Encoding: br",
            "Content-Range: bytes 0-2/3",
        ] {
            assert!(!validator(&response(policy, extra)));
        }
    }

    #[test]
    fn navigation_tags_require_matching_request_and_confirmation() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let response = |status, tag: &str, extra: &str| -> ureq::Response {
            format!("HTTP/1.1 {status} OK\r\nCache-Control: private, max-age=0, must-revalidate\r\nETag: {tag}\r\n{extra}\r\n\r\n").parse().unwrap()
        };
        let tag = "W/\"rev1\"";
        assert!(navigation_tag(&response(200, tag, "Vary: Accept, Cookie")));
        for extra in [
            "Set-Cookie: a=b",
            "Vary: *",
            "Cache-Control: no-store",
            "ETag: other",
            "Content-Range: bytes 0-3/4",
        ] {
            assert!(!navigation_tag(&response(200, tag, extra)));
        }
        assert!(!navigation_tag(&response(200, "*", "")));
        let check = response(304, tag, "X-Request-Id: next");
        let url = check.get_url();
        let path = Path::new("cache-test/navigation-tag");
        let meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html".into(),
            final_url: url.into(),
            headers: vec![
                ("etag".into(), tag.into()),
                (
                    "cache-control".into(),
                    "private, max-age=0, must-revalidate".into(),
                ),
            ],
            cross_origin_isolated: false,
            verified_ipfs: false,
        };
        remember(
            path,
            url,
            Instant::now() + Duration::from_secs(60),
            &meta,
            vec![42],
            Some("a=b".into()),
        );
        assert!(lookup(path, url).is_none());
        assert!(conditional(path, url, true, "a=c").is_none());
        assert!(conditional(path, url, false, "a=b").is_none());
        let (hit, bytes) = conditional(path, url, true, "a=b").unwrap();
        assert_eq!(&*bytes, &[42]);
        assert!(validated(hit.clone(), &response(304, "\"rev2\"", "")).is_none());
        assert!(validated(hit.clone(), &response(304, tag, "Set-Cookie: a=c")).is_none());
        assert!(validated(
            hit.clone(),
            &response(304, tag, "Content-Security-Policy: default-src 'none'")
        )
        .is_none());
        let mut saved = hit.clone();
        saved.headers.push(("content-length".into(), "1".into()));
        let refreshed = validated(
            saved.clone(),
            &response(
                304,
                tag,
                "Content-Length: 0\r\nAlt-Svc: h3=\":443\"\r\nX-GUploader-UploadID: next",
            ),
        )
        .unwrap();
        assert!(refreshed
            .headers
            .contains(&("content-length".into(), "1".into())));
        assert!(refreshed
            .headers
            .contains(&("x-guploader-uploadid".into(), "next".into())));
        assert!(validated(saved, &response(304, tag, "Content-Length: 2")).is_none());
        assert!(validated(hit, &check).is_some());
        invalidate(&bytes);
    }

    #[test]
    fn resource_hint_requires_an_exact_anonymous_validator() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let url = "https://image-scheduling.invalid/logo.gif";
        let Some(path) = crate::cache_path(url) else {
            assert!(!crate::has_resource_validator(url));
            return;
        };
        let meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            content_type: "image/gif".into(),
            final_url: url.into(),
            headers: vec![
                ("content-length".into(), "3".into()),
                ("cache-control".into(), "no-cache".into()),
                (
                    "last-modified".into(),
                    "Tue, 20 Oct 2026 01:04:31 GMT".into(),
                ),
            ],
            cross_origin_isolated: false,
            verified_ipfs: false,
        };
        let until = Instant::now() + Duration::from_secs(60);
        remember(&path, url, until, &meta, vec![1, 2, 3], Some("a=b".into()));
        assert!(!crate::has_resource_validator(url));
        remember(&path, url, until, &meta, vec![1, 2, 3], None);
        assert!(crate::has_resource_validator(url));
        assert!(!crate::has_resource_validator(
            "https://image-scheduling.invalid/other.gif"
        ));
        assert!(lookup(&path, url).is_none());
        let (_, bytes) = conditional(&path, url, false, "").unwrap();
        invalidate(&bytes);
        assert!(!crate::has_resource_validator(url));
    }

    #[test]
    fn no_cache_requires_revalidation_and_keeps_the_original_metadata() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let response = |status, extra: &str| -> ureq::Response {
            format!("HTTP/1.1 {status} OK\r\nCache-Control: no-cache\r\nLast-Modified: Tue, 20 Oct 2026 01:04:31 GMT\r\nContent-Length: 3\r\n{extra}\r\n\r\n").parse().unwrap()
        };
        let original = response(200, "");
        assert!(validator(&original));
        assert!(expiry(&original).is_none());
        for extra in [
            "Vary: Cookie",
            "Set-Cookie: id=1",
            "Cache-Control: no-store",
            "Content-Range: bytes 0-2/10",
            "Content-Encoding: gzip",
        ] {
            assert!(!validator(&response(200, extra)));
        }
        let path = Path::new("cache-test/validator");
        let url = "https://example.invalid/";
        let meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            content_type: "image/gif".into(),
            final_url: "https://www.example.invalid/".into(),
            headers: vec![
                ("content-length".into(), "3".into()),
                ("cache-control".into(), "no-cache".into()),
                (
                    "last-modified".into(),
                    "Tue, 20 Oct 2026 01:04:31 GMT".into(),
                ),
            ],
            cross_origin_isolated: false,
            verified_ipfs: false,
        };
        let until = Instant::now() + Duration::from_secs(60);
        remember(path, url, until, &meta, vec![1], None);
        assert!(conditional(path, url, true, "").is_none());
        remember(path, url, until, &meta, vec![1, 2, 3], None);
        assert!(lookup(path, url).is_none());
        assert!(conditional(path, url, false, "").is_none());
        let (mut hit, bytes) = conditional(path, url, true, "").unwrap();
        assert_eq!(&*bytes, &[1, 2, 3]);
        let confirmation = response(304, "Date: Tue, 29 Dec 2026 01:00:00 GMT");
        assert!(validated(hit.clone(), &confirmation).is_none());
        hit.final_url = confirmation.get_url().to_owned();
        assert!(validated(hit.clone(), &response(304, "Vary: Origin")).is_none());
        assert!(validated(hit.clone(), &original).is_none());
        let refreshed = validated(hit, &confirmation).unwrap();
        assert_eq!(refreshed.status, 200);
        assert_eq!(refreshed.content_type, "image/gif");
        assert!(refreshed.headers.iter().any(|(k, _)| k == "date"));
        invalidate(&bytes);
        assert!(conditional(path, url, true, "").is_none());
    }

    #[test]
    fn immutable_assets_still_require_freshness() {
        let fresh = |policy: &str| {
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: font/ttf\r\nCache-Control: public, Immutable, {policy}\r\n\r\n").parse().unwrap();
            expiry(&response).is_some()
        };
        assert!(fresh("max-age=31536000\r\nAge: 5520269"));
        for policy in [
            "must-revalidate",
            "max-age=10\r\nAge: 10",
            "max-age=60, no-cache",
            "max-age=60, no-store",
            "max-age=60, private",
        ] {
            assert!(!fresh(policy), "{policy}");
        }
    }

    #[test]
    fn large_images_and_fonts_share_the_existing_memory_budget() {
        assert!(body_limit("image/jpeg") > 863551);
        assert_eq!(body_limit(" Font/TTF"), BODY_BUDGET);
        assert_eq!(body_limit("font/woff2"), BODY_BUDGET);
        assert_eq!(body_limit("text/html"), 512 * 1024);
        let entry = |n| Entry {
            path: PathBuf::new(),
            url: String::new(),
            expires: Instant::now(),
            meta: ResponseMeta {
                status: 200,
                status_text: String::new(),
                content_type: "image/jpeg".into(),
                final_url: String::new(),
                headers: vec![],
                cross_origin_isolated: false,
                verified_ipfs: false,
            },
            bytes: vec![0; n].into(),
            request_cookie: None,
        };
        let mut entries = VecDeque::from([entry(4), entry(3), entry(2)]);
        make_room(&mut entries, 1, 10);
        assert_eq!(entries.len(), 3);
        make_room(&mut entries, 7, 10);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].bytes.len(), 2);
    }

    #[test]
    fn public_assets_must_still_be_fresh() {
        let eligible = |policy: &str, age: u64| {
            let response: ureq::Response = format!(
                "HTTP/1.1 200 OK\r\nDate: Wed, 22 May 2097 15:24:50 GMT\r\n\
                 Referrer-Policy: strict-origin-when-cross-origin\r\nAge: {age}\r\n\
                 Cache-Control: {policy}\r\n\r\n"
            )
            .parse()
            .unwrap();
            expiry(&response).is_some()
        };
        let public = "Public, max-age=14400, must-revalidate";
        let repeated = "max-age=60, public, max-age=60, s-maxage=120";
        assert!(eligible(repeated, 59));
        assert!(!eligible(repeated, 60));
        assert!(!eligible("public, s-maxage=60", 0));
        for extension in ["Stale-While-Revalidate", "stale-if-error"] {
            let policy = format!("public, max-age=60, {extension}=600");
            assert!(eligible(&policy, 59));
            assert!(!eligible(&policy, 60));
            assert!(!eligible(&format!("public, {extension}=600"), 0));
            assert!(!eligible(&format!("{policy}, no-store"), 0));
            assert!(!eligible(&format!("{policy}, {extension}=-1"), 0));
        }
        assert!(eligible(public, 120));
        assert!(!eligible(public, 14400));
        for policy in [
            "public, max-age=0",
            "max-age=60",
            "public, max-age=60, max-age=30",
            "public, max-age=60, no-cache",
            "public, max-age=60, private",
            "public, max-age=60\r\nCache-Control: no-store",
        ] {
            assert!(!eligible(policy, 0), "{policy}");
        }
    }

    #[test]
    fn explicitly_fresh_responses_can_vary_on_anonymous_cookies() {
        let eligible = |mime: &str, policy: &str, vary: &str| {
            let response: ureq::Response = format!(
                "HTTP/1.1 200 OK\r\nDate: Wed, 22 May 2097 15:24:50 GMT\r\n\
                 Content-Type: {mime}\r\nCache-Control: {policy}\r\nAge: 10\r\n\
                 Expires: Wed, 22 May 2097 15:25:50 GMT\r\nVary: {vary}\r\n\r\n"
            )
            .parse()
            .unwrap();
            expiry(&response).is_some()
        };
        let vary = "Accept-Encoding,cookie";
        assert!(eligible("text/css; charset=utf-8", "max-age=60", vary));
        assert!(eligible("image/svg+xml", "max-age=60", "Cookie"));
        assert!(eligible("text/html; charset=utf-8", "max-age=60", vary));
        assert!(eligible(
            "text/html",
            "public, max-age=60",
            "Accept-Encoding"
        ));
        assert!(eligible("text/html", "max-age=60", "Accept-Encoding"));
        assert!(!eligible("text/html", "max-age=10", "Accept-Encoding"));
        assert!(!eligible(
            "text/html",
            "private, max-age=60",
            "Accept-Encoding"
        ));
        assert!(!eligible(
            "text/html",
            "no-store, max-age=60",
            "Accept-Encoding"
        ));
        assert!(eligible(
            "text/html",
            "max-age=60",
            "Negotiate, Accept-Language, Cookie, Accept-Encoding"
        ));
        assert!(!eligible(
            "text/html",
            "max-age=60",
            "Negotiate, Accept-Language, Origin"
        ));
        assert!(!eligible("text/html", "max-age=60", "Cookie, Origin"));
        assert!(!eligible("text/html", "max-age=60, private", vary));
        assert!(!eligible("text/html", "max-age=10", vary));
        assert!(!eligible("text/css", "max-age=60", "Cookie, Origin"));
        assert!(!eligible("text/css", "max-age=60", "*"));
        for policy in ["max-age=10", "max-age=60, private", "no-store", "no-cache"] {
            assert!(!eligible("text/css", policy, vary));
        }
    }

    #[test]
    fn permanent_homepage_moves_only_reuse_the_redirect() {
        let url = "https://old.example/";
        let next = "https://www.new.example/";
        assert!(homepage_move(url, next));
        assert!(!canonical_redirect(url, next));
        for invalid in [
            "http://old.example/",
            "https://old.example/login",
            "https://old.example/?token=x",
            "https://old.example/#section",
            "https://user@old.example/",
            "https://old.example:8443/",
        ] {
            assert!(!homepage_move(invalid, next));
            assert!(!homepage_move(next, invalid));
        }
        assert!(!homepage_move(url, url));
        for (status, header, allowed) in [
            (301, "", true),
            (308, "", true),
            (301, "Cache-Control: max-age=345600", true),
            (308, "Cache-Control: public, max-age=60", true),
            (302, "Cache-Control: max-age=60", false),
            (301, "Cache-Control: private, max-age=60", false),
            (301, "Cache-Control: max-age=60\r\nAge: 60", false),
            (308, "Cache-Control: max-age=60\r\nVary: Cookie", false),
            (302, "", false),
            (307, "", false),
            (301, "Cache-Control: no-store", false),
            (301, "Set-Cookie: session=x", false),
        ] {
            let response: ureq::Response =
                format!("HTTP/1.1 {status} Redirect\r\nLocation: {next}\r\n{header}\r\n\r\n")
                    .parse()
                    .unwrap();
            assert_eq!(expiry(&response).is_some(), allowed);
        }
    }

    #[test]
    fn redirect_only_reuses_the_hop_within_its_original_lifetime_and_partition() {
        let path = Path::new("redirect-only");
        let url = "https://redirect-only.example/";
        let next = "https://www.redirect-only.example/";
        let until = Instant::now() + Duration::from_secs(30);
        remember_redirect(path, url, next, until);
        assert_eq!(
            redirect(path, url),
            Some((next.into(), until, String::new()))
        );
        assert!(lookup(path, url).is_none());
        assert!(redirect(Path::new("other"), url).is_none());
        assert!(redirect(path, next).is_none());
        remember_redirect(path, url, next, Instant::now());
        assert!(redirect(path, url).is_none());
    }

    #[test]
    fn aged_permanent_redirects_have_bounded_local_freshness() {
        for (age, extra, fresh) in [
            (2400, "", true),
            (86400, "", false),
            (120, "Expires: 0", false),
            (120, "Cache-Control: no-cache", false),
        ] {
            let response = format!("HTTP/1.1 301 Moved Permanently\r\nDate: Wed, 22 May 2097 15:24:50 GMT\r\nAge: {age}\r\n{extra}\r\n\r\n").parse().unwrap();
            let expiry = expiry(&response);
            assert_eq!(expiry.is_some(), fresh);
            assert!(expiry.is_none_or(|t| t <= Instant::now() + Duration::from_secs(60)));
        }
    }

    #[test]
    fn missing_date_uses_receipt_time_and_preserves_upstream_age() {
        let eligible = |status, headers: &str| {
            let response =
                format!("HTTP/1.1 {status} OK\r\nContent-Type: text/html\r\n{headers}\r\n\r\n")
                    .parse()
                    .unwrap();
            expiry(&response).is_some()
        };
        assert!(eligible(301, "Age: 120"));
        assert!(!eligible(301, "Date: invalid"));
        assert!(!eligible(302, "Age: 0"));
        assert!(eligible(
            200,
            "Last-Modified: Tue, 01 Jan 2019 00:00:00 GMT"
        ));
        assert!(!eligible(
            200,
            "Last-Modified: Tue, 01 Jan 2019 00:00:00 GMT\r\nAge: 86400"
        ));
        let policy =
            "Date: Wed, 22 May 2097 15:24:50 GMT\r\nLast-Modified: Wed, 22 May 2097 15:14:50 GMT";
        assert!(eligible(200, &format!("{policy}\r\nAge: 59")));
        assert!(!eligible(200, &format!("{policy}\r\nAge: 60")));
        assert!(!eligible(
            200,
            &format!("{policy}\r\nCache-Control: private")
        ));
    }

    #[test]
    fn heuristic_freshness_respects_policy_and_age() {
        let eligible = |extra: &str| {
            let response: ureq::Response = format!(
                "HTTP/1.1 200 OK\r\nDate: Wed, 22 May 2097 15:24:50 GMT\r\n\
                 Last-Modified: Wed, 22 May 2024 15:24:50 GMT\r\n{extra}\r\n\r\n"
            )
            .parse()
            .unwrap();
            expiry(&response).is_some()
        };
        assert!(eligible("Vary:Accept-Encoding"));
        for header in [
            "Cache-Control:no-store",
            "Cache-Control:no-cache",
            "Set-Cookie:a=b",
            "Vary:Cookie",
            "Age:60",
            "Expires:0",
        ] {
            assert!(!eligible(header), "{header}");
        }
    }

    #[test]
    fn credentialed_canonical_redirect_checks_both_cookie_scopes() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let path = Path::new("cache-test/refresh-alias");
        let url = "https://refresh-alias.example/";
        let next = "https://www.refresh-alias.example/";
        let response = |status, extra: &str| -> ureq::Response {
            format!("HTTP/1.1 {status} Moved\r\nSet-Cookie: region=uk; Domain=refresh-alias.example\r\n{extra}\r\n").parse().unwrap()
        };
        let permanent = response(301, "");
        assert!(expiry(&permanent).is_none());
        assert!(credentialed_redirect_expiry(&permanent, url, "https://other.example/").is_none());
        for resp in [
            response(302, ""),
            response(308, "Cache-Control: no-store\r\n"),
            response(301, "Vary: User-Agent\r\n"),
        ] {
            assert!(credentialed_redirect_expiry(&resp, url, next).is_none());
        }
        let expires = credentialed_redirect_expiry(&permanent, url, next).unwrap();
        let meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html".into(),
            final_url: next.into(),
            headers: vec![("Set-Cookie".into(), "region=uk".into())],
            cross_origin_isolated: false,
            verified_ipfs: false,
        };
        crate::set_cookie_from_http(url, "region=uk; Domain=refresh-alias.example; Path=/");
        store(
            path,
            url,
            expires,
            &meta,
            vec![42],
            Some("region=uk".into()),
        );
        assert!(lookup(path, url).is_none());
        let cookie = Some("region=uk");
        assert!(lookup_for_request(path, url, cookie)
            .unwrap()
            .0
            .headers
            .is_empty());
        crate::set_cookie_from_http(next, "local=1; Path=/");
        assert_eq!(crate::cookies_for_request(url), "region=uk");
        assert!(lookup_for_request(path, url, cookie).is_none());
        crate::set_cookie_from_http(next, "local=; Max-Age=0; Path=/");
        crate::set_cookie_from_http(
            url,
            "region=; Max-Age=0; Domain=refresh-alias.example; Path=/",
        );
    }

    #[test]
    fn redirected_image_reuse_requires_the_exact_fresh_target() {
        let path = Path::new("cache-test/redirect-image");
        let url = "https://images.invalid/draw/?count=2";
        let response: ureq::Response = "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: max-age=300\r\nAge: 100\r\n\r\n".parse().unwrap();
        let mut meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            final_url: url.into(),
            content_type: "image/png".into(),
            headers: vec![("cache-control".into(), "max-age=300".into())],
            cross_origin_isolated: false,
            verified_ipfs: false,
        };
        store(
            path,
            url,
            expiry(&response).unwrap(),
            &meta,
            vec![1, 2],
            None,
        );
        assert_eq!(&*redirect_target(path, url, false).unwrap().1, &[1, 2]);
        assert!(redirect_target(path, "https://images.invalid/draw/?count=3", false).is_none());
        assert!(redirect_target(path, "https://source.invalid/counter", false).is_none());
        meta.content_type = "text/html".into();
        store(
            path,
            url,
            expiry(&response).unwrap(),
            &meta,
            vec![1, 2],
            None,
        );
        assert!(redirect_target(path, url, false).is_none());
        assert!(redirect_target(path, url, true).is_some());
        meta.content_type = "image/png".into();
        meta.final_url = "https://images.invalid/other".into();
        store(
            path,
            url,
            expiry(&response).unwrap(),
            &meta,
            vec![1, 2],
            None,
        );
        assert!(redirect_target(path, url, false).is_none());
        meta.final_url = url.into();
        store(path, url, Instant::now(), &meta, vec![1, 2], None);
        assert!(redirect_target(path, url, false).is_none());
    }

    #[test]
    fn direct_revisits_require_explicit_freshness_and_matching_cookie_and_kind() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let path = Path::new("cache-test/direct-cookie");
        let url = "https://direct-cookie.invalid/";
        for (mime, navigation) in [("image/png", false), ("text/html", true)] {
            let response = |extra: &str| -> ureq::Response {
                format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\n{extra}\r\n\r\n")
                    .parse()
                    .unwrap()
            };
            for extra in [
                "Last-Modified: Wed, 22 May 1996 15:24:50 GMT",
                "Cache-Control: max-age=60, no-store",
                "Cache-Control: private, max-age=60",
                "Cache-Control: max-age=60\r\nAge: 60",
                "Cache-Control: max-age=60\r\nSet-Cookie: changed=1",
                "Cache-Control: max-age=60\r\nVary: *",
            ] {
                assert!(
                    direct_expiry(&response(extra), navigation, !navigation).is_none(),
                    "{extra}"
                );
            }
            let resp = response("Cache-Control: max-age=60");
            assert!(direct_expiry(&resp, !navigation, navigation).is_none());
            let expiry = direct_expiry(&resp, navigation, !navigation).unwrap();
            let meta = ResponseMeta {
                status: 200,
                status_text: "OK".into(),
                final_url: url.into(),
                content_type: mime.into(),
                headers: vec![("cache-control".into(), "max-age=60".into())],
                cross_origin_isolated: false,
                verified_ipfs: false,
            };
            store(path, url, expiry, &meta, vec![42], Some("region=uk".into()));
            assert!(lookup(path, url).is_none());
            for cookie in ["", "region=de", "region=uk"] {
                let same = cookie == "region=uk";
                assert_eq!(
                    lookup_scoped(path, url, Some(cookie), None).is_some(),
                    same && navigation
                );
                assert_eq!(
                    lookup_scoped(path, url, None, Some(cookie)).is_some(),
                    same && !navigation
                );
            }
        }
    }

    #[test]
    fn public_html_refresh_is_isolated_to_the_same_navigation_cookie() {
        let response = |policy: &str, extra: &str| -> ureq::Response {
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: region=uk\r\nCache-Control: {policy}\r\n{extra}\r\n").parse().unwrap()
        };
        let public = "max-age=60, public";
        let resp = response(public, "Vary: rsc, Next-Router-State-Tree, next-router-prefetch, Next-Router-Segment-Prefetch, Accept-Encoding\r\n");
        assert!(expiry(&resp).is_none());
        let expires = public_document_expiry(&resp).unwrap();
        for policy in [
            "private, max-age=60",
            "max-age=60",
            "public, no-store, max-age=60",
            "public, max-age=0",
        ] {
            assert!(public_document_expiry(&response(policy, "")).is_none());
        }
        for extra in [
            "Age: 61",
            "Vary: RSC, *",
            "Vary: RSC, Unknown-Variant",
            "Vary: User-Agent",
            "Clear-Site-Data: *",
            "Content-Range: bytes 0-1/3",
        ] {
            assert!(public_document_expiry(&response(public, &format!("{extra}\r\n"))).is_none());
        }
        let path = Path::new("cache-test/cookie-navigation");
        let url = "https://news.invalid/region";
        let meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html".into(),
            final_url: url.into(),
            headers: vec![
                ("set-cookie".into(), "region=uk".into()),
                ("referrer-policy".into(), "no-referrer".into()),
            ],
            cross_origin_isolated: false,
            verified_ipfs: false,
        };
        store(
            path,
            url,
            expires,
            &meta,
            vec![42],
            Some("region=uk".into()),
        );
        for cookie in [None, Some(""), Some("region=us")] {
            assert!(lookup_for_request(path, url, cookie).is_none());
        }
        let (hit, bytes) = lookup_for_request(path, url, Some("region=uk")).unwrap();
        assert_eq!(hit.headers, meta.headers[1..]);
        assert_eq!(&*bytes, &[42]);
    }

    #[test]
    fn canonical_alias_reselects_host_only_destination_cookies() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let path = Path::new("cache-test/https-alias");
        let url = "https://alias-nav.invalid/";
        let dest = "https://www.alias-nav.invalid/";
        let until = Instant::now() + Duration::from_secs(30);
        remember_redirect(path, url, dest, until);
        for value in ["one", "two"] {
            let cookie = format!("variant={value}");
            crate::set_cookie(dest, &format!("{cookie}; Secure; Path=/"));
            assert!(crate::cookies_for_request(url).is_empty());
            assert_eq!(redirect(path, url), Some((dest.into(), until, cookie)));
            assert!(lookup_for_request(path, url, Some("")).is_none());
        }
        let unrelated = "https://different.invalid/";
        remember_redirect(path, unrelated, dest, until);
        assert!(redirect(path, unrelated).is_none());
        crate::set_cookie(dest, "variant=; Secure; Max-Age=0; Path=/");
        assert_eq!(redirect(path, url).unwrap().2, "");
    }

    #[test]
    fn http_alias_preserves_destination_cookie_selection_and_hsts() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let path = Path::new("cache-test/http-alias");
        let url = "http://alias-nav.invalid/";
        let dest = "http://www.alias-nav.invalid/";
        remember_redirect(path, url, dest, Instant::now() + Duration::from_secs(30));
        assert!(lookup_for_request(path, url, Some("")).is_none());
        assert!(http_destination(Path::new("other"), url).is_none());
        crate::set_cookie(dest, "variant=one; Path=/");
        let hit = http_destination(path, url).unwrap();
        assert_eq!(hit, dest);
        assert!(crate::cookies_for_request(&hit).contains("variant=one"));
        assert!(!crate::cookies_for_request(url).contains("variant=one"));
        crate::set_cookie(dest, "variant=; Max-Age=0; Path=/");
        crate::hsts::record("www.alias-nav.invalid", "max-age=60");
        assert_eq!(
            http_destination(path, url).unwrap(),
            "https://www.alias-nav.invalid/"
        );
        crate::hsts::record("www.alias-nav.invalid", "max-age=0");
    }

    #[test]
    fn replay_keeps_policy_and_redirect_destination_and_checks_expiry() {
        let _guard = crate::tests::COOKIE_TEST_LOCK.lock().unwrap();
        let path = Path::new("cache-test/replay");
        let url = "https://static.invalid/archive";
        let meta = ResponseMeta {
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html".into(),
            final_url: format!("{url}/"),
            headers: vec![("referrer-policy".into(), "no-referrer".into())],
            cross_origin_isolated: true,
            verified_ipfs: false,
        };
        let now = Instant::now();
        store(
            path,
            url,
            now + Duration::from_secs(60),
            &meta,
            vec![42],
            None,
        );
        let (hit, bytes) = lookup(path, url).unwrap();
        crate::set_cookie(url, "script=one; Path=/");
        assert!(lookup(path, url).is_some());
        let mut fresh = meta.clone();
        fresh
            .headers
            .push(("cache-control".into(), "max-age=60".into()));
        store(
            path,
            url,
            now + Duration::from_secs(60),
            &fresh,
            vec![42],
            None,
        );
        assert!(lookup(path, url).is_none());
        let mut varied = meta.clone();
        varied
            .headers
            .push(("Vary".into(), "Accept-Encoding, Cookie".into()));
        store(
            path,
            url,
            now + Duration::from_secs(60),
            &varied,
            vec![42],
            None,
        );
        assert!(lookup(path, url).is_none());
        crate::set_cookie(url, "script=; Path=/; Max-Age=0");
        assert!(lookup(path, url).is_some());
        crate::set_cookie_from_http(url, "session=changed; Path=/");
        assert!(lookup(path, url).is_none());
        crate::set_cookie_from_http(url, "session=; Path=/; Max-Age=0");
        crate::set_cookie(url, "script=; Path=/; Max-Age=0");
        assert_eq!(hit.headers, meta.headers);
        assert_eq!(hit.final_url, meta.final_url);
        assert!(hit.cross_origin_isolated);
        assert_eq!(&*bytes, &[42]);
        assert!(lookup(path, "https://other.invalid/archive").is_none());
        assert!(lookup(Path::new("other-profile"), url).is_none());
        store(path, url, now, &meta, vec![42], None);
        assert!(lookup(path, url).is_none());
    }
}
