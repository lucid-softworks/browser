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
}
static ENTRIES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());
pub(super) const MAX_BYTES: usize = 512 * 1024;

pub(super) fn clear() {
    if let Ok(mut entries) = ENTRIES.lock() {
        entries.clear();
    }
}

pub(super) fn lookup(path: &Path, url: &str) -> Option<(ResponseMeta, Arc<[u8]>)> {
    let entries = ENTRIES.lock().ok()?;
    let entry = entries
        .iter()
        .rev()
        .find(|e| e.path == path && e.url == url && e.expires > Instant::now())?;
    let hit = (entry.meta.clone(), entry.bytes.clone());
    drop(entries);
    // Only the empty Cookie variant is stored. A script cookie also
    // changes that variant, even when no server cookie is present.
    let server_only = !hit.0.headers.iter().any(|(key, value)| {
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

pub(super) fn store(path: &Path, url: &str, expires: Instant, meta: &ResponseMeta, bytes: Vec<u8>) {
    if let Ok(mut entries) = ENTRIES.lock() {
        let now = Instant::now();
        entries.retain(|e| e.expires > now && (e.path != path || e.url != url));
        if entries.len() >= 64 {
            entries.pop_front();
        }
        entries.push_back(Entry {
            path: path.to_owned(),
            url: url.to_owned(),
            expires,
            meta: meta.clone(),
            bytes: bytes.into(),
        });
    }
}

// Restrict replay to a single canonicalization. Both URLs still have to
// pass cookie checks, and both responses must be independently fresh.
pub(super) fn canonical_redirect(url: &str, next: &str) -> bool {
    if next.strip_suffix('/') == Some(url) {
        return true;
    }
    let Some(host) = url
        .strip_prefix("https://")
        .map(|s| s.strip_suffix('/').unwrap_or(s))
    else {
        return false;
    };
    !host.is_empty()
        && !host.contains(['/', '@', ':', '?', '#'])
        && next == format!("https://www.{host}/")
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
        } else if !directive.eq_ignore_ascii_case("must-revalidate") {
            let (name, value) = directive.split_once('=')?;
            let value = value.trim();
            if !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let seconds = value.parse::<u64>().ok()?;
            // Shared-cache freshness never overrides browser freshness.
            if name.trim().eq_ignore_ascii_case("s-maxage") {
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
// or a permanent canonical redirect. Never retain an entry for over a minute.
pub(super) fn expiry(resp: &ureq::Response) -> Option<Instant> {
    // Only extend eligibility for direct, explicitly cacheable
    // responses. A valid max-age takes precedence over Expires.
    let anonymous_variant = resp.status() == 200
        && resp.has("Cache-Control")
        && resp.header("Content-Type").is_some_and(|value| {
            let mime = value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            // For HTML require an explicit Cookie variant. Lookup checks
            // both script and HTTP cookies before serving the anonymous one.
            mime == "text/css"
                || mime.starts_with("image/")
                || mime.starts_with("font/")
                || (mime == "text/html"
                    && resp
                        .all("Vary")
                        .iter()
                        .flat_map(|v| v.split(','))
                        .any(|v| v.trim().eq_ignore_ascii_case("cookie")))
        });
    if [
        "Set-Cookie",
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
                || anonymous_variant && v.trim().eq_ignore_ascii_case("cookie"))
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
        200 if resp.has("Cache-Control") => explicit_lifetime(resp, anonymous_variant)?,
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
    fn canonical_redirect_only_adds_slash_or_www_at_root() {
        assert!(canonical_redirect(
            "https://example.org/a",
            "https://example.org/a/"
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
        assert!(!eligible("text/html", "max-age=60", "Accept-Encoding"));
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
        store(path, url, now + Duration::from_secs(60), &meta, vec![42]);
        let (hit, bytes) = lookup(path, url).unwrap();
        crate::set_cookie(url, "script=one; Path=/");
        assert!(lookup(path, url).is_some());
        let mut varied = meta.clone();
        varied
            .headers
            .push(("Vary".into(), "Accept-Encoding, Cookie".into()));
        store(path, url, now + Duration::from_secs(60), &varied, vec![42]);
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
        store(path, url, now, &meta, vec![42]);
        assert!(lookup(path, url).is_none());
    }
}
