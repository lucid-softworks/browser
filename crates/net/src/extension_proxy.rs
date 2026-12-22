//! Scope fixed proxy routes to a single browser request. Reuse the agent pools
//! for that setting without changing the store, WebDriver or other profiles.
use std::{cell::RefCell, time::Duration};

#[derive(Clone)]
pub struct ProxyRoute {
    agents: Vec<Option<Server>>,
    auth: Option<Auth>,
}
type Auth = std::sync::Arc<dyn Fn(&str, u16, &str) -> Option<(String, String)> + Send + Sync>;
#[derive(Clone)]
struct Server {
    normal: ureq::Agent,
    manual: ureq::Agent,
    host: String,
    port: u16,
    http: bool,
}
pub(super) struct Active {
    pub agent: ureq::Agent,
    server: Server,
    auth: Option<Auth>,
    pub header: Option<String>,
    pub challenged: bool,
}
impl Active {
    pub fn authenticate(&mut self, tunnel: bool, realm: &str) -> Result<(), String> {
        use base64::Engine as _;
        let denied = || "Proxy authentication failed".to_owned();
        if self.challenged || !self.server.http {
            return Err(denied());
        }
        self.challenged = true;
        let host = &self.server.host;
        let port = self.server.port;
        let (user, password) = self
            .auth
            .take()
            .and_then(|cb| cb(host, port, realm))
            .ok_or_else(denied)?;
        if user.contains(':')
            || user.len() + password.len() > 4096
            || user.chars().chain(password.chars()).any(char::is_control)
        {
            return Err(denied());
        }
        if tunnel {
            // ureq emits credentials only on CONNECT. Never put these on the TLS request.
            let proxy = ureq::Proxy::new(format!("http://{user}:{password}@{host}:{port}"))
                .map_err(|_| denied())?;
            self.agent = ureq::AgentBuilder::new()
                .proxy(proxy)
                .redirects(0)
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(15))
                .build();
        } else {
            // An explicit forward-proxy header must never follow a redirect.
            self.agent = self.server.manual.clone();
            let token =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            self.header = Some(format!("Basic {token}"));
        }
        Ok(())
    }
}
pub type ResponseFilter = Box<dyn Fn(&str, u16, &mut Vec<(String, String)>) -> Result<(), String>>;
type Scope = (Option<ProxyRoute>, Option<ResponseFilter>);
thread_local! {static ROUTE:RefCell<Scope>=const{RefCell::new((None,None))};}
struct Restore(Scope);
impl Drop for Restore {
    fn drop(&mut self) {
        ROUTE.replace(std::mem::take(&mut self.0));
    }
}
impl ProxyRoute {
    pub fn new(scheme: &str, host: &str, port: u16) -> Result<Self, String> {
        if !matches!(scheme, "http" | "socks4" | "socks5")
            || port == 0
            || host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return Err("Invalid proxy server".into());
        }
        let proxy =
            ureq::Proxy::new(format!("{scheme}://{host}:{port}")).map_err(|e| e.to_string())?;
        let builder = || {
            ureq::AgentBuilder::new()
                .proxy(proxy.clone())
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(15))
        };
        Ok(Self {
            agents: vec![Some(Server {
                normal: builder().build(),
                manual: builder().redirects(0).build(),
                host: host.into(),
                port,
                http: scheme == "http",
            })],
            auth: None,
        })
    }
    pub fn on_auth(
        &mut self,
        callback: impl Fn(&str, u16, &str) -> Option<(String, String)> + Send + Sync + 'static,
    ) {
        self.auth = Some(std::sync::Arc::new(callback));
    }
    /// None is an explicit DIRECT choice at the end of a PAC list.
    pub fn fallback(&mut self, next: Option<Self>) {
        match next {
            Some(route) => self.agents.extend(route.agents),
            None => self.agents.push(None),
        }
    }
    pub fn run<T>(
        route: Option<Self>,
        filter: Option<ResponseFilter>,
        request: impl FnOnce() -> T,
    ) -> T {
        let _restore = Restore(ROUTE.replace((route, filter)));
        request()
    }
}
pub(super) fn take(
    follow: bool,
) -> (
    std::collections::VecDeque<Option<Active>>,
    Option<ResponseFilter>,
) {
    let (route, filter) = ROUTE.take();
    let auth = route.as_ref().and_then(|r| r.auth.clone());
    (
        route
            .into_iter()
            .flat_map(|r| r.agents)
            .map(|route| {
                route.map(|server| Active {
                    agent: if follow {
                        server.normal.clone()
                    } else {
                        server.manual.clone()
                    },
                    server,
                    auth: auth.clone(),
                    header: None,
                    challenged: false,
                })
            })
            .collect(),
        filter,
    )
}
