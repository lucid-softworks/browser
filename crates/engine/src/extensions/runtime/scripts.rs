//! Validate the entire proposed registration set before changing live or saved scripts.
use super::*;
use crate::extensions::{compile_scripts, Rule};

pub(super) fn compile(package: &Package, scripts: &[Value]) -> Result<Arc<[Rule]>, String> {
    if scripts.len() > 500 {
        return Err("Too many registered scripts".into());
    }
    let declarations = scripts
        .iter()
        .map(|v| serde_json::from_value(v.clone()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let mut remaining = 32 * 1024 * 1024;
    compile_scripts(declarations, &mut |file| {
        package.text(file.strip_prefix('/').unwrap_or(file), &mut remaining)
    })
    .map(Arc::from)
}

pub(super) fn compile_users(package: &Package, scripts: &[Value]) -> Result<Arc<[Rule]>, String> {
    if scripts.len() > 500 {
        return Err("Too many user scripts".into());
    }
    let mut remaining = 32u64 * 1024 * 1024;
    let mut rules = Vec::new();
    for script in scripts {
        let mut declaration = script.clone();
        let world = match script
            .get("world")
            .and_then(Value::as_str)
            .unwrap_or("USER_SCRIPT")
        {
            "USER_SCRIPT" => Some(
                script
                    .get("worldId")
                    .map(|id| id.as_str().ok_or("Invalid world ID"))
                    .transpose()?
                    .unwrap_or_default(),
            ),
            "MAIN" if script.get("worldId").is_none() => None,
            _ => return Err("Invalid user script world".into()),
        };
        if world.is_some_and(|w| w.starts_with('_') || w.len() > 256) || script.get("css").is_some()
        {
            return Err("Invalid user script options".into());
        }
        declaration["world"] = json!(if world.is_some() { "ISOLATED" } else { "MAIN" });
        let sources = script["js"]
            .as_array()
            .ok_or("Expected user script sources")?;
        declaration["js"] = json!(vec!["source"; sources.len()]);
        let mut sources = sources.iter();
        let mut compiled = compile_scripts(
            vec![serde_json::from_value(declaration).map_err(|e| e.to_string())?],
            &mut |_| {
                let source = sources.next().ok_or("Missing script source")?;
                match (source.get("file"), source.get("code")) {
                    (Some(Value::String(file)), None) => {
                        package.text(file.trim_start_matches('/'), &mut remaining)
                    }
                    (None, Some(Value::String(code))) => {
                        remaining = remaining
                            .checked_sub(code.len() as u64)
                            .ok_or("User script size limit")?;
                        Ok(code.clone())
                    }
                    _ => Err("Expected one file or code source".into()),
                }
            },
        )?;
        compiled[0].user_world = world.map(str::to_owned);
        rules.extend(compiled);
    }
    Ok(rules.into())
}

impl Broker {
    pub(in crate::extensions) fn world_id(&self, name: &str) -> Option<usize> {
        let mut ids = self.world_ids.lock().unwrap();
        if ids.len() >= 512 && !ids.contains_key(name) {
            return None;
        }
        // Native extension worlds use small vector indices.
        Some(
            *ids.entry(name.to_owned())
                .or_insert_with(|| usize::MAX - next_id() as usize),
        )
    }
    pub(in crate::extensions) fn block_connections(&self, name: &str) -> bool {
        self.state.lock().unwrap().data["userWorlds"][name]["csp"] == "connect-src 'none'"
    }
    pub(super) fn user_injection(
        &self,
        s: &State,
        args: &Value,
        request: u64,
        frame: u64,
        url: &str,
    ) -> Result<Value, String> {
        let mut definition = json!({"matches":["<all_urls>"],"js":args["js"]});
        for key in ["world", "worldId"] {
            if let Some(value) = args.get(key) {
                definition[key] = value.clone()
            }
        }
        let rules = compile_users(&self.package, &[definition])?;
        let rule = &rules[0];
        let world = rule
            .user_world
            .as_deref()
            .map(|name| self.world_id(name).ok_or("Too many user worlds"))
            .transpose()?;
        let source = rule
            .js
            .iter()
            .map(|s| s.as_ref())
            .collect::<Vec<_>>()
            .join("\n;\n");
        Ok(
            json!({"type":"mainInject","source":source,"request":request,"frameId":frame,"userWorld":world,"url":url,"blockConnections":rule.user_world.as_ref().is_some_and(|n|s.data["userWorlds"][n]["csp"]=="connect-src 'none'")}),
        )
    }

    pub(in crate::extensions) fn users(&self) -> Arc<[Rule]> {
        self.state.lock().unwrap().users.clone()
    }

    pub(in crate::extensions) fn registered(&self) -> Arc<[Rule]> {
        self.state.lock().unwrap().compiled.clone()
    }
    pub(super) fn script_call(
        &self,
        s: &mut State,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let user = op.starts_with("userScripts.");
        let mut next = if user {
            s.data["userScripts"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        } else {
            s.scripts.clone()
        };
        let op = match op {
            "userScripts.getScripts" => "getRegisteredContentScripts",
            "userScripts.register" => "registerContentScripts",
            "userScripts.unregister" => "unregisterContentScripts",
            "userScripts.update" => "updateContentScripts",
            o => o,
        };
        if matches!(
            op,
            "getRegisteredContentScripts" | "unregisterContentScripts"
        ) {
            let ids = args
                .get("ids")
                .map(|v| serde_json::from_value::<BTreeSet<String>>(v.clone()))
                .transpose()
                .map_err(|e| e.to_string())?;
            let selected = |v: &Value| {
                ids.as_ref()
                    .is_none_or(|ids| ids.contains(v["id"].as_str().unwrap_or_default()))
            };
            if op == "getRegisteredContentScripts" {
                return Ok(Value::Array(next.into_iter().filter(selected).collect()));
            }
            if ids
                .as_ref()
                .is_some_and(|set| set.iter().any(|id| !next.iter().any(|v| v["id"] == *id)))
            {
                return Err("Unknown script ID".into());
            }
            next.retain(|v| !selected(v));
        } else {
            let mut seen = BTreeSet::new();
            for item in args.as_array().ok_or("Expected an array of scripts")? {
                let id = item["id"].as_str().ok_or("Missing script ID")?;
                if id.is_empty() || id.starts_with('_') || !seen.insert(id) {
                    return Err("Invalid or duplicate script ID".into());
                }
                if item
                    .get("persistAcrossSessions")
                    .is_some_and(|v| !v.is_boolean())
                {
                    return Err("Unsupported script options".into());
                }
                let old = next.iter_mut().find(|v| v["id"] == id);
                if op == "registerContentScripts" {
                    if old.is_some() {
                        return Err("Script is already registered".into());
                    }
                    next.push(item.clone())
                } else {
                    old.ok_or("Unknown script ID")?
                        .as_object_mut()
                        .ok_or("Invalid registration")?
                        .extend(item.as_object().unwrap().clone());
                }
            }
        }
        if user {
            let compiled = compile_users(&self.package, &next)?;
            let mut data = s.data.clone();
            data["userScripts"] = Value::Array(next);
            self.save(&data)?;
            s.data = data;
            s.users = compiled;
            return Ok(Value::Null);
        }
        let compiled = compile(&self.package, &next)?;
        let mut data = s.data.clone();
        data["registeredScripts"] = json!(next
            .iter()
            .filter(|v| v["persistAcrossSessions"] != false)
            .collect::<Vec<_>>());
        self.save(&data)?;
        s.data = data;
        s.scripts = next;
        s.compiled = compiled;
        Ok(Value::Null)
    }
}

impl Broker {
    pub(super) fn world_settings(
        &self,
        s: &mut State,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let mut worlds = s.data["userWorlds"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if op == "userScripts.getWorldConfigurations" {
            return Ok(Value::Array(worlds.into_values().collect()));
        }
        let name = args
            .get("worldId")
            .map(|v| v.as_str().ok_or("Invalid world ID"))
            .transpose()?
            .unwrap_or("");
        if name.starts_with('_') || name.len() > 256 {
            return Err("Invalid world ID".into());
        }
        if op == "userScripts.resetWorldConfiguration" {
            worlds.remove(name);
        } else {
            let csp = args
                .get("csp")
                .map(|v| {
                    let text = v
                        .as_str()
                        .ok_or("Invalid user world CSP")?
                        .trim()
                        .trim_end_matches(';');
                    match text.split_ascii_whitespace().collect::<Vec<_>>().as_slice() {
                        ["connect-src", "'none'"] => Ok("connect-src 'none'"),
                        ["connect-src", "'self'"] => Ok("connect-src 'self'"),
                        _ => Err("Unsupported user world CSP directive or source"),
                    }
                })
                .transpose()?;
            if worlds.len() >= 16 && !worlds.contains_key(name) {
                return Err("Too many configured user worlds".into());
            }
            let messaging = args
                .get("messaging")
                .map(|v| v.as_bool().ok_or("Invalid messaging flag"))
                .transpose()?
                .unwrap_or_else(|| worlds.get(name).is_some_and(|v| v["messaging"] == true));
            let mut settings = worlds.get(name).cloned().unwrap_or_else(|| json!({}));
            settings["messaging"] = json!(messaging);
            if let Some(csp) = csp {
                settings["csp"] = json!(csp);
            }
            if !name.is_empty() {
                settings["worldId"] = json!(name)
            }
            worlds.insert(name.into(), settings);
        }
        let mut data = s.data.clone();
        data["userWorlds"] = Value::Object(worlds);
        self.save(&data)?;
        if data["userWorlds"][name]["messaging"] != true {
            if let Some(&world) = self.world_ids.lock().unwrap().get(name) {
                s.clients
                    .retain(|_, c| !matches!(c.role, Role::User(_, _, id) if id == world));
            }
        }
        s.data = data;
        Ok(Value::Null)
    }
    pub(in crate::extensions) fn messaging_worlds(
        self: &Arc<Self>,
        tab: u64,
        frame: u64,
        parent: u64,
        url: &str,
    ) -> Vec<js::ContentWorld> {
        let worlds = self.state.lock().unwrap().data["userWorlds"].clone();
        worlds
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, config)| config["messaging"] == true)
            .filter_map(|(name, config)| {
                let id = self.world_id(name)?;
                Some(js::ContentWorld {
                    id,
                    page_url: url.into(),
                    block_connections: config["csp"] == "connect-src 'none'",
                    bridge: Some(self.bind_endpoint(
                        Role::User(tab, frame, id),
                        parent,
                        Some(url.into()),
                    )),
                })
            })
            .collect()
    }
}
