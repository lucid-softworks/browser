//! Shared declarativeNetRequest rules. Scope the filter to this navigation
//! and explicitly clone it into fetch callbacks and parallel loaders.
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    RwLock,
};
use std::{cell::RefCell, sync::Arc};

#[derive(Deserialize)]
pub(super) struct Rulesets {
    rule_resources: Vec<Resource>,
}
#[derive(Deserialize)]
struct Resource {
    id: String,
    enabled: bool,
    path: String,
}

#[derive(Deserialize)]
pub(super) struct Rule {
    #[serde(skip)]
    ruleset: String,
    id: u32,
    priority: Option<u32>,
    action: Action,
    condition: Condition,
}
#[derive(Deserialize)]
struct Action {
    #[serde(rename = "type")]
    kind: Kind,
    redirect: Option<Redirect>,
    #[serde(default, rename = "requestHeaders")]
    request: Vec<Header>,
    #[serde(default, rename = "responseHeaders")]
    response: Vec<Header>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Redirect {
    url: Option<String>,
    #[serde(rename = "regexSubstitution")]
    substitution: Option<String>,
    #[serde(rename = "extensionPath")]
    extension_path: Option<String>,
    transform: Option<std::collections::BTreeMap<String, Value>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueryTransform {
    #[serde(default)]
    remove_params: Vec<String>,
    #[serde(default)]
    add_or_replace_params: Vec<QueryParam>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueryParam {
    key: String,
    value: String,
    #[serde(default)]
    replace_only: bool,
}

impl QueryTransform {
    fn parse(value: &Value) -> Result<Self, String> {
        let query: Self = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if query.remove_params.is_empty() && query.add_or_replace_params.is_empty() {
            return Err("Empty query transform".into());
        }
        Ok(query)
    }

    fn apply(self, url: &mut wurl::Url) -> Result<(), String> {
        use std::collections::{HashMap, HashSet, VecDeque};
        let remove = self
            .remove_params
            .into_iter()
            .map(|k| query_escape(&k))
            .collect::<HashSet<_>>();
        let mut by_key: HashMap<String, VecDeque<usize>> = HashMap::new();
        let mut additions = Vec::new();
        for param in self.add_or_replace_params {
            let key = query_escape(&param.key);
            by_key
                .entry(key.clone())
                .or_default()
                .push_back(additions.len());
            additions.push((
                format!("{key}={}", query_escape(&param.value)),
                param.replace_only,
            ));
        }
        let original = url.query_str();
        let mut parts = Vec::new();
        if let Some(query) = original.strip_prefix('?') {
            for part in query.split('&') {
                let key = part.split('=').next().unwrap_or_default();
                if remove.contains(key) {
                    continue;
                }
                if let Some(i) = by_key.get_mut(key).and_then(VecDeque::pop_front) {
                    parts.push(additions[i].0.clone());
                    additions[i].1 = true;
                } else {
                    parts.push(part.to_owned());
                }
            }
        }
        parts.extend(
            additions
                .iter()
                .filter(|(_, skip)| !*skip)
                .map(|(v, _)| v.clone()),
        );
        let query = parts.join("&");
        if query.len() > 65536 {
            return Err("Redirect query too long".into());
        }
        url.set("search", &query);
        Ok(())
    }
}
fn query_escape(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char)
        } else {
            write!(out, "%{byte:02X}").unwrap();
        }
    }
    out
}

