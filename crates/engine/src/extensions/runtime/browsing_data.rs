//! Validate the complete deletion scope before touching any store.
use super::*;

impl Broker {
    pub(super) fn clear_data(&self, args: &Value) -> Result<Value, String> {
        let options = args["options"]
            .as_object()
            .ok_or("Expected removal options")?;
        let types = args["data"].as_object().ok_or("Expected data types")?;
        if options.keys().any(|k| {
            !matches!(
                k.as_str(),
                "since" | "origins" | "excludeOrigins" | "originTypes"
            )
        }) || types.iter().any(|(k, v)| {
            !v.is_boolean() || v == true && !matches!(k.as_str(), "cache" | "cookies" | "history")
        }) {
            return Err("Unsupported removal options or data types".into());
        }
        if let Some(origins) = options.get("originTypes") {
            if origins["unprotectedWeb"] != true
                || origins["extension"] == true
                || origins["protectedWeb"] == true
            {
                return Err("Only ordinary web data is supported".into());
            }
        }
        let since = options
            .get("since")
            .map_or(Some(0.), Value::as_f64)
            .filter(|n| *n >= 0.)
            .ok_or("Invalid time")?;
        let exclude = options.contains_key("excludeOrigins");
        if exclude && options.contains_key("origins") {
            return Err("Conflicting origin filters".into());
        }
        let mut origins = BTreeSet::new();
        let mut hosts = BTreeSet::new();
        let filter = options.get(if exclude { "excludeOrigins" } else { "origins" });
        if let Some(values) = filter {
            if args["data"]["history"] == true {
                return Err("History removal accepts only a time range".into());
            }
            for value in values.as_array().ok_or("Expected origins")? {
                let url = wurl::Url::parse(&tab_url(value)?).map_err(|_| "Invalid origin")?;
                if url.href() != format!("{}/", url.origin()) {
                    return Err("Expected an origin without a path".into());
                }
                hosts.insert(url.hostname());
                origins.insert(url.origin());
            }
        }
        let data = &args["data"];
        if data["cache"] == true {
            net::clear_matching_cache(since.ceil() as u128, |url| {
                filter.is_none()
                    || wurl::Url::parse(url)
                        .is_ok_and(|url| origins.contains(&url.origin()) != exclude)
            })?;
        }
        if data["history"] == true {
            let history = history::History::open(self.storage.as_deref().and_then(Path::parent))?;
            let mut history = history.lock().unwrap();
            if since == 0. {
                history.call("deleteAll", &json!({}))?;
            } else if since <= now_ms() {
                history.call(
                    "deleteRange",
                    &json!({"startTime":since,"endTime":now_ms()+1.}),
                )?;
            }
        }
        if data["cookies"] == true {
            net::clear_matching_cookies(since.ceil() as u128, |domain| {
                filter.is_none() || hosts.contains(domain) != exclude
            })?;
        }
        Ok(Value::Null)
    }
}
