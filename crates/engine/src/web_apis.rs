//! Optional host services for top-level pages. Configure services before navigation.
use crate::{Engine, LoadState};
pub use js::{
    ClipboardBridge, DialogAnswer, DialogHandler, DialogKind, FullscreenHandler, GeolocationFix,
    PermissionHandler, PermissionKind, PermissionStatus, PrintHandler,
};
pub use js::{MediaDeviceBridge, MediaStreamGrant, PageBridgeHandler, PageEvent};
use std::sync::Arc;
impl Engine {
    pub fn set_page_bridge_handler(&self, handler: Option<js::PageBridgeHandler>) {
        self.js_context.set_page_bridge_handler(handler);
    }

    pub fn set_media_device_bridge(&self, bridge: Option<Arc<dyn js::MediaDeviceBridge>>) {
        self.js_context.set_media_device_bridge(bridge);
    }

    /// Set the authenticator for this engine before opening a secure page.
    pub fn set_passkey_provider(&self, provider: Option<Arc<dyn js::passkeys::SessionProvider>>) {
        self.js_context.set_passkey_provider(provider);
    }
    /// Dispatches a Web Notification event (`"click"`, `"close"`, `"show"`) to the page.
    pub fn dispatch_notification_event(&mut self, id: u64, kind: &str) -> bool {
        let _host = self.js_context.enter();
        let Some(session) = &self.session else {
            return false;
        };
        let (mut snapshot, console) = session.dispatch_notification_event(id, kind);
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
            return true;
        }
        false
    }

    /// Dispatches a Media Session action (`"play"`, `"pause"`, `"seekbackward"`, `"seekforward"`,
    /// `"previoustrack"`, `"nexttrack"`, `"stop"`) to the page.
    pub fn dispatch_media_action(&mut self, action: &str) -> bool {
        let _host = self.js_context.enter();
        let Some(session) = &self.session else {
            return false;
        };
        let (mut snapshot, console) = session.dispatch_media_action(action);
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
            return true;
        }
        false
    }

    pub fn set_dialog_handler(&self, handler: Option<js::DialogHandler>) {
        self.js_context.set_dialog_handler(handler);
    }

    pub fn set_permission_handler(&self, handler: Option<js::PermissionHandler>) {
        self.js_context.set_permission_handler(handler);
    }

    pub fn set_geolocation(&self, fix: Option<js::GeolocationFix>) {
        self.js_context.set_geolocation(fix);
    }

    pub fn set_clipboard_bridge(&self, bridge: Option<Arc<dyn js::ClipboardBridge>>) {
        self.js_context.set_clipboard_bridge(bridge);
    }

    pub fn set_fullscreen_handler(&self, handler: Option<js::FullscreenHandler>) {
        self.js_context.set_fullscreen_handler(handler);
    }

    pub fn set_print_handler(&self, handler: Option<js::PrintHandler>) {
        self.js_context.set_print_handler(handler);
    }

    pub fn set_languages(&self, languages: Vec<String>) {
        self.js_context.set_languages(languages);
    }

    pub fn set_timezone(&self, timezone: Option<String>) {
        self.js_context.set_timezone(timezone);
    }

    pub fn set_idle_state(&self, user_active: bool, screen_unlocked: bool) {
        self.js_context.set_idle_state(user_active, screen_unlocked);
    }

    /// Fires `beforeunload` on the current page. Returns `true` when navigation may proceed.
    pub fn fire_beforeunload(&self, is_reload: bool) -> bool {
        let _host = self.js_context.enter();
        match &self.session {
            Some(session) => session.fire_beforeunload(is_reload),
            None => true,
        }
    }

    /// Exits document fullscreen if active.
    pub fn exit_fullscreen(&mut self) -> bool {
        let _host = self.js_context.enter();
        let Some(session) = &self.session else {
            return false;
        };
        let (mut snapshot, console) = session.exit_fullscreen();
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
            return true;
        }
        false
    }
}
