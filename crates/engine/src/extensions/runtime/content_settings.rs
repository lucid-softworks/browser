//! Per-extension, persistent regular-profile content settings.
use super::*;

struct Site {
    pattern: Pattern,
    port: Option<u16>,
}
impl Site {
    fn parse(raw: &str) -> Result<Self, String> {
        let (pattern, port) = if let Some((scheme, rest)) = raw.split_once("://") {
            let (authority, path) = rest.split_once('/').ok_or("Missing pattern path")?;
            if path != "*" {
                return Err("Content patterns require /*".into());
            }
            if let Some((host, port)) = authority.rsplit_once(':') {
                let port = if port == "*" {
                    None
                } else {
                    Some(port.parse().map_err(|_| "Invalid port")?)
                };
                (Pattern::parse(&format!("{scheme}://{host}/*"))?, port)
            } else {
                (Pattern::parse(raw)?, None)
            }
        } else {
            (Pattern::parse(raw)?, None)
        };
        Ok(Self { pattern, port })
    }
    fn matches(&self, url: &wurl::Url) -> bool {
        (self.port.is_none() || self.port == url.port_or_default())
            && self
                .pattern
                .matches(url.scheme(), &url.hostname(), &url.path_str())
    }
    fn specificity(&self) -> (bool, usize, bool, bool) {
        (
            !self.pattern.host.starts_with('*'),
            self.pattern.host.len(),
            self.pattern.scheme != "*",
            self.port.is_some(),
        )
    }
}
struct Rule {
    primary: Site,
    secondary: Site,
    block: bool,
}
impl Rule {
    fn parse(v: &Value) -> Result<Self, String> {
        let primary = Site::parse(
            v["primaryPattern"]
                .as_str()
                .ok_or("Expected primary pattern")?,
        )?;
        let secondary = Site::parse(
            v["secondaryPattern"]
                .as_str()
                .ok_or("Expected secondary pattern")?,
        )?;
        let block = match v["setting"].as_str() {
            Some("allow") => false,
            Some("block") => true,
            _ => return Err("Expected allow or block".into()),
        };
        Ok(Self {
            primary,
            secondary,
            block,
        })
    }
}
fn decision(rules: &[Rule], primary: &wurl::Url, secondary: &wurl::Url) -> Option<bool> {
    rules
        .iter()
        .filter(|r| r.primary.matches(primary) && r.secondary.matches(secondary))
        .max_by_key(|r| (r.primary.specificity(), r.secondary.specificity()))
        .map(|r| r.block)
}
#[derive(Default)]
pub(super) struct Settings(HashMap<String, Vec<Rule>>);
impl Settings {
    pub fn load(data: &Value) -> Result<Self, String> {
        let mut map = HashMap::new();
        for (kind, entries) in data["contentSettings"].as_object().into_iter().flatten() {
            let rules = entries
                .as_array()
                .ok_or("Invalid content settings")?
                .iter()
                .map(Rule::parse)
                .collect::<Result<Vec<_>, _>>()?;
            map.insert(kind.clone(), rules);
        }
        Ok(Self(map))
    }
}
impl Broker {
    pub(in crate::extensions) fn content_blocked(
        &self,
        kind: &str,
        primary: &wurl::Url,
        secondary: &wurl::Url,
    ) -> Option<bool> {
        if !self.has("contentSettings") {
            return None;
        }
        let settings = self.content_settings.read().unwrap();
        decision(settings.0.get(kind)?, primary, secondary)
    }
    pub(super) fn content_setting(&self, s: &mut State, a: &Value) -> Result<Value, String> {
        let kind = a["kind"]
            .as_str()
            .filter(|k| matches!(*k, "javascript" | "images" | "sound"))
            .ok_or("Unsupported content setting")?;
        let d = &a["details"];
        if d["incognito"] == true
            || d.get("scope").is_some_and(|scope| scope != "regular")
            || d.get("resourceIdentifier").is_some()
        {
            return Err("Expected a regular profile rule".into());
        }
        let mut data = s.data.clone();
        match a["method"].as_str() {
            Some("get") => {
                let parse = |v: &Value| {
                    wurl::Url::parse(&tab_url(v)?).map_err(|_| "Invalid site URL".to_string())
                };
                let primary = parse(&d["primaryUrl"])?;
                let secondary = d.get("secondaryUrl").map(parse).transpose()?;
                let block = self
                    .content_blocked(kind, &primary, secondary.as_ref().unwrap_or(&primary))
                    .unwrap_or(false);
                return Ok(json!({"setting":if block{"block"}else{"allow"}}));
            }
            Some("clear") => data["contentSettings"][kind] = json!([]),
            Some("set") => {
                let item = json!({"primaryPattern":d["primaryPattern"],"secondaryPattern":d.get("secondaryPattern").cloned().unwrap_or(json!("<all_urls>")),"setting":d["setting"]});
                Rule::parse(&item)?;
                let mut rules = data["contentSettings"][kind]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                rules.retain(|r| {
                    r["primaryPattern"] != item["primaryPattern"]
                        || r["secondaryPattern"] != item["secondaryPattern"]
                });
                if rules.len() >= 1024 {
                    return Err("Content setting limit reached".into());
                }
                rules.push(item);
                data["contentSettings"][kind] = Value::Array(rules);
            }
            _ => return Err("Unknown content setting operation".into()),
        }
        let compiled = Settings::load(&data)?;
        self.save(&data)?;
        s.data = data;
        *self.content_settings.write().unwrap() = compiled;
        Ok(Value::Null)
    }
}
