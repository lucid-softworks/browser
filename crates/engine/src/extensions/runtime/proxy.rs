//! The most recent active proxy controller in a profile owns the setting.
use super::*;
mod pac;
use std::sync::OnceLock;

pub(in crate::extensions) struct Settings {
    value: Value,
    routes: HashMap<String, net::ProxyRoute>,
    bypass: Vec<Bypass>,
    pac: Option<pac::Script>,
}
enum Bypass {
    Local,
    Network(std::net::IpAddr, u8),
    Host {
        scheme: Option<String>,
        pattern: String,
        port: Option<u16>,
    },
}
fn network_contains(ip: std::net::IpAddr, bits: u8, host: &str) -> bool {
    use std::net::IpAddr::*;
    match (ip, host.trim_matches(['[', ']']).parse()) {
        (V4(a), Ok(V4(b))) => (a.to_bits() ^ b.to_bits()).leading_zeros() >= u32::from(bits),
        (V6(a), Ok(V6(b))) => (a.to_bits() ^ b.to_bits()).leading_zeros() >= u32::from(bits),
        _ => false,
    }
}
impl Bypass {
    fn parse(raw: &str) -> Result<Self, String> {
        let value = raw.trim().to_ascii_lowercase();
        if value == "<local>" {
            return Ok(Self::Local);
        }
        let (scheme, text) = match value.split_once("://") {
            Some((s @ ("http" | "https"), v)) => (Some(s.to_owned()), v),
            Some(_) => return Err("Unsupported bypass scheme".into()),
            None => (None, value.as_str()),
        };
        if let Some((ip, bits)) = text.split_once('/') {
            let ip = ip
                .parse::<std::net::IpAddr>()
                .map_err(|_| "Invalid bypass network")?;
            let prefix = bits.parse::<u8>().map_err(|_| "Invalid bypass prefix")?;
            if scheme.is_some() || prefix > if ip.is_ipv4() { 32 } else { 128 } {
                return Err("Invalid bypass network".into());
            }
            return Ok(Self::Network(ip, prefix));
        }
        let (pattern, port) = match text.rsplit_once(':') {
            Some((host, port)) if !port.contains(']') => (
                host,
                Some(port.parse::<u16>().map_err(|_| "Invalid bypass port")?),
            ),
            _ => (text, None),
        };
        if pattern.is_empty()
            || (!pattern
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-*".contains(&b))
                && !pattern
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .is_some_and(|s| s.parse::<std::net::Ipv6Addr>().is_ok()))
        {
            return Err("Expected a bypass hostname pattern".into());
        }
        Ok(Self::Host {
            scheme,
            pattern: pattern.into(),
            port,
        })
    }
    fn matches(&self, url: &wurl::Url, host: &str) -> bool {
        match self {
            Self::Local => !host.contains(['.', ':']),
            Self::Network(ip, bits) => network_contains(*ip, *bits, host),
            Self::Host {
                scheme,
                pattern,
                port,
            } => {
                scheme.as_ref().is_none_or(|s| s == url.scheme())
                    && (port.is_none() || *port == url.port_or_default())
                    && if pattern.starts_with('.') {
                        host.ends_with(pattern)
                    } else {
                        crate::extensions::wildcard(pattern, host)
                    }
            }
        }
    }
}
impl Settings {
    fn parse(value: &Value) -> Result<Self, String> {
        let mut routes = HashMap::new();
        let mut bypass = vec![];
        let mut pac = None;
        match value["mode"].as_str() {
            Some("pac_script") => pac = Some(pac::Script::start(&value["pacScript"])?),
            Some("system" | "direct") => {}
            Some("fixed_servers") => {
                let rules = value["rules"].as_object().ok_or("Missing proxy rules")?;
                for (name, server) in rules {
                    if name == "bypassList" {
                        bypass = server
                            .as_array()
                            .ok_or("Expected bypass list")?
                            .iter()
                            .map(|item| Bypass::parse(item.as_str().ok_or("Invalid bypass rule")?))
                            .collect::<Result<_, String>>()?;
                        continue;
                    }
                    if !matches!(
                        name.as_str(),
                        "singleProxy" | "proxyForHttp" | "proxyForHttps" | "fallbackProxy"
                    ) {
                        return Err("Unexpected proxy rule".into());
                    }
                    let scheme = server["scheme"].as_str().unwrap_or("http");
                    let port = server
                        .get("port")
                        .map_or(
                            Some(if scheme == "http" { 80 } else { 1080 }),
                            Value::as_u64,
                        )
                        .and_then(|v| u16::try_from(v).ok())
                        .ok_or("Invalid proxy port")?;
                    routes.insert(
                        name.clone(),
                        net::ProxyRoute::new(
                            scheme,
                            server["host"].as_str().ok_or("Missing proxy host")?,
                            port,
                        )?,
                    );
                }
                if routes.is_empty() || routes.len() > 1 && routes.contains_key("singleProxy") {
                    return Err("Invalid fixed proxy rules".into());
                }
            }
            _ => return Err("Unsupported proxy mode".into()),
        }
        Ok(Self {
            routes,
            bypass,
            pac,
            value: value.clone(),
        })
    }
    fn route(&self, url: &str) -> Option<net::ProxyRoute> {
        let u = wurl::Url::parse(url).ok()?;
        let host = u.hostname();
        if self.bypass.iter().any(|rule| rule.matches(&u, &host)) {
            return None;
        }
        let key = match u.scheme() {
            "http" => "proxyForHttp",
            "https" => "proxyForHttps",
            _ => return None,
        };
        self.routes
            .get("singleProxy")
            .or_else(|| self.routes.get(key))
            .or_else(|| self.routes.get("fallbackProxy"))
            .cloned()
    }
}
#[derive(Default)]
pub(in crate::extensions) struct Profile {
    active: Mutex<Vec<(String, Weak<Settings>)>>,
    listeners: Mutex<Vec<(String, Weak<Queue>)>>,
}
impl Profile {
    pub(super) fn open(dir: Option<&Path>) -> Arc<Self> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Weak<Profile>>>> = OnceLock::new();
        let Some(dir) = dir else {
            return Arc::default();
        };
        let mut all = ALL.get_or_init(Default::default).lock().unwrap();
        if let Some(profile) = all.get(dir).and_then(Weak::upgrade) {
            return profile;
        }
        let profile = Arc::default();
        all.insert(dir.into(), Arc::downgrade(&profile));
        profile
    }
    pub(super) fn requires_proxy(&self) -> bool {
        self.current()
            .is_some_and(|(_, v)| v.pac.is_some() || !v.routes.is_empty())
    }
    fn current(&self) -> Option<(String, Arc<Settings>)> {
        self.active
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|(id, v)| Some((id.clone(), v.upgrade()?)))
    }
    pub fn route(&self, url: &str) -> Result<Option<net::ProxyRoute>, String> {
        Ok(self.owned_route(url)?.map(|(_, route)| route))
    }
    pub fn owned_route(&self, url: &str) -> Result<Option<(String, net::ProxyRoute)>, String> {
        let Some((owner, setting)) = self.current() else {
            return Ok(None);
        };
        if let Some(script) = &setting.pac {
            let decision = script.route(url);
            if let Err(reason) = &decision {
                for (id, listener) in self.listeners.lock().unwrap().iter() {
                    if *id != owner {
                        continue;
                    }
                    if let Some(q) = listener.upgrade() {
                        let _=q.push(json!({"type":"proxyError","details":{"fatal":true,"error":"net::ERR_PAC_SCRIPT_FAILED","details":reason}}));
                    }
                }
            }
            return decision.map(|r| r.map(|route| (owner, route)));
        }
        Ok(setting.route(url).map(|route| (owner, route)))
    }
    fn describe(&self, id: &str) -> Value {
        match self.current() {
            Some((owner, v)) => {
                let mut value = v.value.clone();
                if value["pacScript"]["url"].is_string() {
                    value["pacScript"].as_object_mut().unwrap().remove("data");
                }
                json!({"value":value,"levelOfControl":if owner==id{"controlled_by_this_extension"}else{"controlled_by_other_extensions"}})
            }
            None => {
                json!({"value":{"mode":"system"},"levelOfControl":"controllable_by_this_extension"})
            }
        }
    }
    pub(super) fn listen(&self, id: &str, q: &Arc<Queue>) {
        let mut listeners = self.listeners.lock().unwrap();
        listeners.retain(|(_, q)| q.strong_count() > 0);
        listeners.push((id.into(), Arc::downgrade(q)));
    }
    pub(super) fn replace(&self, id: &str, v: Option<&Arc<Settings>>) {
        let mut active = self.active.lock().unwrap();
        active.retain(|(key, w)| key != id && w.strong_count() > 0);
        if let Some(setting) = v {
            active.push((id.into(), Arc::downgrade(setting)))
        }
        drop(active);
        for (id, queue) in self.listeners.lock().unwrap().iter() {
            if let Some(q) = queue.upgrade() {
                let _ = q.push(json!({"type":"proxy","details":self.describe(id)}));
            }
        }
    }
}
impl Broker {
    pub(super) fn proxy_call(&self, s: &mut State, a: &Value) -> Result<Value, String> {
        if a["incognito"] == true || a.get("scope").is_some_and(|v| v != "regular") {
            return Err("Only regular proxy settings are supported".into());
        }
        let setting = match a["method"].as_str() {
            Some("get") => return Ok(self.proxy.describe(&self.package.id)),
            Some("clear") => None,
            Some("set") => {
                let mut value = a["value"].clone();
                if value["mode"] == "pac_script" && value["pacScript"].get("url").is_some() {
                    let url = tab_url(&value["pacScript"]["url"])?;
                    if value["pacScript"].get("data").is_some()
                        || !self.permits(&wurl::Url::parse(&url).map_err(|_| "Invalid PAC URL")?)
                    {
                        return Err("Expected a PAC URL with host access and no inline data".into());
                    }
                    value["pacScript"]["data"] = a["source"].clone();
                }
                Some(Arc::new(Settings::parse(&value)?))
            }
            _ => return Err("Unknown proxy operation".into()),
        };
        let mut data = s.data.clone();
        data["proxy"] = setting
            .as_ref()
            .map(|v| v.value.clone())
            .unwrap_or_default();
        self.save(&data)?;
        s.data = data;
        self.proxy.replace(&self.package.id, setting.as_ref());
        s.proxy = setting;
        Ok(Value::Null)
    }
    pub(super) fn restore_proxy(&self) -> Result<(), String> {
        if self.has("proxy") {
            let mut s = self.state.lock().unwrap();
            if !s.data["proxy"].is_null() {
                let setting = Arc::new(Settings::parse(&s.data["proxy"])?);
                self.proxy.replace(&self.package.id, Some(&setting));
                s.proxy = Some(setting);
            }
        }
        Ok(())
    }
}
