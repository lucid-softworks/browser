//! Host API for interactive WebAuthn requests. Headless embedders have no provider by default.
pub type Outcome = Result<Response, &'static str>;
pub const DENIED: &str = "NotAllowedError";
pub const UNSUPPORTED: &str = "NotSupportedError";

#[derive(Clone)]
pub struct Registration {
    pub rp_name: String,
    pub user_id: Vec<u8>,
    pub name: String,
    pub display: String,
    pub algorithms: Vec<i32>,
    pub resident: String,
    pub attachment: String,
}
#[derive(Clone)]
pub struct Request {
    pub origin: String,
    pub rp: String,
    pub challenge: Vec<u8>,
    /// Providers that serialize client data must return exactly the bytes they signed here.
    pub client: Vec<u8>,
    pub timeout: u32,
    pub verification: String,
    pub ids: Vec<Vec<u8>>,
    pub registration: Option<Registration>,
}
pub enum Response {
    Created {
        id: Vec<u8>,
        attestation: Vec<u8>,
        data: Vec<u8>,
    },
    Assertion {
        id: Vec<u8>,
        data: Vec<u8>,
        signature: Vec<u8>,
        user: Option<Vec<u8>>,
    },
}

/// Per-browser authenticator. Implementations may carry a session transport.
/// The worker disconnects the cancellation channel on abort, timeout or navigation.
pub trait SessionProvider: Send + Sync {
    fn perform(&self, request: &mut Request, cancelled: std::sync::mpsc::Receiver<()>) -> Outcome;
    fn platform_available(&self) -> bool;
}

pub struct Provider {
    /// Dropping the sender requests cancellation on abort or realm teardown.
    pub perform: fn(&mut Request, std::sync::mpsc::Receiver<()>) -> Outcome,
    pub platform_available: fn() -> bool,
}
pub(crate) static PROVIDER: std::sync::OnceLock<Provider> = std::sync::OnceLock::new();

/// Install the desktop authenticator once, before creating any page sessions.
pub fn install(provider: Provider) {
    assert!(
        PROVIDER.set(provider).is_ok(),
        "passkey provider already installed"
    );
}
