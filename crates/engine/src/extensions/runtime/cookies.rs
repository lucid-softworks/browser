//! Cookie operations require both the API grant and access to the cookie's origin.
use super::*;

fn describe(c: &net::WebDriverCookie) -> Value {
    let domain = if c.host_only {
        c.domain.clone()
    } else {
        format!(".{}", c.domain)
    };
    let mut v = json!({"domain":domain,"hostOnly":c.host_only,"httpOnly":c.http_only,"name":c.name,"value":c.value,"path":c.path,"secure":c.secure,"session":c.expiry.is_none(),"storeId":"0","sameSite":match c.same_site.as_str(){"None"=>"no_restriction","Strict"=>"strict",_=>"lax"}});
    if let Some(expiry) = c.expiry {
        v["expirationDate"] = json!(expiry)
    }
    v
}
fn clean(text: &str) -> Result<&str, String> {
    if text.contains(';') || text.chars().any(char::is_control) {
        return Err("Invalid cookie field".into());
    }
    Ok(text)
}
impl Broker {
    pub(super) fn cookie_listener(&self, role: Role) -> Option<net::CookieChanges> {
        (self.has("cookies")
            && !matches!(role, Role::Content(..) | Role::User(..) | Role::Offscreen))
        .then(net::watch_cookies)
    }
    fn cookie_permitted(&self, c: &net::WebDriverCookie) -> bool {
        let origin = |scheme: &str| {
            wurl::Url::parse(&format!("{scheme}://{}{}", c.domain, c.path))
                .is_ok_and(|u| u.hostname() == c.domain && self.permits(&u))
        };
        origin("https") || (!c.secure && origin("http"))
    }
    pub(super) fn cookie_events(&self, client: &Client, queue: &Queue) {
        let Some(changes) = &client.cookies else {
            return;
        };
        for event in changes.drain() {
            if self.cookie_permitted(&event.cookie) {
                let _=queue.push(json!({"type":"cookieChange","details":{"cause":event.cause,"removed":event.removed,"cookie":describe(&event.cookie)}}));
            }
        }
    }
    pub(super) fn cookies(&self, s: &mut State, args: &Value) -> Result<Value, String> {
        let method = args["method"].as_str().unwrap_or_default();
        let a = &args["details"];
        if method == "getAllCookieStores" {
            return Ok(json!([{"id":"0","tabIds":s.tabs.keys().collect::<Vec<_>>()}]));
        }
        if a.get("storeId").is_some_and(|v| v != "0") || a.get("partitionKey").is_some() {
            return Err("Unsupported cookie store or partition".into());
        }
        let url = a
            .get("url")
            .map(tab_url)
            .transpose()?
            .map(|v| wurl::Url::parse(&v).unwrap());
        if url.as_ref().is_some_and(|u| !self.permits(u)) {
            return Err("Missing cookie host grant".into());
        }
        let name = a["name"].as_str();
        if method != "getAll" && (url.is_none() || name.is_none()) {
            return Err("Expected cookie URL and name".into());
        }
        let allowed = |c: &net::WebDriverCookie| {
            self.cookie_permitted(c) && url.as_ref().is_none_or(|u| c.matches(u))
        };
        if method == "set" {
            let u = url.as_ref().unwrap();
            let name = clean(name.unwrap())?;
            if name.contains('=') || name.trim() != name {
                return Err("Invalid cookie name".into());
            }
            let host_only = a.get("domain").is_none();
            let domain = if host_only {
                u.hostname()
            } else {
                let d = clean(a["domain"].as_str().ok_or("Expected cookie domain")?)?
                    .trim_start_matches('.')
                    .to_ascii_lowercase();
                if !d
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                    || d.ends_with('.')
                    || d.contains("..")
                    || d.parse::<std::net::IpAddr>().is_ok()
                    || psl::domain_str(&d).is_none()
                    || !(u.hostname() == d || u.hostname().ends_with(&format!(".{d}")))
                {
                    return Err("Invalid or public cookie domain".into());
                }
                d
            };
            let value = clean(a["value"].as_str().unwrap_or_default())?;
            let path = clean(a["path"].as_str().unwrap_or("/"))?;
            if !path.starts_with('/')
                || !self.permits(
                    &wurl::Url::parse(&format!("{}://{}{}", u.scheme(), domain, path))
                        .map_err(|_| "Invalid cookie path")?,
                )
            {
                return Err("Invalid cookie path or missing grant".into());
            }
            if u.scheme() != "https"
                && net::get_all_cookies().iter().any(|c| {
                    c.host_only == host_only
                        && c.name == name
                        && c.path == path
                        && c.domain == domain
                        && c.secure
                })
            {
                return Err("Secure cookie requires HTTPS".into());
            }
            let mut header = format!("{name}={value}; Path={path}");
            if !host_only {
                header.push_str(&format!("; Domain={domain}"));
            }
            if a["secure"] == true {
                header.push_str("; Secure")
            }
            if a["httpOnly"] == true {
                header.push_str("; HttpOnly")
            }
            match a["sameSite"].as_str() {
                Some("no_restriction") => header.push_str("; SameSite=None"),
                Some("strict") => header.push_str("; SameSite=Strict"),
                Some("lax") => header.push_str("; SameSite=Lax"),
                None | Some("unspecified") => {}
                _ => return Err("Invalid sameSite policy".into()),
            }
            if let Some(expiry) = a["expirationDate"].as_f64() {
                header.push_str(&format!(
                    "; Max-Age={}",
                    (expiry - now_ms() / 1000.).ceil() as i64
                ))
            }
            if !net::set_cookie_from_http(&u.href(), &header) {
                return Err("Cookie rejected".into());
            }
            let cookie = net::get_all_cookies()
                .iter()
                .find(|c| {
                    c.host_only == host_only
                        && c.name == name
                        && c.path == path
                        && c.domain == domain
                })
                .map(describe)
                .unwrap_or_default();
            return Ok(cookie);
        }
        let mut items = net::get_all_cookies()
            .into_iter()
            .filter(allowed)
            .filter(|c| {
                name.is_none_or(|n| n == c.name)
                    && a["secure"].as_bool().is_none_or(|b| b == c.secure)
                    && a["session"]
                        .as_bool()
                        .is_none_or(|b| b == c.expiry.is_none())
                    && a["path"].as_str().is_none_or(|p| p == c.path)
                    && a["domain"].as_str().is_none_or(|d| {
                        let d = d.trim_start_matches('.');
                        c.domain == d || c.domain.ends_with(&format!(".{d}"))
                    })
            })
            .collect::<Vec<_>>();
        items.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        if method == "getAll" {
            return Ok(json!(items.iter().map(describe).collect::<Vec<_>>()));
        }
        let Some(c) = items.first() else {
            return Ok(Value::Null);
        };
        match method {
            "get" => Ok(describe(c)),
            "remove" if net::remove_cookie(c) => {
                Ok(json!({"name":c.name,"url":a["url"],"storeId":"0"}))
            }
            _ => Err("Unsupported cookie operation".into()),
        }
    }
}