impl Redirect {
    fn checked(url: &str) -> Result<String, String> {
        let dest = wurl::Url::parse(url).map_err(|_| "Invalid redirect URL")?;
        if !matches!(dest.scheme(), "http" | "https")
            || !dest.username().is_empty()
            || !dest.password().is_empty()
        {
            return Err("Expected HTTP(S) redirect without credentials".into());
        }
        Ok(dest.href())
    }
    fn validate(&self, condition: &Condition) -> Result<(), String> {
        if let Some(path) = &self.extension_path {
            if self.url.is_some()
                || self.substitution.is_some()
                || self.transform.is_some()
                || !path.starts_with('/')
                || path.contains("..")
                || path.contains([':', '?', '#', '\\'])
            {
                return Err("Invalid extension redirect".into());
            }
            return Ok(());
        }
        match (&self.url, &self.substitution, &self.transform) {
            (Some(url), None, None) => {
                Self::checked(url)?;
            }
            (None, Some(replace), None)
                if condition.regex_filter.is_some() && replace.len() <= 2048 =>
            {
                let mut chars = replace.chars();
                while let Some(c) = chars.next() {
                    if c == '\\' && !matches!(chars.next(), Some('0'..='9' | '\\')) {
                        return Err("Invalid substitution".into());
                    }
                }
            }
            (None, None, Some(fields)) if !fields.is_empty() => {
                for (key, value) in fields {
                    if key == "queryTransform" {
                        if fields.contains_key("query") {
                            return Err("Conflicting query and queryTransform".into());
                        }
                        QueryTransform::parse(value)?;
                        continue;
                    }
                    let value = value.as_str().ok_or("Invalid redirect field")?;
                    let valid = match key.as_str() {
                        "scheme" => matches!(value, "http" | "https"),
                        "host" => {
                            !value.is_empty()
                                && value
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
                                && wurl::Url::parse(&format!("https://{value}/")).is_ok()
                        }
                        "port" => value.is_empty() || value.parse::<u16>().is_ok(),
                        "path" => value.is_empty() || value.starts_with('/'),
                        "query" => value.is_empty() || value.starts_with('?'),
                        "fragment" => value.is_empty() || value.starts_with('#'),
                        _ => false,
                    };
                    if !valid {
                        return Err(format!("Invalid redirect transform field {key}"));
                    }
                }
            }
            _ => return Err("Expected one redirect destination".into()),
        }
        Ok(())
    }
    fn apply(&self, input: &wurl::Url, condition: &Condition) -> Result<String, String> {
        if let Some(url) = &self.url {
            return Self::checked(url);
        }
        let original = input.href();
        if let Some(template) = &self.substitution {
            let caps = condition
                .compiled
                .as_ref()
                .and_then(|re| re.captures(&original))
                .ok_or("Missing redirect match")?;
            let matched = caps.get(0).unwrap();
            let mut dest = original[..matched.start()].to_string();
            let mut chars = template.chars();
            while let Some(c) = chars.next() {
                if c != '\\' {
                    dest.push(c);
                    continue;
                }
                match chars.next() {
                    Some('\\') => dest.push('\\'),
                    Some(n @ '0'..='9') => {
                        if let Some(group) = caps.get(n as usize - '0' as usize) {
                            dest.push_str(group.as_str())
                        }
                    }
                    _ => return Err("Invalid substitution".into()),
                }
                if dest.len() > 65536 {
                    return Err("Redirect URL too long".into());
                }
            }
            dest.push_str(&original[matched.end()..]);
            return Self::checked(&dest);
        }
        let mut url = wurl::Url::parse(&original).map_err(|_| "Invalid redirect URL")?;
        let fields = self.transform.as_ref().ok_or("Missing transform")?;
        for (name, prop) in [
            ("scheme", "protocol"),
            ("host", "hostname"),
            ("port", "port"),
            ("path", "pathname"),
            ("query", "search"),
            ("fragment", "hash"),
        ] {
            if let Some(value) = fields.get(name).and_then(Value::as_str) {
                url.set(prop, value)
            }
        }
        if let Some(transform) = fields.get("queryTransform") {
            QueryTransform::parse(transform)?.apply(&mut url)?;
        }
        Self::checked(&url.href())
    }
}
#[derive(Deserialize)]
struct Header {
    header: String,
    operation: String,
    value: Option<String>,
}
impl Header {
    fn validate(&self, response: bool) -> Result<(), String> {
        let name = self.header.to_ascii_lowercase();
        let allowed = if response {
            matches!(
                name.as_str(),
                "content-language" | "cache-control" | "expires" | "last-modified"
            ) || self.operation == "append"
                && matches!(
                    name.as_str(),
                    "content-security-policy" | "permissions-policy"
                )
                || self.operation == "remove"
                    && matches!(name.as_str(), "set-cookie" | "location" | "refresh")
        } else {
            matches!(
                name.as_str(),
                "accept" | "accept-language" | "cache-control" | "pragma"
            )
        };
        if !allowed
            || !match self.operation.as_str() {
                "remove" => self.value.is_none(),
                "append" | "set" => self
                    .value
                    .as_ref()
                    .is_some_and(|v| v.len() <= 4096 && v.bytes().all(|b| matches!(b, 32..=126))),
                _ => false,
            }
        {
            return Err(format!("Unsupported header operation on {}", self.header));
        }
        Ok(())
    }
    fn apply(&self, headers: &mut Vec<(String, String)>) {
        let mut values = Vec::new();
        headers.retain(|(k, v)| {
            if k.eq_ignore_ascii_case(&self.header) {
                if self.operation == "append" {
                    values.push(v.clone());
                }
                false
            } else {
                true
            }
        });
        if let Some(v) = &self.value {
            values.push(v.clone());
            headers.push((self.header.clone(), values.join(", ")));
        }
    }
}
#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord, Copy, Clone)]
#[serde(rename_all = "camelCase")]
enum Kind {
    ModifyHeaders,
    Redirect,
    UpgradeScheme,
    Block,
    Allow,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Condition {
    response_headers: Vec<HeaderCondition>,
    excluded_response_headers: Vec<HeaderCondition>,
    domain_type: Option<Party>,
    url_filter: Option<String>,
    regex_filter: Option<String>,
    #[serde(skip)]
    compiled: Option<regex::Regex>,
    request_methods: Vec<String>,
    excluded_request_methods: Vec<String>,
    is_url_filter_case_sensitive: bool,
    tab_ids: Vec<i64>,
    excluded_tab_ids: Vec<i64>,
    #[serde(alias = "domains")]
    initiator_domains: Vec<String>,
    #[serde(alias = "excludedDomains")]
    excluded_initiator_domains: Vec<String>,
    request_domains: Vec<String>,
    excluded_request_domains: Vec<String>,
    resource_types: Vec<String>,
    excluded_resource_types: Vec<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Party {
    FirstParty,
    ThirdParty,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HeaderCondition {
    header: String,
    #[serde(default)]
    values: Vec<String>,
    #[serde(default)]
    excluded_values: Vec<String>,
}
impl HeaderCondition {
    fn matches(&self, headers: &[(String, String)]) -> bool {
        headers.iter().any(|(key, value)| {
            if !key.eq_ignore_ascii_case(&self.header) {
                return false;
            }
            let value = value.to_ascii_lowercase();
            let matches = |v: &String| super::glob(&v.to_ascii_lowercase(), &value);
            (self.values.is_empty() || self.values.iter().any(matches))
                && !self.excluded_values.iter().any(matches)
        })
    }
}
fn site(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() {
        host
    } else {
        psl::domain_str(host).unwrap_or(host)
    }
}
impl Condition {
    fn response_only(&self) -> bool {
        !self.response_headers.is_empty() || !self.excluded_response_headers.is_empty()
    }
    fn response_matches(&self, headers: &[(String, String)]) -> bool {
        self.response_headers.iter().all(|h| h.matches(headers))
            && !self
                .excluded_response_headers
                .iter()
                .any(|h| h.matches(headers))
    }
}
impl Rulesets {
    pub fn enabled(
        &self,
        saved: &Value,
        update: &Value,
    ) -> Result<std::collections::BTreeSet<String>, String> {
        let mut ids = std::collections::BTreeSet::new();
        let mut enabled = std::collections::BTreeSet::new();
        for r in &self.rule_resources {
            if r.id.is_empty() || r.id.starts_with('_') || !ids.insert(r.id.clone()) {
                return Err("Invalid ruleset ID".into());
            }
            if saved
                .as_array()
                .map_or(r.enabled, |list| list.iter().any(|v| v == &r.id))
            {
                enabled.insert(r.id.clone());
            }
        }
        for key in ["disableRulesetIds", "enableRulesetIds"] {
            if let Some(items) = update.get(key) {
                for item in items.as_array().ok_or("Expected ruleset ID array")? {
                    let id = item
                        .as_str()
                        .filter(|id| ids.contains(*id))
                        .ok_or("Unknown ruleset ID")?;
                    if key == "enableRulesetIds" {
                        enabled.insert(id.to_owned());
                    } else {
                        enabled.remove(id);
                    }
                }
            }
        }
        Ok(enabled)
    }
    pub fn static_rules(
        &self,
        disabled: &mut Value,
        args: &Value,
        update: bool,
        read: &mut impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Value, String> {
        let id = args["rulesetId"].as_str().ok_or("Missing ruleset ID")?;
        let set = self
            .rule_resources
            .iter()
            .find(|set| set.id == id)
            .ok_or("Unknown ruleset ID")?;
        let mut ids = serde_json::from_value::<std::collections::BTreeSet<u32>>(
            disabled.get(id).cloned().unwrap_or_else(|| json!([])),
        )
        .map_err(|e| e.to_string())?;
        if !update {
            return Ok(json!(ids));
        }
        let rules: Vec<Rule> = serde_json::from_str(&read(set.path.trim_start_matches('/'))?)
            .map_err(|e| e.to_string())?;
        let known = rules
            .iter()
            .map(|r| r.id)
            .collect::<std::collections::HashSet<_>>();
        for key in ["disableRuleIds", "enableRuleIds"] {
            if let Some(items) = args.get(key) {
                for item in items.as_array().ok_or("Expected rule IDs")? {
                    let rule = item
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .filter(|n| known.contains(n))
                        .ok_or("Unknown static rule ID")?;
                    if key == "disableRuleIds" {
                        ids.insert(rule);
                    } else {
                        ids.remove(&rule);
                    }
                }
            }
        }
        disabled[id] = json!(ids);
        Ok(Value::Null)
    }

    pub fn load(
        &self,
        enabled: &std::collections::BTreeSet<String>,
        disabled: &Value,
        read: &mut impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Arc<[Rule]>, String> {
        let mut rules = Vec::new();
        for set in self
            .rule_resources
            .iter()
            .filter(|r| enabled.contains(&r.id))
        {
            let mut entries: Vec<Rule> =
                serde_json::from_str(&read(set.path.trim_start_matches('/'))?)
                    .map_err(|e| format!("{}: {e}", set.path))?;
            validate(&mut entries)?;
            if let Some(ids) = disabled.get(&set.id) {
                let ids: std::collections::HashSet<u32> =
                    serde_json::from_value(ids.clone()).map_err(|e| e.to_string())?;
                entries.retain(|entry| !ids.contains(&entry.id));
            }
            for rule in &mut entries {
                rule.ruleset.clone_from(&set.id);
            }
            rules.extend(entries);
        }
        rules.sort_by_key(|r| std::cmp::Reverse((r.priority.unwrap_or(1), r.action.kind)));
        Ok(rules.into())
    }
}

fn validate(entries: &mut [Rule]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    let mut regex_count = 0;
    for rule in entries {
        if !ids.insert(rule.id) {
            return Err("Duplicate rule ID".into());
        }
        let action = &mut rule.action;
        if action.kind == Kind::Redirect {
            let redirect = action.redirect.as_mut().ok_or("Missing redirect URL")?;
            redirect.validate(&rule.condition)?;
        }
        if action.kind == Kind::ModifyHeaders {
            if action.request.is_empty() && action.response.is_empty() {
                return Err("Missing header changes".into());
            }
            for h in &action.request {
                h.validate(false)?
            }
            for h in &action.response {
                h.validate(true)?
            }
        }
        let c = &mut rule.condition;
        if c.response_only()
            && !matches!(action.kind, Kind::Block | Kind::Allow | Kind::ModifyHeaders)
        {
            return Err("Unsupported response condition".into());
        }
        if rule.id == 0
            || rule.priority == Some(0)
            || c.url_filter
                .as_ref()
                .is_some_and(|p| p.is_empty() || !p.is_ascii() || p.len() > 2048)
        {
            return Err(format!("Invalid network rule {}", rule.id));
        }
        if let Some(pattern) = &c.regex_filter {
            regex_count += 1;
            if regex_count > 1000
                || c.url_filter.is_some()
                || pattern.is_empty()
                || pattern.len() > 2048
                || !pattern.is_ascii()
            {
                return Err(format!("Invalid regex filter for rule {}", rule.id));
            }
            c.compiled = Some(
                regex::RegexBuilder::new(pattern)
                    .unicode(false)
                    .case_insensitive(!c.is_url_filter_case_sensitive)
                    .size_limit(128 * 1024)
                    .dfa_size_limit(128 * 1024)
                    .build()
                    .map_err(|e| e.to_string())?,
            );
        }
        if !c.is_url_filter_case_sensitive {
            if let Some(p) = &mut c.url_filter {
                p.make_ascii_lowercase()
            }
        }
    }

    Ok(())
}

#[derive(Default)]
pub(super) struct Changes {
    pub packaged: Option<Arc<[Rule]>>,
    dynamic: Vec<Rule>,
    session: Vec<Rule>,
}
pub(super) type Shared = Arc<RwLock<Changes>>;

impl Rule {
    pub(super) fn identity(&self) -> Value {
        json!({"ruleId":self.id,"rulesetId":self.ruleset})
    }
}
impl Changes {
    pub(super) fn test_outcome(
        &self,
        args: &Value,
        requires_host: bool,
        permitted: bool,
    ) -> Result<Value, String> {
        let req = &args["request"];
        let url = wurl::Url::parse(req["url"].as_str().ok_or("Missing request URL")?)
            .map_err(|_| "Invalid URL")?;
        let kind = req["type"].as_str().ok_or("Missing resource type")?;
        let tab = req["tabId"].as_i64().unwrap_or(-1) as u64;
        let method = req["method"].as_str().unwrap_or("get");
        let initiator = req
            .get("initiator")
            .map(|v| {
                wurl::Url::parse(v.as_str().ok_or("Invalid initiator")?)
                    .map(|u| u.hostname())
                    .map_err(|_| "Invalid initiator")
            })
            .transpose()?;
        let mut headers = vec![];
        if let Some(fields) = args["options"].get("responseHeaders") {
            for (name, values) in fields.as_object().ok_or("Invalid headers")? {
                for v in values.as_array().ok_or("Invalid header values")? {
                    headers.push((
                        name.clone(),
                        v.as_str().ok_or("Invalid header value")?.to_owned(),
                    ));
                }
            }
        }
        let mut candidates = vec![];
        for rule in self
            .packaged
            .as_deref()
            .unwrap_or_default()
            .iter()
            .chain(&self.dynamic)
            .chain(&self.session)
        {
            let c = &rule.condition;
            if (!permitted
                && (requires_host
                    || matches!(rule.action.kind, Kind::Redirect | Kind::ModifyHeaders)))
                || rule.action.kind == Kind::UpgradeScheme && url.scheme() != "http"
                || c.response_only()
                    && (args["options"].get("responseHeaders").is_none()
                        || !c.response_matches(&headers))
                || !c.matches(&url, kind, method, tab, initiator.as_deref())
            {
                continue;
            }
            candidates.push(rule);
        }
        let mut matched = vec![];
        let winner = candidates
            .iter()
            .copied()
            .filter(|r| r.action.kind != Kind::ModifyHeaders)
            .max_by_key(|r| (r.priority.unwrap_or(1), r.action.kind));
        if let Some(rule) = winner {
            matched.push(rule.identity());
        }
        if winner.is_none_or(|r| r.action.kind == Kind::Allow) {
            let priority = winner.map_or(0, |r| r.priority.unwrap_or(1));
            matched.extend(
                candidates
                    .into_iter()
                    .filter(|r| {
                        r.action.kind == Kind::ModifyHeaders && r.priority.unwrap_or(1) > priority
                    })
                    .map(Rule::identity),
            );
        }
        Ok(json!({"matchedRules":matched}))
    }

    pub fn parse(value: &Value) -> Result<Vec<Rule>, String> {
        if value.is_null() {
            return Ok(vec![]);
        }
        let mut rules: Vec<Rule> =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if rules.len() > 5000 {
            return Err("Rule limit exceeded".into());
        }
        validate(&mut rules)?;
        Ok(rules)
    }
    pub fn replace(&mut self, session: bool, mut rules: Vec<Rule>) {
        for rule in &mut rules {
            rule.ruleset = if session { "_session" } else { "_dynamic" }.into();
        }
        if session {
            self.session = rules
        } else {
            self.dynamic = rules
        }
    }
}
pub(super) fn edit(current: &Value, args: &Value, update: bool) -> Result<Value, String> {
    let mut rules = current.as_array().cloned().unwrap_or_default();
    let key = if update { "removeRuleIds" } else { "ruleIds" };
    if let Some(value) = args.get(key) {
        let ids: std::collections::HashSet<u32> =
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        rules.retain(|rule| ids.contains(&(rule["id"].as_u64().unwrap_or(0) as u32)) != update);
    }
    if update {
        if let Some(add) = args.get("addRules") {
            rules.extend_from_slice(add.as_array().ok_or("Expected addRules array")?);
        }
    }
    Ok(json!(rules))
}

fn domain(host: &str, name: &str) -> bool {
    host == name || host.strip_suffix(name).is_some_and(|p| p.ends_with('.'))
}

impl Condition {
    fn matches(
        &self,
        url: &wurl::Url,
        kind: &str,
        method: &str,
        tab: u64,
        initiator: Option<&str>,
    ) -> bool {
        let contains = |domains: &[String]| {
            initiator.is_some_and(|host| {
                domains
                    .iter()
                    .any(|d| domain(host, &d.to_ascii_lowercase()))
            })
        };
        if (!self.tab_ids.is_empty() && !self.tab_ids.contains(&(tab as i64)))
            || self.excluded_tab_ids.contains(&(tab as i64))
            || (!self.initiator_domains.is_empty() && !contains(&self.initiator_domains))
            || contains(&self.excluded_initiator_domains)
        {
            return false;
        }

        let accepts = |list: &[String]| list.iter().any(|m| m.eq_ignore_ascii_case(method));
        if (!self.request_methods.is_empty() && !accepts(&self.request_methods))
            || accepts(&self.excluded_request_methods)
        {
            return false;
        }
        let host = url.hostname();
        if let Some(party) = &self.domain_type {
            let first = initiator.is_some_and(|other| site(other) == site(&host));
            if first != (*party == Party::FirstParty) {
                return false;
            }
        }
        let has = |set: &[String]| set.iter().any(|d| domain(&host, &d.to_ascii_lowercase()));
        if (!self.request_domains.is_empty() && !has(&self.request_domains))
            || has(&self.excluded_request_domains)
        {
            return false;
        }
        let includes = |set: &[String]| set.iter().any(|t| t == kind);
        if includes(&self.excluded_resource_types)
            || if self.resource_types.is_empty() {
                kind == "main_frame"
            } else {
                !includes(&self.resource_types)
            }
        {
            return false;
        }
        if let Some(re) = &self.compiled {
            return re.is_match(&url.href());
        }
        let Some(filter) = self.url_filter.as_deref() else {
            return true;
        };
        let mut value = url.href();
        if !self.is_url_filter_case_sensitive {
            value.make_ascii_lowercase()
        }
        if let Some(pattern) = filter.strip_prefix("||") {
            // Anchor at the actual host, never at credentials or a URL in a query string.
            let mut authority = url.host_str() + &url.path_str() + &url.query_str();
            if !self.is_url_filter_case_sensitive {
                authority.make_ascii_lowercase()
            }
            return matches_filter(pattern, &authority)
                || host
                    .match_indices('.')
                    .any(|(i, _)| matches_filter(pattern, &authority[i + 1..]));
        }
        if let Some(pattern) = filter.strip_prefix('|') {
            matches_filter(pattern, &value)
        } else {
            matches_filter(&format!("*{filter}"), &value)
        }
    }
}

// Linear space wildcard matching with the most recent '*' as a retry point.
fn matches_filter(pattern: &str, value: &str) -> bool {
    let (pattern, anchored) = pattern
        .strip_suffix('|')
        .map_or((pattern, false), |p| (p, true));
    let (p, v) = (pattern.as_bytes(), value.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut star = None;
    loop {
        if i == p.len() && (!anchored || j == v.len()) {
            return true;
        }
        if p.get(i) == Some(&b'*') {
            i += 1;
            star = Some((i, j));
            continue;
        }
        if p.get(i) == Some(&b'^')
            && v.get(j)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && !b"_.%-".contains(b))
        {
            i += 1;
            j = (j + 1).min(v.len());
            continue;
        }
        if j < v.len() && p.get(i) == Some(&v[j]) && p[i] != b'^' {
            i += 1;
            j += 1;
            continue;
        }
        if let Some((start, offset)) = star {
            if offset == v.len() {
                return false;
            }
            i = start;
            j = offset + 1;
            star = Some((i, j));
        } else {
            return false;
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Policy(
    Vec<Source>,
    Vec<std::sync::Weak<super::Broker>>,
    u64,
    Option<Arc<super::runtime::proxy::Profile>>,
    Option<Arc<DocumentResources>>,
);
struct DocumentResources {
    archive: Option<super::archive::Archive>,
    address: wurl::Url,
    owners: Vec<std::sync::Weak<super::Broker>>,
}

// Bind access to the committed document, never to a page-controlled <base> or a later navigation.
pub(crate) fn bind_document(
    extensions: &[super::Extension],
    address: &str,
) -> Option<super::archive::Archive> {
    let Ok(address) = wurl::Url::parse(address) else {
        return None;
    };
    if extensions.is_empty() || !matches!(address.scheme(), "http" | "https") {
        return None;
    }
    let archive = extensions
        .iter()
        .any(|ext| {
            ext.broker.has("pageCapture")
                || ext.broker.has("debugger")
                || ext.broker.tools_page().is_some()
        })
        .then(super::archive::Archive::default);
    CURRENT.with_borrow_mut(|policy| {
        policy.4 = Some(Arc::new(DocumentResources {
            archive: archive.clone(),
            address,
            owners: extensions
                .iter()
                .map(|e| Arc::downgrade(&e.broker))
                .collect(),
        }))
    });
    archive
}
#[derive(Clone)]
struct Source {
    rules: Arc<[Rule]>,
    changes: Shared,
    broker: std::sync::Weak<super::Broker>,
    requires_host: bool,
}
impl Source {
    fn record(&self, rule: &Rule, tab: u64, url: &wurl::Url, kind: &str, method: &str) {
        if let Some(broker) = self.broker.upgrade() {
            broker.record_rule(rule, tab, url, kind, method);
        }
    }
    fn initiator(&self, tab: u64, kind: &str) -> Option<String> {
        if kind == "main_frame" {
            return None;
        }
        self.broker.upgrade()?.initiator_host(tab)
    }
    fn permitted(&self, url: &wurl::Url) -> bool {
        self.broker.upgrade().is_some_and(|b| b.permits(url))
    }
}
thread_local! {static CURRENT:RefCell<Policy>=RefCell::default();}
pub(crate) struct Guard(Policy);
impl Drop for Guard {
    fn drop(&mut self) {
        CURRENT.set(std::mem::take(&mut self.0));
    }
}
#[cfg(test)]
pub(crate) fn enter(extensions: &[super::Extension]) -> Guard {
    enter_tab(extensions, 0)
}
pub(crate) fn enter_tab(extensions: &[super::Extension], tab: u64) -> Guard {
    Guard(
        CURRENT.replace(Policy(
            extensions
                .iter()
                .filter(|e| e.broker.has_network_rules())
                .map(|e| Source {
                    rules: e.network.clone(),
                    changes: e.broker.changes.clone(),
                    broker: Arc::downgrade(&e.broker),
                    requires_host: !e.broker.has("declarativeNetRequest"),
                })
                .collect(),
            extensions
                .iter()
                .filter(|e| {
                    e.broker.has("privacy")
                        || e.broker.has("webRequest")
                        || e.broker.has("debugger")
                        || e.broker.tools_page().is_some()
                })
                .map(|e| Arc::downgrade(&e.broker))
                .collect(),
            tab,
            extensions
                .iter()
                .find(|e| e.broker.has("proxy"))
                .map(|e| e.broker.proxy.clone()),
            None,
        )),
    )
}
pub(crate) fn current() -> Policy {
    CURRENT.with_borrow(Clone::clone)
}
pub(crate) struct Observation<'a> {
    policy: &'a Policy,
    started: std::time::Instant,
    url: wurl::Url,
    details: Value,
    complete: bool,
    received: Arc<AtomicBool>,
}
fn visible_headers(headers: &[(String, String)]) -> Value {
    let mut budget = 8192usize;
    Value::Array(
        headers
            .iter()
            .filter_map(|(name, value)| {
                if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "authorization"
                        | "proxy-authorization"
                        | "proxy-authenticate"
                        | "set-cookie"
                        | "set-cookie2"
                        | "cookie"
                        | "cookie2"
                ) {
                    return None;
                }
                budget = budget.checked_sub(name.len() + value.len() + 16)?;
                Some(json!({"name":name,"value":value}))
            })
            .collect(),
    )
}
impl Observation<'_> {
    pub fn sending(
        &mut self,
        url: &str,
        headers: &mut Vec<(String, String)>,
    ) -> Result<(), String> {
        if self.details["url"] != url {
            return Ok(());
        }
        self.policy
            .header_event(&self.url, &mut self.details, headers, false)?;
        self.emit("onSendHeaders");
        Ok(())
    }
    pub fn response(mut self, status: u16, url: &str, headers: &[(String, String)], body: &[u8]) {
        if self.details["url"] == url {
            self.details["responseHeaders"] = visible_headers(headers);
            self.details["_size"] = json!(body.len());
            if body.len() <= 256 * 1024
                && self
                    .policy
                    .1
                    .iter()
                    .filter_map(std::sync::Weak::upgrade)
                    .any(|b| b.tools_page().is_some() || b.has("debugger"))
            {
                use base64::{engine::general_purpose::STANDARD, Engine as _};
                self.details["_body"] = json!(STANDARD.encode(body));
            }
        }
        self.finish(status);
    }
    fn emit(&self, event: &str) -> bool {
        let mut cancelled = false;
        for broker in self.policy.1.iter().filter_map(std::sync::Weak::upgrade) {
            cancelled |= broker.observe(&self.url, &self.details, event);
        }
        cancelled
    }
    pub fn finish(mut self, status: u16) {
        self.complete = true;
        self.details["statusCode"] = json!(status);
        if !self.received.load(Ordering::Relaxed) {
            self.emit("onHeadersReceived");
        }
        self.emit("onResponseStarted");
        self.details["_elapsed"] = json!(self.started.elapsed().as_secs_f64() * 1000.);
        self.emit("onCompleted");
    }
}
impl Drop for Observation<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.details["error"] = json!("net::ERR_FAILED");
            self.emit("onErrorOccurred");
        }
    }
}
impl Policy {
    fn header_event(
        &self,
        url: &wurl::Url,
        details: &mut Value,
        headers: &mut Vec<(String, String)>,
        response: bool,
    ) -> Result<(), String> {
        let (event, field) = if response {
            ("onHeadersReceived", "responseHeaders")
        } else {
            ("onBeforeSendHeaders", "requestHeaders")
        };
        details[field] = visible_headers(headers);
        for broker in self.1.iter().filter_map(std::sync::Weak::upgrade) {
            let decision = broker.request_decision(url, details, event);
            if decision["cancel"] == true {
                return Err("Blocked by extension".into());
            }
            let Some(items) = decision[field].as_array().filter(|v| v.len() <= 256) else {
                continue;
            };
            // Apply only the editable fields visible to the listener. In particular,
            // replacing the visible list must never erase cookies or credentials.
            let names = if response {
                &[
                    "content-language",
                    "cache-control",
                    "expires",
                    "last-modified",
                ]
            } else {
                &["accept", "accept-language", "cache-control", "pragma"]
            };
            for &name in names {
                let matches = |item: &Value| {
                    item["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                };
                let mut values = items.iter().filter(|item| matches(item));
                let edit = if let Some(entry) = values.next() {
                    let Some(value) = entry["value"].as_str() else {
                        continue;
                    };
                    if values.next().is_some() {
                        continue;
                    }
                    Header {
                        header: name.into(),
                        operation: "set".into(),
                        value: Some(value.into()),
                    }
                } else if details[field]
                    .as_array()
                    .is_some_and(|v| v.iter().any(matches))
                {
                    Header {
                        header: name.into(),
                        operation: "remove".into(),
                        value: None,
                    }
                } else {
                    continue;
                };
                if edit.validate(response).is_ok() {
                    edit.apply(headers)
                }
            }
            details[field] = visible_headers(headers);
        }
        Ok(())
    }
    pub(crate) fn send<T>(
        &self,
        url: &str,
        kind: &str,
        method: &str,
        watch: Option<&Observation<'_>>,
        request: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let mut selected = self
            .3
            .as_ref()
            .map(|p| p.owned_route(url))
            .transpose()?
            .flatten();
        if let Some((owner, route)) = &mut selected {
            // Only the controller may answer challenges for its own proxy.
            let controller = self
                .1
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .find(|b| b.package.id == *owner && b.has("webRequest"));
            let target = wurl::Url::parse(url)
                .ok()
                .filter(|t| t.username().is_empty() && t.password().is_empty());
            if let (Some(broker), Some(target)) = (controller, target) {
                let details = json!({
                    "method":method, "type":kind, "url":target.href(), "tabId":self.2,
                    "frameId":0, "parentFrameId":-1, "statusCode":407,
                    "requestId":watch.map(|w|w.details["requestId"].clone()).unwrap_or_else(||json!(super::runtime::next_id().to_string())), "isProxy":true, "scheme":"basic"
                });
                route.on_auth(move |host, port, realm| {
                    let mut event = details.clone();
                    event["challenger"] = json!({"host":host,"port":port});
                    event["realm"] = json!(realm);
                    let reply = broker.request_decision(&target, &event, "onAuthRequired");
                    let creds = &reply["authCredentials"];
                    Some((
                        creds["username"].as_str()?.to_owned(),
                        creds["password"].as_str()?.to_owned(),
                    ))
                });
            }
        }
        let route = selected.map(|(_, route)| route);
        let observed = watch
            .filter(|_| {
                self.1
                    .iter()
                    .filter_map(std::sync::Weak::upgrade)
                    .any(|b| b.has("webRequest"))
            })
            .map(|w| (w.details.clone(), w.received.clone()));
        let filter = if self.0.is_empty() && observed.is_none() {
            None
        } else {
            let policy = self.clone();
            let kind = kind.to_string();
            let method = method.to_string();
            let filter: net::ResponseFilter = Box::new(move |url, status, headers| {
                if policy.headers(url, &kind, &method, true, headers) {
                    return Err("Response blocked by extension".into());
                }
                if let Some((details, received)) = &observed {
                    if details["url"] == url {
                        let mut details = details.clone();
                        details["statusCode"] = json!(status);
                        let target = wurl::Url::parse(url).map_err(|_| "Invalid response URL")?;
                        received.store(true, Ordering::Relaxed);
                        policy.header_event(&target, &mut details, headers, true)?;
                    }
                }
                Ok(())
            });
            Some(filter)
        };
        net::ProxyRoute::run(route, filter, request)
    }
    pub(crate) fn watch(
        &self,
        url: &str,
        kind: &str,
        method: &str,
    ) -> Result<Option<Observation<'_>>, String> {
        self.watch_body(url, kind, method, None)
    }
    pub(crate) fn watch_body(
        &self,
        url: &str,
        kind: &str,
        method: &str,
        body: Option<&str>,
    ) -> Result<Option<Observation<'_>>, String> {
        if self.1.is_empty() {
            return Ok(None);
        }
        let Ok(url) = wurl::Url::parse(url) else {
            return Ok(None);
        };
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || !url.password().is_empty()
        {
            return Ok(None);
        }
        let details = json!({"method":method,"type":kind,"url":url.href(),"tabId":self.2,"frameId":0,"parentFrameId":-1,"requestId":super::runtime::next_id().to_string()});
        let mut obs = Observation {
            policy: self,
            started: std::time::Instant::now(),
            url,
            details,
            complete: false,
            received: Arc::default(),
        };
        if let Some(body) = body.filter(|s| !s.is_empty() && s.len() <= 262144) {
            obs.details["_requestBody"] = json!(body);
        }
        if obs.emit("onBeforeRequest") {
            return Err("Blocked by extension".into());
        }
        obs.details.as_object_mut().unwrap().remove("_requestBody");
        Ok(Some(obs))
    }

    #[cfg(test)]
    pub(crate) fn check(&self, url: &str, kind: &str) -> Result<(), String> {
        self.check_method(url, kind, "GET")
    }
    pub(crate) fn check_method(&self, url: &str, kind: &str, method: &str) -> Result<(), String> {
        self.resolve(url, kind, method, false).map(|_| ())
    }

    pub(crate) fn blocked(&self, kind: &str, secondary: Option<&str>) -> bool {
        let Some(doc) = &self.4 else {
            return false;
        };
        let target = secondary.and_then(|url| wurl::Url::parse(url).ok());
        doc.owners
            .iter()
            .rev()
            .filter_map(std::sync::Weak::upgrade)
            .find_map(|broker| {
                broker.content_blocked(kind, &doc.address, target.as_ref().unwrap_or(&doc.address))
            })
            .unwrap_or(false)
    }
    pub(crate) fn route(&self, url: &str, kind: &str) -> Result<String, String> {
        self.resolve(url, kind, "GET", true)
    }

    fn resolve(
        &self,
        url: &str,
        kind: &str,
        method: &str,
        rewrite: bool,
    ) -> Result<String, String> {
        if kind == "image" && self.blocked("images", Some(url)) {
            return Err("Image blocked by content settings".into());
        }
        let mut target = url.to_owned();
        if self.0.is_empty() {
            return Ok(target);
        }
        for _ in 0..10 {
            let Ok(parsed) = wurl::Url::parse(&target) else {
                return Ok(target);
            };
            if !(matches!(parsed.scheme(), "http" | "https")
                || kind == "websocket" && matches!(parsed.scheme(), "ws" | "wss"))
            {
                return Ok(target);
            }
            let mut next = None;
            for source in &self.0 {
                if source.requires_host && !source.permitted(&parsed) {
                    continue;
                }
                let initiator = source.initiator(self.2, kind);
                let changes = source.changes.read().unwrap();
                let matches = |rule: &&Rule| match rule.action.kind {
                    _ if rule.condition.response_only() => false,
                    Kind::ModifyHeaders => false,
                    Kind::UpgradeScheme if !rewrite || parsed.scheme() != "http" => false,
                    Kind::Redirect if !rewrite || !source.permitted(&parsed) => false,
                    _ => {
                        rule.condition
                            .matches(&parsed, kind, method, self.2, initiator.as_deref())
                    }
                };
                let best = changes
                    .packaged
                    .as_ref()
                    .unwrap_or(&source.rules)
                    .iter()
                    .find(matches)
                    .into_iter()
                    .chain(
                        changes
                            .dynamic
                            .iter()
                            .chain(&changes.session)
                            .filter(matches),
                    )
                    .max_by_key(|r| (r.priority.unwrap_or(1), r.action.kind));
                if let Some(rule) = best {
                    source.record(rule, self.2, &parsed, kind, method);
                    match rule.action.kind {
                        Kind::Block => return Err("Blocked by extension".into()),
                        Kind::Redirect => {
                            let redirect = rule.action.redirect.as_ref().unwrap();
                            let dest = if let Some(path) = &redirect.extension_path {
                                if kind == "main_frame" {
                                    return Err("Extension redirects require a subresource".into());
                                }
                                let broker = source.broker.upgrade().ok_or("Extension closed")?;
                                format!("chrome-extension://{}{path}", broker.package.id)
                            } else {
                                redirect.apply(&parsed, &rule.condition)?
                            };
                            if dest != parsed.href() {
                                next = Some(dest);
                            }
                        }
                        Kind::UpgradeScheme => {
                            next = Some(parsed.href().replacen("http:", "https:", 1))
                        }
                        _ => {}
                    }
                }
            }
            let Some(dest) = next else { return Ok(target) };
            target = dest;
        }
        Err("Extension redirect loop".into())
    }

    fn privacy(&self) -> Option<Arc<super::runtime::privacy::Profile>> {
        self.1
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .find(|b| b.has("privacy"))
            .map(|b| b.privacy.clone())
    }
    pub(crate) fn do_not_track(&self) -> bool {
        self.privacy().is_some_and(|p| p.dnt())
    }
    pub(crate) fn headers(
        &self,
        url: &str,
        kind: &str,
        method: &str,
        response: bool,
        headers: &mut Vec<(String, String)>,
    ) -> bool {
        if !response {
            if let Some(profile) = self.privacy() {
                profile.filter(headers);
            }
        }
        if self.0.is_empty() {
            return false;
        }
        let Ok(parsed) = wurl::Url::parse(url) else {
            return false;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return false;
        }
        for source in &self.0 {
            if !source.permitted(&parsed) {
                continue;
            }
            let initiator = source.initiator(self.2, kind);
            let changes = source.changes.read().unwrap();
            let mut edits = vec![];
            let mut allow = 0;
            let mut block: Option<&Rule> = None;
            for rule in changes
                .packaged
                .as_ref()
                .unwrap_or(&source.rules)
                .iter()
                .chain(&changes.dynamic)
                .chain(&changes.session)
            {
                let priority = rule.priority.unwrap_or(1);
                if (matches!(rule.action.kind, Kind::Allow | Kind::ModifyHeaders)
                    || response
                        && rule.action.kind == Kind::Block
                        && rule.condition.response_only())
                    && (!rule.condition.response_only()
                        || response && rule.condition.response_matches(headers))
                    && rule
                        .condition
                        .matches(&parsed, kind, method, self.2, initiator.as_deref())
                {
                    if rule.action.kind == Kind::Allow {
                        allow = allow.max(priority)
                    } else if rule.action.kind == Kind::Block {
                        if block.is_none_or(|r| priority > r.priority.unwrap_or(1)) {
                            block = Some(rule)
                        }
                    } else {
                        edits.push((priority, rule))
                    }
                }
            }
            if let Some(rule) = block.filter(|r| r.priority.unwrap_or(1) > allow) {
                source.record(rule, self.2, &parsed, kind, method);
                return true;
            }
            edits.sort_by_key(|(p, _)| *p);
            for (_, rule) in edits.into_iter().filter(|(p, _)| *p > allow) {
                let action = &rule.action;
                if if response {
                    !action.response.is_empty()
                } else {
                    !action.request.is_empty()
                } {
                    source.record(rule, self.2, &parsed, kind, method);
                }
                for h in if response {
                    &action.response
                } else {
                    &action.request
                } {
                    h.apply(headers)
                }
            }
        }
        false
    }
    pub(crate) fn document_fetch(&self, url: &str, kind: &str) -> Result<net::Response, String> {
        let Some(path) = url.strip_prefix("chrome-extension://") else {
            let response = self.fetch(url, kind)?;
            if let Some(doc) = &self.4 {
                if let Some(parts) = &doc.archive {
                    let same = |input: &str| {
                        wurl::Url::parse(input).is_ok_and(|u| {
                            u.origin() == doc.address.origin()
                                && u.username().is_empty()
                                && u.password().is_empty()
                        })
                    };
                    if same(url) && same(&response.final_url) {
                        parts.lock().unwrap().remember(url, &response)
                    }
                }
            }
            return Ok(response);
        };
        let resources = self.4.as_ref().ok_or("No web document")?;
        let (id, path) = path.split_once('/').ok_or("Missing resource path")?;
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let owner = resources
            .owners
            .iter()
            .filter_map(|owner| owner.upgrade())
            .find(|owner| owner.package.id == id)
            .ok_or("Unknown extension")?;
        if !owner.web_accessible_at(path, &resources.address) {
            return Err("Resource is not web accessible".into());
        }
        owner.packaged_response(path)
    }

    pub(crate) fn fetch(&self, url: &str, kind: &str) -> Result<net::Response, String> {
        let mut watch = self.watch(url, kind, "GET")?;
        let dest = self.route(url, kind)?;
        let mut headers = vec![];
        self.headers(&dest, kind, "GET", false, &mut headers);
        if let Some(w) = &mut watch {
            w.sending(&dest, &mut headers)?
        }
        if dest != url && dest.starts_with("chrome-extension://") {
            for source in &self.0 {
                if let Some(broker) = source.broker.upgrade() {
                    if let Some(path) =
                        dest.strip_prefix(&format!("chrome-extension://{}/", broker.package.id))
                    {
                        let response = broker.redirect_resource(self.2, path)?;
                        if let Some(w) = watch {
                            w.finish(200)
                        }
                        return Ok(response);
                    }
                }
            }
            return Err("Missing redirect resource".into());
        }
        let resp = self.send(&dest, kind, "GET", watch.as_ref(), || {
            net::request("GET", &dest, None, &headers)
        })?;

        if let Some(w) = watch {
            w.response(resp.status, &resp.final_url, &resp.headers, &resp.body)
        }
        Ok(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn websocket_filter_checks_scheme_before_connecting() {
        let rules=Changes::parse(&json!([{"id":1,"action":{"type":"block"},"condition":{"urlFilter":"||ads.test^","resourceTypes":["websocket"]}}])).unwrap();
        let policy = Policy(
            vec![Source {
                rules: rules.into(),
                changes: Shared::default(),
                broker: Default::default(),
                requires_host: false,
            }],
            vec![],
            0,
            None,
            None,
        );
        assert!(policy.check("wss://ads.test/socket", "websocket").is_err());
        assert!(policy.check("ws://ads.test/socket", "websocket").is_err());
        assert!(policy.check("wss://news.test/socket", "websocket").is_ok());
        assert!(policy.check("https://ads.test/socket", "script").is_ok());
    }
    #[test]
    fn regex_and_method_constraints() {
        let rules=Changes::parse(&json!([{"id":1,"action":{"type":"block"},"condition":{"regexFilter":"^https://ads[0-9]+[.]test/","requestMethods":["post"]}}])).unwrap();
        let policy = Policy(
            vec![Source {
                rules: rules.into(),
                changes: Shared::default(),
                broker: Default::default(),
                requires_host: false,
            }],
            vec![],
            0,
            None,
            None,
        );
        assert!(policy
            .check_method("https://ads12.test/x", "xmlhttprequest", "POST")
            .is_err());
        assert!(policy
            .check_method("https://ads12.test/x", "xmlhttprequest", "GET")
            .is_ok());
        assert!(policy
            .check_method("https://ads.test/x", "xmlhttprequest", "POST")
            .is_ok());
        assert!(Changes::parse(
            &json!([{"id":1,"action":{"type":"allow"},"condition":{"regexFilter":"("}}])
        )
        .is_err());
    }
    #[test]
    fn network_filter_respects_boundaries_priority_and_type() {
        let rules=serde_json::from_str::<Vec<Rule>>(r#"[
          {"id":1,"priority":2,"action":{"type":"allow"},"condition":{"urlFilter":"||ads.test/ok*"}},
          {"id":2,"action":{"type":"block"},"condition":{"urlFilter":"||ads.test^","resourceTypes":["script"]}}
        ]"#).unwrap();
        let policy = Policy(
            vec![Source {
                rules: rules.into(),
                changes: Shared::default(),
                broker: Default::default(),
                requires_host: false,
            }],
            vec![],
            0,
            None,
            None,
        );
        assert!(policy
            .check("https://sub.ads.test:8080/a", "script")
            .is_err());
        for url in [
            "https://ads.test/ok.js",
            "https://badads.test",
            "https://ads.test.evil/",
            "https://good.test/?ads.test",
        ] {
            assert!(policy.check(url, "script").is_ok(), "{url}");
        }
        assert!(policy.check("https://ads.test/", "image").is_ok());
    }
}
