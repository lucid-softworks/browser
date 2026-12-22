//! Keep the network callback independent of the broker state lock. Rule
//! updates hold that lock when swapping compiled rules.
use super::*;

#[derive(Default)]
pub(super) struct Feedback {
    recent: VecDeque<Value>,
    listeners: HashMap<u64, Weak<Queue>>,
}

impl Broker {
    pub(in crate::extensions) fn record_rule(
        &self,
        rule: &network::Rule,
        tab: u64,
        url: &wurl::Url,
        kind: &str,
        method: &str,
    ) {
        if !self.has("declarativeNetRequestFeedback") {
            return;
        }
        let mut feedback = self.feedback.lock().unwrap();
        let identity = rule.identity();
        if feedback.recent.len() >= 1000 {
            feedback.recent.pop_front();
        }
        feedback
            .recent
            .push_back(json!({"rule":identity,"tabId":tab,"timeStamp":now_ms()}));
        if feedback.listeners.is_empty() || !self.package.unpacked() || !self.permits(url) {
            return;
        }
        let event = json!({"type":"ruleMatched","info":{"rule":identity,"request":{
            "requestId":next_id().to_string(),"tabId":tab,"type":kind,"method":method.to_ascii_uppercase(),"url":url.href()
        }}});
        feedback.listeners.retain(|_, listener| {
            let Some(queue) = listener.upgrade() else {
                return false;
            };
            let _ = queue.push(event.clone());
            true
        });
    }

    pub(super) fn rule_feedback(
        &self,
        s: &State,
        id: u64,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        if op == "testMatchOutcome" && self.package.unpacked() {
            let url = wurl::Url::parse(args["request"]["url"].as_str().ok_or("Missing URL")?)
                .map_err(|_| "Invalid URL")?;
            return self.changes.read().unwrap().test_outcome(
                args,
                !self.has("declarativeNetRequest"),
                self.permits(&url),
            );
        }
        if !self.has("declarativeNetRequestFeedback") {
            return Err("Missing declarativeNetRequestFeedback permission".into());
        }
        let mut feedback = self.feedback.lock().unwrap();
        match op {
            "watchMatchedRules" if self.package.unpacked() => {
                if args["enabled"] == true {
                    feedback.listeners.insert(id, s.clients[&id].queue.clone());
                } else {
                    feedback.listeners.remove(&id);
                }
                Ok(Value::Null)
            }
            "getMatchedRules" => {
                let tab = args
                    .get("tabId")
                    .map(|v| v.as_i64().ok_or("Invalid tab ID"))
                    .transpose()?;
                let since = args
                    .get("minTimeStamp")
                    .map(|v| v.as_f64().ok_or("Invalid timestamp"))
                    .transpose()?
                    .unwrap_or_default();
                let matched = feedback
                    .recent
                    .iter()
                    .filter(|entry| {
                        tab.is_none_or(|id| entry["tabId"] == id)
                            && entry["timeStamp"].as_f64().unwrap_or_default() >= since
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"rulesMatchedInfo":matched}))
            }
            _ => Err("Available only for unpacked extensions".into()),
        }
    }
}
