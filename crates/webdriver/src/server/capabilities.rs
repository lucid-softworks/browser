//! Match the client's alternatives against this server before allocating a window.
use super::{obj, Json, Timeouts, WdError};

pub(super) struct Capabilities {
    pub window: (u32, u32),
    pub timeouts: Timeouts,
    pub bidi: bool,
    pub insecure: bool,
    pub strategy: &'static str,
    pub strict_files: bool,
    pub prompts: Json,
}

fn valid_handler(value: &Json) -> bool {
    matches!(
        value.as_str(),
        Some("accept" | "accept and notify" | "dismiss" | "dismiss and notify" | "ignore")
    )
}

fn valid_prompts(value: &Json) -> bool {
    valid_handler(value)
        || value.as_object().is_some_and(|handlers| {
            handlers.iter().all(|(key, value)| {
                matches!(
                    key.as_str(),
                    "alert" | "beforeUnload" | "confirm" | "default" | "prompt"
                ) && valid_handler(value)
            })
        })
}

pub(super) fn negotiate(request: &Json) -> Result<Capabilities, WdError> {
    let empty = obj(vec![]);
    let caps = request
        .get("capabilities")
        .ok_or_else(|| WdError::invalid_argument("missing capabilities"))?;
    if caps.as_object().is_none() {
        return Err(WdError::invalid_argument("expected capabilities object"));
    }
    let always = caps
        .get("alwaysMatch")
        .unwrap_or(&empty)
        .as_object()
        .ok_or_else(|| WdError::invalid_argument("expected alwaysMatch object"))?;
    let alternatives = match caps.get("firstMatch") {
        None => std::slice::from_ref(&empty),
        Some(Json::Arr(values)) if !values.is_empty() => values.as_slice(),
        _ => {
            return Err(WdError::invalid_argument(
                "expected nonempty firstMatch array",
            ))
        }
    };
    // TLS verification is fixed by the shared transport. Never change it for another session.
    let insecure = std::env::var("WPT_INSECURE_TLS")
        .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    let mut selected = None;
    for alternative in alternatives {
        let first = alternative
            .as_object()
            .ok_or_else(|| WdError::invalid_argument("expected firstMatch object"))?;
        if first.keys().any(|key| always.contains_key(key)) {
            return Err(WdError::invalid_argument("duplicate capability"));
        }
        let mut settings = Capabilities {
            window: super::window_size_from_caps(alternative)
                .or_else(|| {
                    caps.get("alwaysMatch")
                        .and_then(super::window_size_from_caps)
                })
                .unwrap_or((800, 600)),
            timeouts: Timeouts::default(),
            bidi: false,
            insecure,
            strategy: "normal",
            strict_files: false,
            prompts: Json::Str("dismiss and notify".into()),
        };
        let mut compatible = true;
        for (key, value) in always.iter().chain(first) {
            if value == &Json::Null {
                continue;
            }
            match (key.as_str(), value) {
                ("browserName", Json::Str(name)) => compatible &= name == browser_identity::NAME,
                ("browserVersion", Json::Str(version)) => {
                    compatible &= version == browser_identity::VERSION
                }
                ("platformName", Json::Str(platform)) => {
                    compatible &= platform == std::env::consts::OS
                }
                ("acceptInsecureCerts", Json::Bool(flag)) => compatible &= *flag == insecure,
                ("strictFileInteractability", Json::Bool(flag)) => settings.strict_files = *flag,
                ("webSocketUrl", Json::Bool(flag)) => settings.bidi = *flag,
                ("pageLoadStrategy", Json::Str(strategy)) => {
                    settings.strategy = match strategy.as_str() {
                        "normal" => "normal",
                        "eager" => "eager",
                        "none" => "none",
                        _ => return Err(WdError::invalid_argument("invalid pageLoadStrategy")),
                    };
                }
                ("unhandledPromptBehavior", value) if valid_prompts(value) => {
                    settings.prompts = value.clone()
                }
                ("timeouts", Json::Obj(fields))
                    if fields
                        .keys()
                        .all(|k| matches!(k.as_str(), "script" | "pageLoad" | "implicit")) =>
                {
                    settings.timeouts = settings.timeouts.updated(value)?
                }
                ("proxy", Json::Obj(proxy)) if proxy.is_empty() => {}
                ("window" | "windowRect", _) => {}
                (key, _) if key.contains(':') => {}
                _ => {
                    return Err(WdError::invalid_argument(format!(
                        "invalid capability {key}"
                    )))
                }
            }
        }
        // Validate all alternatives, even after a match, before creating a session.
        if compatible && selected.is_none() {
            selected = Some(settings);
        }
    }
    selected.ok_or_else(|| WdError::new(500, "session not created", "No matching capabilities"))
}

