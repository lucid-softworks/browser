//! WebDriver root references are distinct from element handles.
use super::*;
use engine::{WebDriverShadow, WebDriverShadowError};

pub(super) fn resolve(s: &Session, command: WebDriverShadow) -> Result<u64, WdError> {
    if s.closed_window {
        return Err(WdError::no_such_window());
    }
    s.engine
        .webdriver_shadow(s.frames.last().copied(), command)
        .map_err(error)
}

pub(super) fn error(e: WebDriverShadowError) -> WdError {
    use WebDriverShadowError::*;
    match e {
        Script(message) => WdError::javascript_error(message),
        NoSuchWindow => WdError::no_such_window(),
        NoSuchFrame => WdError::new(404, "no such frame", "Unknown frame"),
        NoSuchElement => WdError::no_such_element(),
        StaleElement => WdError::new(404, "stale element reference", "Detached element"),
        NoSuchRoot => WdError::new(404, "no such shadow root", "Unknown shadow root"),
        DetachedRoot => WdError::new(404, "detached shadow root", "Detached shadow root"),
        InvalidSelector => WdError::new(400, "invalid selector", "Invalid selector"),
    }
}

pub(super) const SHADOW_KEY: &str = "shadow-6066-11e4-a52e-4f735466cecf";

pub(super) fn get(s: &Session, eid: &str) -> WdResult {
    // Check that the selected realm is still live before rejecting an unknown element.
    let handle = s.local_handle(eid).ok().and_then(|id| id.parse().ok());
    let token = resolve(s, WebDriverShadow::Register(handle))?;
    Ok(obj(vec![(
        SHADOW_KEY,
        Json::Str(format!("shadow-{token}")),
    )]))
}

pub(super) fn find(s: &mut Session, token: &str, body: &str) -> WdResult {
    let params = parse(body).unwrap_or(Json::Null);
    let using = params
        .get("using")
        .and_then(Json::as_str)
        .filter(|v| {
            matches!(
                *v,
                "css selector" | "xpath" | "link text" | "partial link text" | "tag name"
            )
        })
        .ok_or_else(|| WdError::invalid_argument("invalid locator strategy"))?;
    let value = params
        .get("value")
        .and_then(Json::as_str)
        .ok_or_else(|| WdError::invalid_argument("expected a string selector"))?;
    let root = token.strip_prefix("shadow-").and_then(|v| v.parse().ok());
    wait_for_elements(s, false, |s| {
        match resolve(
            s,
            WebDriverShadow::Find {
                root,
                using: using.to_owned(),
                value: value.to_owned(),
            },
        ) {
            Ok(handle) => Ok(obj(vec![(ELEMENT_KEY, Json::Str(handle.to_string()))])),
            Err(e) if e.code == "no such element" => Ok(Json::Null),
            Err(e) => Err(e),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_shadow_root_registers_only_live_hosts() {
        let sessions = Mutex::new(Sessions::default());
        let response = new_session(r#"{"capabilities":{}}"#, &sessions).unwrap();
        let id = response.get("sessionId").unwrap().as_str().unwrap();
        let host = execute_sync(id, r#"{"script":"return document.body;"}"#, &sessions).unwrap();
        let eid = host.get(ELEMENT_KEY).unwrap().as_str().unwrap();
        let path = format!("/session/{id}/element/{eid}/shadow");
        let get = || dispatch("GET", &path, "", &sessions);
        assert_eq!(get().unwrap_err().code, "no such shadow root");
        execute_sync(
            id,
            r#"{"script":"document.body.attachShadow({mode:'closed'});"}"#,
            &sessions,
        )
        .unwrap();
        let first = get().unwrap();
        assert!(first.get(SHADOW_KEY).and_then(Json::as_str).is_some());
        assert_eq!(get().unwrap(), first);
        execute_sync(id, r#"{"script":"document.body.remove();"}"#, &sessions).unwrap();
        assert_eq!(get().unwrap_err().code, "stale element reference");
    }

    #[test]
    fn shadow_search_ignores_light_dom_and_nested_roots() {
        let sessions = Mutex::new(Sessions::default());
        let response = new_session(r#"{"capabilities":{}}"#, &sessions).unwrap();
        let id = response.get("sessionId").unwrap().as_str().unwrap();
        let script = r#"
            document.body.innerHTML = '<button>outside</button><div></div>';
            const host = document.querySelector('div');
            const root = host.attachShadow({mode:'open'});
            root.innerHTML = '<span></span><button>inside</button>';
            root.querySelector('span').attachShadow({mode:'open'}).innerHTML = '<input>';
            return host;
        "#;
        let request = obj(vec![("script", Json::Str(script.into()))]);
        let host = execute_sync(id, &request.to_string(), &sessions).unwrap();
        let eid = host.get(ELEMENT_KEY).unwrap().as_str().unwrap();
        let token = with_session(id, &sessions, |s| {
            let handle = s.local_handle(eid)?.parse().unwrap();
            resolve(s, WebDriverShadow::Register(Some(handle)))
        })
        .unwrap();
        let path = format!("/session/{id}/shadow/shadow-{token}/element");
        let find = |selector| {
            dispatch(
                "POST",
                &path,
                &format!(r#"{{"using":"css selector","value":"{selector}"}}"#),
                &sessions,
            )
        };
        let found = find("button").unwrap();
        let eid = found.get(ELEMENT_KEY).unwrap().as_str().unwrap();
        assert_eq!(
            read_element(id, eid, WebDriverRead::Text, &sessions)
                .unwrap()
                .as_str(),
            Some("inside")
        );
        assert_eq!(find("button").unwrap(), found);
        assert_eq!(find("input").unwrap_err().code, "no such element");
        assert_eq!(find("[").unwrap_err().code, "invalid selector");
        execute_sync(
            id,
            r#"{"script":"document.querySelector('div').remove();"}"#,
            &sessions,
        )
        .unwrap();
        assert_eq!(find("button").unwrap_err().code, "detached shadow root");
    }
}
