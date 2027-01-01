//! Desktop authenticators. No platform APIs are linked by headless clients.
use engine::passkeys::{self, Outcome, Request, Response, DENIED};
#[cfg(windows)]
#[path = "passkeys/windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "passkeys/macos.rs"]
mod platform;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "passkeys/usb.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "passkeys/usb.rs"]
mod usb;

pub fn install() {
    passkeys::install(passkeys::Provider {
        perform: |req, cancelled| {
            static PICKER: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = PICKER.try_lock().map_err(|_| DENIED)?;
            platform::perform(req, cancelled)
        },
        platform_available: platform::available,
    });
}
