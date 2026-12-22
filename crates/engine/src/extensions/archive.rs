//! Capture only bytes already fetched by the current document. Saving the
//! archive cannot issue another HTTP request or replay credentials.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    collections::BTreeMap,
    fmt::Write,
    sync::{Arc, Mutex},
};
const LIMIT: usize = 4 * 1024 * 1024;
#[derive(Default)]
pub(crate) struct Parts {
    pub(super) source: Option<Vec<u8>>,
    pub(super) entries: BTreeMap<String, (String, Vec<u8>)>,
    bytes: usize,
    overflow: bool,
}
pub(crate) type Archive = Arc<Mutex<Parts>>;

fn safe_location(url: &str) -> bool {
    url.len() <= 8192 && url.bytes().all(|c| c.is_ascii_graphic())
}
impl Parts {
    pub(crate) fn document(&mut self, source: &[u8]) {
        if source.len() <= LIMIT {
            self.source = Some(source.to_vec());
        }
    }
    pub(super) fn remember(&mut self, url: &str, response: &net::Response) {
        if self.entries.contains_key(url)
            || !safe_location(url)
            || !(200..300).contains(&response.status)
        {
            return;
        }
        if self.entries.len() >= 256 || self.bytes + response.body.len() > LIMIT {
            self.overflow = true;
            return;
        }
        let kind = response.content_type.split(';').next().unwrap_or("").trim();
        let kind = if kind.len() <= 128
            && kind.contains('/')
            && kind
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-./+".contains(&b))
        {
            kind
        } else {
            "application/octet-stream"
        };
        self.bytes += response.body.len();
        self.entries
            .insert(url.into(), (kind.to_owned(), response.body.clone()));
    }
}
fn part(out: &mut String, url: &str, kind: &str, data: &[u8]) {
    let _=write!(out,"--lucid-page-part\r\nContent-Location: {url}\r\nContent-Type: {kind}\r\nContent-Transfer-Encoding: base64\r\n\r\n");
    for chunk in data.chunks(57) {
        STANDARD.encode_string(chunk, out);
        out.push_str("\r\n")
    }
}
impl crate::Engine {
    pub(in crate::extensions) fn page_archive(&self) -> Result<String, String> {
        let crate::LoadState::Loaded {
            doc: Some(doc),
            url,
            ..
        } = &self.state
        else {
            return Err("No loaded document".into());
        };
        if !safe_location(url) {
            return Err("Invalid location".into());
        }
        let html = js::inspect_markup(doc, doc.root());
        let mut out=String::from("MIME-Version: 1.0\r\nContent-Type: multipart/related; type=\"text/html\"; boundary=\"lucid-page-part\"\r\n\r\n");
        if html.len() > LIMIT {
            return Err("Page archive too large".into());
        }
        part(&mut out, url, "text/html; charset=utf-8", html.as_bytes());
        if let Some(parts) = &self.archive {
            let parts = parts.lock().unwrap();
            if parts.overflow || parts.bytes + html.len() > LIMIT {
                return Err("Page archive too large".into());
            }
            for (location, (kind, bytes)) in &parts.entries {
                if location != url {
                    part(&mut out, location, kind, bytes)
                }
            }
        }
        out.push_str("--lucid-page-part--\r\n");
        Ok(out)
    }
}
