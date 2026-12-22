//! Persistent optional grants. Never trust an extension-supplied display label.
use super::*;
use std::collections::BTreeSet;

fn host(name: &str) -> bool {
    name == "<all_urls>" || name.contains("://")
}
fn declared(manifest: &Value) -> impl Iterator<Item = &str> {
    ["optional_permissions", "optional_host_permissions"]
        .into_iter()
        .flat_map(|key| manifest[key].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
}
fn supported(name: &str) -> bool {
    matches!(
        name,
        "tabs"
            | "activeTab"
            | "webNavigation"
            | "contextMenus"
            | "notifications"
            | "management"
            | "cookies"
            | "sessions"
            | "browsingData"
            | "pageCapture"
            | "contentSettings"
    ) || (host(name) && Pattern::parse(name).is_ok())
}
fn details(names: &BTreeSet<String>) -> Value {
    let (origins, permissions): (Vec<_>, Vec<_>) = names.iter().partition(|n| host(n));
    json!({"origins":origins,"permissions":permissions})
}
// Compare wildcard scopes as sets. Matching a single sample hostname would
// incorrectly allow an exact grant to authorize a wildcard request.
fn covers(grant: &str, requested: &str) -> bool {
    if grant == requested {
        return true;
    }
    let (Ok(g), Ok(r)) = (Pattern::parse(grant), Pattern::parse(requested)) else {
        return false;
    };
    if g.scheme != "*" && g.scheme != r.scheme {
        return false;
    }
    let domain = r.host.strip_prefix("*.").unwrap_or(&r.host);
    let host_ok = g.host == "*"
        || g.host == r.host
        || g.host.strip_prefix("*.").is_some_and(|suffix| {
            domain == suffix
                || domain
                    .strip_suffix(suffix)
                    .is_some_and(|p| p.ends_with('.'))
        });
    let path_ok = g.path == r.path
        || g.path
            .strip_suffix('*')
            .is_some_and(|prefix| !prefix.contains('*') && r.path.starts_with(prefix));
    host_ok && path_ok
}
fn optional(manifest: &Value, name: &str) -> bool {
    !name.chars().any(char::is_control)
        && supported(name)
        && declared(manifest).any(|scope| covers(scope, name))
}
pub(super) fn restore(manifest: &Value, data: &Value) -> BTreeSet<String> {
    data["grants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| optional(manifest, name))
        .map(String::from)
        .collect()
}

impl Broker {
    pub(in crate::extensions) fn permits(&self, url: &wurl::Url) -> bool {
        let matches = |p: &Pattern| p.matches(url.scheme(), &url.hostname(), &url.path_str());
        self.hosts.iter().any(matches)
            || self
                .grants
                .read()
                .unwrap()
                .iter()
                .filter(|n| host(n))
                .any(|n| Pattern::parse(n).is_ok_and(|p| matches(&p)))
    }

    fn covers_permission(&self, name: &str) -> bool {
        if !host(name) {
            return self.has(name);
        }
        ["permissions", "host_permissions"]
            .iter()
            .flat_map(|key| self.manifest[*key].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .any(|grant| covers(grant, name))
            || self
                .grants
                .read()
                .unwrap()
                .iter()
                .any(|grant| covers(grant, name))
    }

    pub(super) fn permission_call(
        self: &Arc<Self>,
        s: &mut State,
        id: u64,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let mut names = BTreeSet::new();
        for key in ["permissions", "origins"] {
            if let Some(list) = args.get(key) {
                for entry in list.as_array().ok_or("Expected permission list")? {
                    let name = entry.as_str().ok_or("Invalid permission")?;
                    if host(name) != (key == "origins") {
                        return Err("Wrong permission type".into());
                    }
                    if op == "containsPermissions" {
                        if !self.covers_permission(name) {
                            return Ok(Value::Bool(false));
                        }
                        continue;
                    }
                    if op == "requestPermissions" && self.covers_permission(name) {
                        continue;
                    }
                    if !optional(&self.manifest, name) {
                        return Err(format!(
                            "Unsupported or undeclared optional permission {name}"
                        ));
                    }
                    names.insert(name.to_owned());
                }
            }
        }
        if op == "containsPermissions" {
            return Ok(Value::Bool(true));
        }
        if op == "removePermissions" {
            let revoked = self
                .grants
                .read()
                .unwrap()
                .iter()
                .filter(|grant| names.iter().any(|name| covers(name, grant)))
                .cloned()
                .collect();
            return self.change(s, revoked, false).map(Value::Bool);
        }
        let reply = s.clients[&id].queue.clone();
        let token = args["token"].clone();
        names.retain(|n| !self.has(n));
        if names.is_empty() {
            reply
                .upgrade()
                .ok_or("Context closed")?
                .push(json!({"type":"response","token":token,"value":true}))?;
            return Ok(Value::Null);
        }
        if !s
            .gesture
            .take()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return Err("Request optional access from a toolbar action".into());
        }
        let mut lines = vec![
            format!(
                "Additional access for {}",
                self.manifest["name"].as_str().unwrap_or_default()
            ),
            format!("Extension ID  {}", self.package.id),
        ];
        lines.extend(names.iter().map(|n| format!("Allow  {n}")));
        s.requests.push_back(TabRequest {
            window_id: s.windows.current(),
            operation: TabOperation::Permission(lines),
            reply,
            token,
            grant: Some((Arc::downgrade(self), Grant::Optional(names))),
        });
        Ok(Value::Null)
    }
    fn change(
        &self,
        s: &mut State,
        mut names: BTreeSet<String>,
        allow: bool,
    ) -> Result<bool, String> {
        let mut next = self.grants.read().unwrap().clone();
        names.retain(|n| {
            if allow {
                next.insert(n.clone())
            } else {
                next.remove(n)
            }
        });
        if names.is_empty() {
            return Ok(true);
        }
        let mut data = s.data.clone();
        data["grants"] = json!(next);
        self.save(&data)?;
        s.data = data;
        *self.grants.write().unwrap() = next;
        if names.iter().any(|n| n == "cookies" || host(n)) {
            for client in s.clients.values_mut() {
                client.cookies = self.cookie_listener(client.role);
            }
        }
        for tab in s.tabs.values_mut() {
            tab.host = wurl::Url::parse(&tab.url).is_ok_and(|u| self.permits(&u));
            if !self.has("activeTab") {
                tab.granted = false;
            }
        }
        if !allow {
            if !self.has("sessions") {
                s.closed.clear()
            }
            if !self.has("contextMenus") {
                s.menus.clear()
            }
            if !self.has("notifications") {
                s.controls.clear_notices()
            }
            let revoked = s
                .tabs
                .iter()
                .filter(|(_, t)| !t.host)
                .map(|(&id, _)| id)
                .collect::<Vec<_>>();
            for id in revoked {
                devtools::forget(s, id)
            }
        }
        let event = json!({"type":if allow{"permissionsAdded"}else{"permissionsRemoved"},"details":details(&names)});
        for c in s
            .clients
            .values()
            .filter(|c| !matches!(c.role, Role::Content(..) | Role::User(..) | Role::Offscreen))
        {
            if let Some(q) = c.queue.upgrade() {
                let _ = q.push(event.clone());
            }
        }
        Ok(true)
    }
}

impl TabRequest {
    pub fn decide(self, allow: bool) {
        self.decide_media(allow, None)
    }
    pub fn decide_media(mut self, allow: bool, source: Option<DesktopSource>) {
        let Some((weak, grant)) = self.grant.take() else {
            return;
        };
        let Some(broker) = weak.upgrade() else { return };
        let Some(q) = self.reply.upgrade() else {
            return;
        };
        let mut s = broker.state.lock().unwrap();
        let valid = s
            .clients
            .values()
            .any(|c| Weak::ptr_eq(&c.queue, &self.reply));
        let outcome = match grant {
            Grant::Optional(names) if allow && valid => {
                broker.change(&mut s, names, true).map(Value::Bool)
            }
            Grant::Optional(_) => Ok(Value::Bool(false)),
            Grant::Share(chooser) => s.approve_share(&chooser, allow && valid, source),
        };
        let event = match outcome {
            Ok(value) => json!({"type":"response","token":self.token,"value":value}),
            Err(error) => json!({"type":"response","token":self.token,"error":error}),
        };
        let _ = q.push(event);
        self.reply = Weak::new();
    }
}
