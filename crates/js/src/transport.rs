/// The engine moves HTTP bodies across the request channel. Embedders may
/// also supply an already serialized response (e.g. synthetic resources).
pub enum FetchResponse {
    Json(String),
    Http {
        status: u16,
        status_text: String,
        url: String,
        content_type: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
}
impl From<String> for FetchResponse {
    fn from(s: String) -> Self {
        Self::Json(s)
    }
}
impl From<&str> for FetchResponse {
    fn from(s: &str) -> Self {
        Self::Json(s.into())
    }
}
impl FetchResponse {
    // Synchronous script, document and XHR consumers use the legacy envelope.
    pub(crate) fn into_json(self) -> String {
        match self {
            Self::Json(s) => s,
            Self::Http {
                status,
                status_text,
                url,
                content_type,
                headers,
                body,
            } => {
                let text = String::from_utf8_lossy(&body);
                let mut obj = serde_json::json!({
                    "ok": (200..300).contains(&status), "status": status,
                    "statusText": status_text, "url": url, "contentType": content_type,
                    "headers": headers, "body": text
                });
                if matches!(text, std::borrow::Cow::Owned(_)) {
                    obj["bodyBase64"] = crate::primitives::base64_encode(&body).into();
                }
                obj.to_string()
            }
        }
    }
}
