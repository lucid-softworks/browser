//! Shared profile settings. Keep only weak references here so unloading a
//! controller restores the next active extension's setting.
use super::*;
use std::sync::OnceLock;

#[derive(Default)]
pub(in crate::extensions) struct Profile {
    entries: Mutex<HashMap<String, Vec<(String, Weak<Value>)>>>,
    listeners: Mutex<Vec<(String, Weak<Queue>)>>,
}

fn default_value(key: &str) -> Result<Value, String> {
    match key {
        "doNotTrackEnabled" => Ok(json!(false)),
        "referrersEnabled" => Ok(json!(true)),
        "webRTCIPHandlingPolicy" => Ok(json!("default")),
        _ => Err("Unsupported privacy setting".into()),
    }
}
fn valid(key: &str, v: &Value) -> bool {
    match key {
        "webRTCIPHandlingPolicy" => {
            matches!(v.as_str(), Some("default" | "disable_non_proxied_udp"))
        }
        "doNotTrackEnabled" | "referrersEnabled" => v.is_boolean(),
        _ => false,
    }
}
impl Profile {
    pub(super) fn open(path: Option<&Path>) -> Arc<Self> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Weak<Profile>>>> = OnceLock::new();
        let Some(path) = path else {
            return Arc::default();
        };
        let mut all = ALL.get_or_init(Default::default).lock().unwrap();
        if let Some(profile) = all.get(path).and_then(Weak::upgrade) {
            return profile;
        }
        let profile = Arc::default();
        all.insert(path.into(), Arc::downgrade(&profile));
        profile
    }
    fn current(&self, key: &str) -> Option<(String, Arc<Value>)> {
        self.entries
            .lock()
            .unwrap()
            .get(key)?
            .iter()
            .rev()
            .find_map(|(owner, v)| Some((owner.clone(), v.upgrade()?)))
    }
    pub fn dnt(&self) -> bool {
        self.current("doNotTrackEnabled")
            .is_some_and(|(_, v)| *v == true)
    }
    pub fn external_udp(&self) -> bool {
        self.current("webRTCIPHandlingPolicy")
            .is_none_or(|(_, v)| *v != "disable_non_proxied_udp")
    }
    pub fn filter(&self, headers: &mut Vec<(String, String)>) {
        if self.dnt() {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("dnt"));
            headers.push(("DNT".into(), "1".into()));
        }
        if self
            .current("referrersEnabled")
            .is_some_and(|(_, v)| *v == false)
        {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("referer"));
        }
    }
    fn describe(&self, key: &str, id: &str) -> Value {
        if let Some((owner, v)) = self.current(key) {
            json!({"value":*v,"levelOfControl":if id==owner{"controlled_by_this_extension"}else{"controlled_by_other_extensions"}})
        } else {
            json!({"value":default_value(key).unwrap_or_default(),"levelOfControl":"controllable_by_this_extension"})
        }
    }
    pub(super) fn listen(&self, id: &str, q: &Arc<Queue>) {
        let mut listeners = self.listeners.lock().unwrap();
        listeners.retain(|(_, q)| q.strong_count() > 0);
        listeners.push((id.into(), Arc::downgrade(q)));
    }
    fn update(&self, owner: &str, key: &str, value: Option<&Arc<Value>>) {
        let previous = self.describe(key, owner);
        {
            let mut all = self.entries.lock().unwrap();
            let entries = all.entry(key.into()).or_default();
            entries.retain(|(id, v)| id != owner && v.strong_count() > 0);
            if let Some(v) = value {
                entries.push((owner.into(), Arc::downgrade(v)));
            }
        }
        if previous != self.describe(key, owner) {
            for (id, q) in self.listeners.lock().unwrap().iter() {
                if let Some(queue) = q.upgrade() {
                    let _ = queue
                        .push(json!({"type":"privacy","key":key,"details":self.describe(key,id)}));
                }
            }
        }
    }
}
impl Broker {
    pub(super) fn restore_privacy(&self) {
        if !self.has("privacy") {
            return;
        }
        let mut s = self.state.lock().unwrap();
        if let Some(entries) = s.data["privacy"].as_object().cloned() {
            for (key, v) in entries {
                if valid(&key, &v) {
                    let value = Arc::new(v);
                    self.privacy.update(&self.package.id, &key, Some(&value));
                    s.privacy.insert(key, value);
                }
            }
        }
    }
    pub(super) fn privacy_call(&self, s: &mut State, a: &Value) -> Result<Value, String> {
        let key = a["key"].as_str().ok_or("Missing privacy key")?;
        if a["incognito"] == true || a.get("scope").is_some_and(|v| v != "regular") {
            return Err("Expected regular profile".into());
        }
        // The engine performs neither speculative networking nor link auditing.
        // Report the effective policy without promising a writable preference.
        if matches!(key, "networkPredictionEnabled" | "hyperlinkAuditingEnabled") {
            return match a["method"].as_str() {
                Some("get") => Ok(json!({"value":false,"levelOfControl":"not_controllable"})),
                Some("clear") => Ok(Value::Null),
                _ => Err("This privacy setting is not controllable".into()),
            };
        }
        default_value(key)?;
        let value = match a["method"].as_str() {
            Some("get") => return Ok(self.privacy.describe(key, &self.package.id)),
            Some("clear") => None,
            Some("set") if valid(key, &a["value"]) => Some(Arc::new(a["value"].clone())),
            _ => return Err("Unsupported privacy operation or value".into()),
        };
        let mut data = s.data.clone();
        data["privacy"][key] = value.as_deref().cloned().unwrap_or_default();
        self.save(&data)?;
        s.data = data;
        self.privacy.update(&self.package.id, key, value.as_ref());
        if let Some(value) = value {
            s.privacy.insert(key.into(), value);
        } else {
            s.privacy.remove(key);
        }
        Ok(Value::Null)
    }
}
