//! Messages and ports between explicitly connected extensions in a single profile.
use super::*;
use std::sync::{atomic::AtomicBool, OnceLock};

// Each endpoint owns one half. Dropping either half invalidates both without
// holding a lock on the other extension or keeping its context alive.
pub(super) struct Port {
    id: u64,
    peer: Weak<Queue>,
    live: Arc<AtomicBool>,
}
impl Port {
    pub(super) fn connected(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }
    pub(super) fn post(&self, message: &Value) -> Result<(), String> {
        if !self.connected() {
            return Err("Disconnected port".into());
        }
        self.peer
            .upgrade()
            .ok_or("Disconnected port")?
            .push(json!({"type":"post","port":self.id,"message":message}))
    }
}
impl Drop for Port {
    fn drop(&mut self) {
        if self.live.swap(false, Ordering::AcqRel) {
            if let Some(q) = self.peer.upgrade() {
                let _ = q.push(json!({"type":"disconnect","port":self.id}));
            }
        }
    }
}

type Directory = HashMap<(PathBuf, String), Weak<Broker>>;
fn directory() -> &'static Mutex<Directory> {
    static DIRECTORY: OnceLock<Mutex<Directory>> = OnceLock::new();
    DIRECTORY.get_or_init(Default::default)
}
impl Pending {
    pub(super) fn cancel(&self, sender: &Queue) {
        let _ = sender.push(json!({"type":"response","token":self.token,
            "error":"The message port closed before a response was received."}));
    }
}
impl Broker {
    fn info(&self) -> Value {
        let mut permissions = vec![];
        let mut hosts = vec![];
        let granted = self.grants.read().unwrap();
        for name in ["permissions", "host_permissions"]
            .iter()
            .flat_map(|key| self.manifest[*key].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .chain(granted.iter().map(String::as_str))
        {
            if name.contains("://") || name == "<all_urls>" {
                hosts.push(name)
            } else {
                permissions.push(name)
            }
        }
        let name = &self.manifest["name"];
        let options = self
            .options_page()
            .map(|path| {
                format!(
                    "chrome-extension://{}/{}",
                    self.package.id,
                    path.trim_start_matches('/')
                )
            })
            .unwrap_or_default();
        json!({"id":self.package.id,"name":name,"shortName":self.manifest.get("short_name").unwrap_or(name),
            "description":self.manifest["description"].as_str().unwrap_or_default(),"version":self.manifest["version"],
            "enabled":true,"type":"extension","installType":if self.package.signed{"normal"}else{"development"},
            "isApp":false,"mayDisable":false,"optionsUrl":options,"permissions":permissions,"hostPermissions":hosts})
    }
    pub(super) fn management(&self, args: &Value) -> Result<Value, String> {
        let method = args["method"].as_str().unwrap_or_default();
        if method == "getSelf" {
            return Ok(self.info());
        }
        if !self.has("management") {
            return Err("Missing management permission".into());
        }
        let mut extensions = vec![self.info()];
        if let Some(profile) = self.storage.as_deref().and_then(Path::parent) {
            let all = directory().lock().unwrap();
            for ((path, id), receiver) in all.iter() {
                if path == profile && id != &self.package.id {
                    if let Some(ext) = receiver
                        .upgrade()
                        .filter(|ext| ext.owner.strong_count() > 0)
                    {
                        extensions.push(ext.info());
                    }
                }
            }
        }
        extensions.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        match method {
            "getAll" => Ok(Value::Array(extensions)),
            "get" => extensions
                .into_iter()
                .find(|i| i["id"] == args["id"])
                .ok_or_else(|| "Unknown extension".into()),
            _ => Err("Unsupported management operation".into()),
        }
    }
    pub fn register_receiver(self: &Arc<Self>) {
        if let Some(profile) = self.storage.as_deref().and_then(Path::parent) {
            let mut all = directory().lock().unwrap();
            all.retain(|_, v| v.strong_count() > 0);
            all.insert(
                (profile.into(), self.package.id.clone()),
                Arc::downgrade(self),
            );
        }
    }
    pub(super) fn external(
        &self,
        id: u64,
        reply: Weak<Queue>,
        args: &Value,
        connect: bool,
    ) -> Result<Value, String> {
        let unavailable = "No receiving extension";
        let profile = self
            .storage
            .as_deref()
            .and_then(Path::parent)
            .ok_or(unavailable)?;
        let target = args["extensionId"].as_str().ok_or(unavailable)?;
        let receiver = directory()
            .lock()
            .unwrap()
            .get(&(profile.into(), target.into()))
            .and_then(Weak::upgrade)
            .ok_or(unavailable)?;
        if !receiver.manifest["externally_connectable"]["ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == "*" || id == &self.package.id))
        {
            return Err(unavailable.into());
        }
        if connect {
            // Use a stable order even when both workers connect simultaneously.
            let (mut source, mut dest) = match self.package.id.as_str().cmp(target) {
                std::cmp::Ordering::Equal => return Err("Use an internal port".into()),
                std::cmp::Ordering::Less => {
                    (self.state.lock().unwrap(), receiver.state.lock().unwrap())
                }
                std::cmp::Ordering::Greater => {
                    let dest = receiver.state.lock().unwrap();
                    (self.state.lock().unwrap(), dest)
                }
            };
            let sender = source.clients.get_mut(&id).ok_or("Context closed")?;
            let background = dest
                .clients
                .values_mut()
                .find(|c| c.role == Role::Background)
                .ok_or(unavailable)?;
            if sender.external.len() >= 128 || background.external.len() >= 128 {
                return Err("Too many external ports".into());
            }
            let port = next_id();
            background
                .queue
                .upgrade()
                .ok_or(unavailable)?
                .push(json!({"type":"connect","external":true,
                "request":port,"sender":{"id":self.package.id},"name":args["name"]}))?;
            let live = Arc::new(AtomicBool::new(true));
            sender.external.insert(
                port,
                Port {
                    id: port,
                    peer: background.queue.clone(),
                    live: live.clone(),
                },
            );
            background.external.insert(
                port,
                Port {
                    id: port,
                    peer: reply,
                    live,
                },
            );
            return Ok(json!(port));
        }
        let mut state = receiver.state.lock().unwrap();
        if state.pending.len() + state.ports.len() >= 512 {
            return Err("Too many pending messages".into());
        }
        let (&to, client) = state
            .clients
            .iter()
            .find(|(_, c)| c.role == Role::Background)
            .ok_or(unavailable)?;
        let request = next_id();
        client
            .queue
            .upgrade()
            .ok_or(unavailable)?
            .push(json!({"type":"message","external":true,
            "request":request,"sender":{"id":self.package.id},"message":args["message"]}))?;
        state.pending.insert(
            request,
            Pending {
                reply,
                to,
                token: args["token"].clone(),
                deadline: Instant::now() + Duration::from_secs(30),
            },
        );
        Ok(Value::Null)
    }
}