#[cfg(test)]
mod tests {
    use super::super::{dispatch, new_session, Sessions};
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn unique_session_ids_route_to_independent_windows() {
        let sessions = Mutex::new(Sessions::default());
        let first = new_session(
            r#"{"capabilities":{
            "alwaysMatch":{"timeouts":{"implicit":73},"strictFileInteractability":true},
            "firstMatch":[
                {"browserName":"missing","pageLoadStrategy":"none"},
                {"pageLoadStrategy":"eager","unhandledPromptBehavior":"accept"}
            ]}}"#,
            &sessions,
        )
        .unwrap();
        let second = new_session(r#"{"capabilities":{}}"#, &sessions).unwrap();
        let id = |response: &Json| {
            let raw = response.get("sessionId").unwrap().as_str().unwrap();
            let uuid = uuid::Uuid::parse_str(raw).unwrap();
            assert_eq!(uuid.get_version_num(), 4);
            assert_eq!(uuid.to_string(), raw);
            format!("/session/{raw}")
        };
        let a = id(&first);
        let b = id(&second);
        assert_ne!(a, b);
        let caps = first.get("capabilities").unwrap();
        assert_eq!(
            caps.get("pageLoadStrategy").unwrap().as_str(),
            Some("eager")
        );
        assert_eq!(
            caps.get("unhandledPromptBehavior").unwrap().as_str(),
            Some("accept")
        );
        assert_eq!(
            caps.get("strictFileInteractability"),
            Some(&Json::Bool(true))
        );
        assert_eq!(
            caps.get("userAgent").unwrap().as_str(),
            Some(browser_identity::user_agent())
        );
        let get = |session: &str| dispatch("GET", &format!("{session}/timeouts"), "", &sessions);
        assert_eq!(get(&a).unwrap().get("implicit"), Some(&Json::Num(73.)));
        assert_eq!(get(&b).unwrap(), Timeouts::default().json());
        dispatch("DELETE", &a, "", &sessions).unwrap();
        assert_eq!(get(&a).unwrap_err().code, "invalid session id");
        assert_eq!(get(&b).unwrap(), Timeouts::default().json());
    }

    #[test]
    fn invalid_or_unmatched_capabilities_leave_no_session() {
        let sessions = Mutex::new(Sessions::default());
        for missing in ["{}", r#"{"desiredCapabilities":{}}"#] {
            assert_eq!(
                new_session(missing, &sessions).unwrap_err().code,
                "invalid argument"
            );
        }
        for body in [
            r#"{"alwaysMatch":{"pageLoadStrategy":"unknown"}}"#,
            r#"{"firstMatch":[{},{"strictFileInteractability":"false"}]}"#,
            r#"{"alwaysMatch":{"unhandledPromptBehavior":{"alert":"maybe"}}}"#,
            r#"{"alwaysMatch":{"timeouts":{}},"firstMatch":[{"timeouts":{}}]}"#,
        ] {
            let error =
                new_session(&format!(r#"{{"capabilities":{body}}}"#), &sessions).unwrap_err();
            assert_eq!(error.code, "invalid argument");
        }
        let error = new_session(
            r#"{"capabilities":{"alwaysMatch":{"platformName":"unavailable"}}}"#,
            &sessions,
        )
        .unwrap_err();
        assert_eq!(error.code, "session not created");
        assert!(sessions.lock().unwrap().map.is_empty());
    }
}
