//! Product identity shared by the desktop shell, network, JavaScript and WebDriver.
use std::sync::OnceLock;

pub const NAME: &str = "Untitled Browser";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// Use the conventional frozen desktop tokens, including on ARM machines.
const PLATFORM: (&str, &str) = if cfg!(target_os = "windows") {
    ("Windows NT 10.0; Win64; x64", "Win32")
} else if cfg!(target_os = "macos") {
    ("Macintosh; Intel Mac OS X 10_15_7", "MacIntel")
} else {
    ("X11; Linux x86_64", "Linux x86_64")
};
pub const NAVIGATOR_PLATFORM: &str = PLATFORM.1;

fn resolve_user_agent(value: Option<String>) -> String {
    // Accept only printable ASCII so HTTP and JavaScript see identical header values.
    if let Some(value) = value {
        let value = value.trim_matches(' ');
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
            return value.to_owned();
        }
    }
    // Some sites serve limited content unless they recognize a mainstream browser.
    format!("Mozilla/5.0 ({}) UntitledBrowser/{VERSION} AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36", PLATFORM.0)
}

/// Read the compatibility override once for the whole process, including worker threads.
pub fn user_agent() -> &'static str {
    static UA: OnceLock<String> = OnceLock::new();
    UA.get_or_init(|| resolve_user_agent(std::env::var("UNTITLED_BROWSER_USER_AGENT").ok()))
}

#[test]
fn product_and_override() {
    let default = resolve_user_agent(None);
    assert!(default.contains(&format!("UntitledBrowser/{VERSION} ")));
    assert!(default.ends_with("Chrome/159.0.0.0 Safari/537.36"));
    for invalid in [" ", "foo\r\nBar: value", "a\0b", "☃"] {
        assert_eq!(resolve_user_agent(Some(invalid.into())), default);
    }
    assert_eq!(
        resolve_user_agent(Some(" Example/1.0 ".into())),
        "Example/1.0"
    );
}
