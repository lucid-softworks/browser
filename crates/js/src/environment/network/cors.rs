//! CORS checks are shared by synchronous XHR and the asynchronous redirect
//! loop. Keep preflight grants local to the initiating realm and origin.
use super::*;
use std::collections::HashSet;
use wurl::Url;

fn origin(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.origin())
}
fn digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}
fn safe_range(value: &str) -> bool {
    fn number(v: &str) -> Option<u64> {
        v.parse()
            .ok()
            .filter(|&n| digits(v) && n <= 9007199254740991u64)
    }
    let Some((first, last)) = value.strip_prefix("bytes=").and_then(|s| s.split_once('-')) else {
        return false;
    };
    number(first).is_some_and(|a| last.is_empty() || number(last).is_some_and(|b| a <= b))
}
fn safelisted(k: &str, v: &str) -> bool {
    match k {
        "accept" | "accept-language" | "content-language" => true,
        "save-data" => !v.is_empty(),
        "device-memory" | "dpr" | "downlink" => {
            digits(v)
                || v.split_once('.')
                    .is_some_and(|(a, b)| digits(a) && digits(b))
        }
        "width" | "viewport-width" | "rtt" => digits(v),
        "ect" => matches!(v, "slow-2g" | "2g" | "3g" | "4g"),
        "range" => safe_range(v),
        "content-type" => {
            if v.bytes()
                .any(|c| c < 32 && c != 9 || c == 127 || b"\"():<>?@[\\]{}".contains(&c))
            {
                return false;
            }
            matches!(
                v.split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        _ => false,
    }
}
fn tokens(h: &Headers, k: &str) -> Vec<String> {
    h.get(k)
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}
fn grant(h: &Headers, key: &str, value: &str) -> bool {
    h.get(key).is_some_and(|v| v == value)
}
fn simple(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}
#[derive(Default)]
struct Grant {
    methods: HashSet<String>,
    headers: HashSet<String>,
    expires: f64,
}
#[derive(Default)]
pub(super) struct Grants(RefCell<HashMap<(String, bool, String), Grant>>);

// OPTIONS and the actual request are separate steps of the same fetch job.
// Approval covers one hop only, even when the server disables caching.
pub(super) enum Preflight {
    Check,
    Pending(Vec<String>),
    Approved,
}

impl Request {
    pub(super) fn new(
        ctx: &mut Ctx,
        method: String,
        url: String,
        headers: Headers,
        mode: String,
        credentials: bool,
    ) -> Js<Self> {
        let mut page = global(ctx, "origin")?;
        if !page.boolean_value(ctx) {
            let loc = global(ctx, "location")?;
            page = ctx.member_get(&loc, "origin")?;
        }
        let page = page.to_rust_string_lossy(ctx);
        // `file:` URLs have no http/https origin, so `origin(&url)` below returns `None` and the
        // request would be treated as same-origin. Remember whether the initiator is itself a
        // `file:` document so `send` can reject a local-scheme target from any other initiator.
        let from_file = {
            let loc = global(ctx, "location")?;
            ctx.member_get(&loc, "protocol")?
                .to_rust_string_lossy(ctx)
                .trim_end_matches(':')
                .eq_ignore_ascii_case("file")
        };
        let cross = origin(&url).is_some_and(|o| o != page);
        Ok(Self {
            method,
            url,
            headers,
            mode,
            credentials,
            page: page.clone(),
            origin: page,
            from_file,
            cross,
            hops: 0,
            preflight: Preflight::Check,
        })
    }
    fn allowed(&self, h: &Headers) -> bool {
        if grant(h, "access-control-allow-origin", "*") {
            return !self.credentials;
        }
        grant(h, "access-control-allow-origin", &self.origin)
            && (!self.credentials || grant(h, "access-control-allow-credentials", "true"))
    }
    fn preflight(&mut self, ctx: &mut Ctx, transport: &str) -> Js<Option<Value>> {
        let mut names: Vec<_> = self
            .headers
            .iter()
            .filter_map(|(k, v)| {
                let key = k.to_ascii_lowercase();
                (key != "origin" && !safelisted(&key, v)).then_some(key)
            })
            .collect();
        if simple(&self.method) && names.is_empty() {
            return Ok(None);
        }
        names.sort();
        names.dedup();
        let key = (self.origin.clone(), self.credentials, self.url.clone());
        let cache = ctx
            .realm_resource_for_host::<Grants>(&ctx.global_this())
            .unwrap();
        let now = call(ctx, "__loopNow", &[])?
            .as_num_opt()
            .unwrap_or_default();
        if cache.0.borrow().get(&key).is_some_and(|g| {
            now < g.expires
                && (simple(&self.method) || g.methods.contains(&self.method))
                && names.iter().all(|k| g.headers.contains(k))
        }) {
            return Ok(None);
        }
        let mut pre = Headers::from([
            ("Accept".into(), "*/*".into()),
            ("Origin".into(), self.origin.clone()),
            ("Access-Control-Request-Method".into(), self.method.clone()),
        ]);
        if !names.is_empty() {
            pre.insert("Access-Control-Request-Headers".into(), names.join(","));
        }
        let result = call(
            ctx,
            transport,
            &[
                Value::str("OPTIONS"),
                Value::str(self.url.clone()),
                Value::str(""),
                json_headers(&pre),
            ],
        )?;
        self.preflight = Preflight::Pending(names);
        Ok(Some(result))
    }
    fn check_preflight(&self, ctx: &mut Ctx, env: &Envelope, names: Vec<String>) -> Js<()> {
        let h = &env.headers;
        if !(200..300).contains(&env.status) || !self.allowed(h) {
            return Err(failed(ctx));
        }
        let method_allowed = h
            .get("access-control-allow-methods")
            .is_some_and(|methods| {
                methods
                    .split(',')
                    .map(str::trim)
                    .any(|m| m == self.method || !self.credentials && m == "*")
            });
        if !simple(&self.method) && !method_allowed {
            return Err(failed(ctx));
        }
        let allowed = tokens(h, "access-control-allow-headers");
        let wildcard = !self.credentials && allowed.iter().any(|k| k == "*");
        if names
            .iter()
            .any(|n| (!wildcard || n == "authorization") && !allowed.contains(n))
        {
            return Err(failed(ctx));
        }
        let age = h
            .get("access-control-max-age")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("5")
            .parse::<u32>()
            .unwrap_or_default();
        if age > 0 {
            let now = call(ctx, "__loopNow", &[])?
                .as_num_opt()
                .unwrap_or_default();
            let key = (self.origin.clone(), self.credentials, self.url.clone());
            let cache = ctx
                .realm_resource_for_host::<Grants>(&ctx.global_this())
                .unwrap();
            let mut grants = cache.0.borrow_mut();
            grants.retain(|_, v| v.expires > now);
            let g = grants.entry(key).or_default();
            g.methods.insert(self.method.clone());
            g.headers.extend(names);
            g.expires = now + age as f64 * 1000.;
        }
        Ok(())
    }
    pub(super) fn send(&mut self, ctx: &mut Ctx, body: &Value, sync: bool) -> Js {
        // A `file:` target is only reachable from a `file:` initiator (the local-scheme rule).
        // Reject it here rather than in `new` so redirects are covered too: `step` re-runs `send`
        // after each hop with the redirected URL.
        if !self.from_file && Url::parse(&self.url).is_ok_and(|u| u.scheme() == "file") {
            return Err(failed(ctx));
        }
        let transport = if sync { "__request" } else { "__startFetch" };
        if self.cross {
            match self.mode.as_str() {
                "same-origin" => return Err(failed(ctx)),
                "cors" if matches!(self.preflight, Preflight::Check) => {
                    if let Some(result) = self.preflight(ctx, transport)? {
                        return Ok(result);
                    }
                }
                _ => {}
            }
        }
        let mut h = self.headers.clone();
        h.insert("X-Lucid-No-Redirect".into(), "1".into());
        if self.cross && self.mode != "no-cors" {
            h.insert("Origin".into(), self.origin.clone());
        }
        if self.cross && !self.credentials {
            h.insert("X-Lucid-No-Credentials".into(), "1".into());
        }
        let body = if matches!(self.method.as_str(), "GET" | "HEAD") {
            Value::str("")
        } else {
            body.clone()
        };
        call(
            ctx,
            transport,
            &[
                Value::str(self.method.clone()),
                Value::str(self.url.clone()),
                body,
                json_headers(&h),
            ],
        )
    }
    pub(super) fn process(&mut self, ctx: &mut Ctx, mut env: Envelope) -> Js<Option<Envelope>> {
        if let Preflight::Pending(names) = std::mem::replace(&mut self.preflight, Preflight::Check)
        {
            self.check_preflight(ctx, &env, names)?;
            self.preflight = Preflight::Approved;
            return Ok(None);
        }
        let cors = self.cross && self.mode == "cors";
        if cors && !self.allowed(&env.headers) {
            return Err(failed(ctx));
        }
        let status = env.status;
        if let Some(location) = env
            .headers
            .get("location")
            .filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308))
        {
            if self.hops >= 20 {
                return Err(failed(ctx));
            }
            let base = Url::parse(&self.url).map_err(|_| failed(ctx))?;
            let next = Url::parse_with_base(location, &base).map_err(|_| failed(ctx))?;
            if !next.username().is_empty() || !next.password().is_empty() {
                return Err(failed(ctx));
            }
            let prev = origin(&self.url);
            self.url = next.href();
            let next = origin(&self.url);
            if self.cross && prev != next && prev.as_deref() != Some(&self.origin) {
                self.origin = "null".into();
            }
            self.cross |= next.as_deref() != Some(&self.page);
            if matches!(status, 301 | 302) && self.method == "POST"
                || status == 303 && !matches!(self.method.as_str(), "GET" | "HEAD")
            {
                self.method = "GET".into();
                self.headers.retain(|k, _| {
                    !matches!(
                        k.to_ascii_lowercase().as_str(),
                        "content-encoding"
                            | "content-language"
                            | "content-location"
                            | "content-type"
                            | "content-length"
                    )
                });
            }
            self.hops += 1;
            return Ok(None);
        }
        let mut expose = tokens(&env.headers, "access-control-expose-headers");
        if expose.iter().any(|k| {
            !k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        }) {
            expose.clear();
        }
        let wildcard = !self.credentials && expose.iter().any(|s| s == "*");
        env.headers.retain(|k, _| {
            !matches!(k.as_str(), "set-cookie" | "set-cookie2")
                && (!cors
                    || wildcard
                    || expose.contains(k)
                    || matches!(
                        k.as_str(),
                        "cache-control"
                            | "content-language"
                            | "content-type"
                            | "expires"
                            | "last-modified"
                            | "pragma"
                            | "content-length"
                    ))
        });
        if env.url.is_empty() {
            env.url.clone_from(&self.url);
        }
        Ok(Some(env))
    }
}
