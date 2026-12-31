//! Headless embedder helpers for hosting Untitled Browser inside external shells without
//! depending on the desktop GUI crate: hit-testing, tooltips, IME preedit/caret queries, favicon
//! page loading, `<input type="file">` chooser completion, trusted Rust-native credential form
//! detection/autofill/save, and pure-Rust Flate PDF 1.5 export.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;

use flate2::write::ZlibEncoder;
use flate2::Compression;

pub use {dom, js, net, paint, style, wurl};

use crate::{Engine, LoadState};

/// Semantic cursor hint reported for a viewport device-pixel coordinate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorHint {
    Default,
    Pointer,
    Text,
}

/// Request emitted when user activation clicks an `<input type="file">` element.
#[derive(Clone, Debug)]
pub struct FileChooserRequest {
    pub id: u64,
    pub node_id: usize,
    pub multiple: bool,
    pub directory: bool,
    pub accept: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingFileChooser {
    pub id: u64,
    pub generation: u64,
    pub node_id: usize,
}

pub type FileChooserHandler = Arc<dyn Fn(FileChooserRequest) + Send + Sync>;

pub use js::CredFieldInfo;

// Tabs can share an embedder callback. Two engines at the same navigation
// count must never accept each other's requests or credential snapshots.
pub(crate) fn next_embed_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Trusted Rust-native credential form snapshot for the currently focused field (outside page JS).
/// Bound to the originating document generation and form root so stale or cross-document fills are
/// rejected.
#[derive(Clone, Debug)]
pub struct CredFormInfo {
    pub form_id: String,
    pub origin: String,
    pub not_secure: bool,
    pub focused_field_id: String,
    pub fields: Vec<CredFieldInfo>,
    /// Focused input rectangle `(x, y, width, height)` in viewport device pixels.
    pub anchor: (i32, i32, u32, u32),
    document_generation: u64,
    form_root_id: usize,
}

fn guess_mime_from_path(path: &std::path::Path) -> String {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("txt" | "log" | "md") => "text/plain",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("csv") => "text/csv",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

impl Engine {
    pub fn set_cred_save_handler(&self, handler: Option<js::CredSaveHandler>) {
        self.js_context.set_cred_save_handler(handler);
    }

    pub fn set_file_chooser_handler(&mut self, handler: Option<FileChooserHandler>) {
        self.pending_file_chooser = None;
        self.file_chooser_handler = handler;
    }

    /// Like `load_page_with_body`, but also fetches the document's `<link rel="icon">` favicon so
    /// embedders with client-drawn tab strips receive site icons.
    pub fn load_page_with_icon(
        &mut self,
        url: &str,
        body: Option<&str>,
        mut preview: impl FnMut(crate::Framebuffer),
    ) -> i32 {
        self.prepare_navigation();
        self.load_url_inner(url, true, Some(&mut preview), None, body)
    }

    pub(crate) fn activate_file_chooser(
        &mut self,
        doc: &dom::Document,
        node: dom::NodeId,
    ) -> Option<FileChooserRequest> {
        self.file_chooser_handler.as_ref()?;
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id.0 >= doc.len() {
                break;
            }
            if doc.in_document(id) && !doc.control_disabled(id) && !doc.disabled_by_fieldset(id) {
                if let dom::NodeData::Element(el) = &doc.get(id).data {
                    if el.tag.eq_ignore_ascii_case("input")
                        && el
                            .attrs
                            .get("type")
                            .is_some_and(|t| t.eq_ignore_ascii_case("file"))
                    {
                        let accept = el
                            .attrs
                            .get("accept")
                            .map(|s| {
                                s.split(',')
                                    .map(|p| p.trim().to_string())
                                    .filter(|p| !p.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let req_id = next_embed_id();
                        self.pending_file_chooser = Some(PendingFileChooser {
                            id: req_id,
                            generation: self.document_generation,
                            node_id: id.0,
                        });
                        return Some(FileChooserRequest {
                            id: req_id,
                            node_id: id.0,
                            multiple: el.attrs.contains_key("multiple"),
                            directory: el.attrs.contains_key("webkitdirectory"),
                            accept,
                        });
                    }
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    /// Completes the pending single-use [`FileChooserRequest`] identified by `request_id` with
    /// files read from `paths`, or cancels and consumes it when `paths` is `None`.
    /// Rejects stale, duplicate, cross-navigation, detached, or disabled inputs before reading any
    /// file bytes from disk.
    pub fn complete_file_chooser(&mut self, request_id: u64, paths: Option<&[PathBuf]>) -> bool {
        const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
        let _host = self.js_context.enter();
        if !self
            .pending_file_chooser
            .is_some_and(|pending| pending.id == request_id)
        {
            return false;
        }
        let Some(pending) = self.pending_file_chooser.take() else {
            return false;
        };
        if pending.generation != self.document_generation {
            return false;
        }
        let Some(paths) = paths else {
            return false;
        };
        let Some(session) = &self.session else {
            return false;
        };
        // Re-check against the live JS document before opening or reading any host files.
        if !session.is_active_file_input(pending.node_id) {
            return false;
        }
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            let mime = guess_mime_from_path(path);
            files.push((name, mime, bytes));
        }
        let (changed, mut snapshot, console) = session.set_input_files(pending.node_id, files);
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
        }
        changed
    }

    /// Returns `(resolved_href, suggested_name)` when `(x, y)` hits an `<a href download>` link.
    pub fn download_link_at(&self, x: f32, y: f32) -> Option<(String, Option<String>)> {
        let node = self.mouse_target(x, y)?;
        let LoadState::Loaded {
            doc: Some(doc),
            url: page_url,
            ..
        } = &self.state
        else {
            return None;
        };
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                if el.tag.eq_ignore_ascii_case("a") && el.attrs.contains_key("download") {
                    if let Some(href) = el.attrs.get("href").filter(|h| !h.trim().is_empty()) {
                        let resolved = crate::resources::resolve_url(page_url, href)?;
                        let suggested = el
                            .attrs
                            .get("download")
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        return Some((resolved, suggested));
                    }
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    /// Returns the nearest non-empty `title` attribute under viewport device-pixel `(x, y)`.
    pub fn tooltip_at(&self, x: f32, y: f32) -> Option<String> {
        let node = self.mouse_target(x, y)?;
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return None;
        };
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                if let Some(title) = el
                    .attrs
                    .get("title")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    return Some(title.to_string());
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    /// Returns the DOM node id of the currently focused control, if any.
    pub fn focused_node_id(&self) -> Option<usize> {
        self.focused_node
            .map(|n| n.0)
            .or_else(|| self.js_context.focus_id())
    }

    fn node_viewport_rect(&self, node_id: usize) -> Option<(i32, i32, u32, u32)> {
        let cache = self.layout_cache.as_ref()?;
        let mut rects: HashMap<usize, layout::Rect> = HashMap::new();
        crate::traversal::collect_node_rects(&cache.root, &self.state, &cache.styles, &mut rects);
        let r = rects.get(&node_id)?;
        Some((
            (r.x - self.scroll_x).round() as i32,
            (r.y - self.scroll_y).round() as i32,
            r.width.max(1.0).round() as u32,
            r.height.max(1.0).round() as u32,
        ))
    }

    /// Returns the viewport device-pixel bounding rectangle `(x, y, width, height)` of the focused
    /// editable text input, if any.
    pub fn focused_input_rect(&self) -> Option<(i32, i32, u32, u32)> {
        if !self.has_text_focus() {
            return None;
        }
        let id = self.focused_node_id()?;
        self.node_viewport_rect(id)
    }

    /// Trusted Rust-native credential form detection for the currently focused `<input>`.
    /// Returns `Some(CredFormInfo)` only when the focused input sits inside a form (or document)
    /// containing a password input. Completely outside page JavaScript.
    pub fn cred_form_for_focused(&self) -> Option<CredFormInfo> {
        let focused = dom::NodeId(self.focused_node_id()?);
        let LoadState::Loaded {
            doc: Some(doc),
            url,
            ..
        } = &self.state
        else {
            return None;
        };
        let form_root = CredFieldInfo::from_document(doc, focused)?.form_root();
        let mut fields = Vec::new();
        let mut has_password = false;
        // Include controls associated by the form attribute, and exclude
        // descendants belonging to another form.
        let mut stack = vec![doc.root()];
        while let Some(id) = stack.pop() {
            let node = doc.get(id);
            if let Some(field) = CredFieldInfo::from_document(doc, id) {
                if field.form_root() == form_root {
                    has_password |= matches!(field.kind, "password" | "new-password");
                    fields.push(field);
                }
            }
            for &child in node.children.iter().rev() {
                if child.0 < doc.len() {
                    stack.push(child);
                }
            }
        }
        if !has_password {
            return None;
        }
        let anchor = self.node_viewport_rect(focused.0).unwrap_or((0, 0, 1, 1));
        let parsed = wurl::Url::parse(url).ok();
        let origin = parsed
            .as_ref()
            .map(wurl::Url::origin)
            .unwrap_or_else(|| url.clone());
        let not_secure = parsed
            .as_ref()
            .is_some_and(|u| u.scheme().eq_ignore_ascii_case("http"));
        Some(CredFormInfo {
            form_id: format!("form-{}", form_root.0),
            origin,
            not_secure,
            focused_field_id: format!("n{}", focused.0),
            fields,
            anchor,
            document_generation: self.document_generation,
            form_root_id: form_root.0,
        })
    }

    /// Trusted Rust-native credential autofill: validates that `form` matches the active document
    /// generation and origin, that every target node belongs to `form`, and that each input still
    /// matches its classified kind in the live DOM before writing values and firing `input` +
    /// `change` events.
    pub fn fill_credentials(&mut self, form: &CredFormInfo, pairs: &[(usize, String)]) -> bool {
        let _host = self.js_context.enter();
        if pairs.is_empty() || form.document_generation != self.document_generation {
            return false;
        }
        let current_origin = match &self.state {
            LoadState::Loaded { url, .. } => wurl::Url::parse(url)
                .ok()
                .map(|u| u.origin())
                .unwrap_or_else(|| url.clone()),
            _ => return false,
        };
        if current_origin != form.origin {
            return false;
        }
        let mut validated = Vec::with_capacity(pairs.len());
        for (node_id, value) in pairs {
            let Some(field) = form.fields.iter().find(|f| f.node_id == *node_id) else {
                return false;
            };
            validated.push((field.clone(), value.clone()));
        }
        let Some(session) = &self.session else {
            return false;
        };
        let (changed, mut snapshot, console) =
            session.fill_input_values(form.form_root_id, validated);
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
        }
        changed
    }

    /// Replaces the trailing `remove_chars` characters of the currently focused text input with
    /// `insert_text` and fires `input` (for IME composition preedit and commit).
    pub fn replace_focused_tail(&mut self, remove_chars: usize, insert_text: &str) -> bool {
        let _host = self.js_context.enter();
        let Some(node_id) = self.focused_node_id() else {
            return false;
        };
        let Some(session) = &self.session else {
            return false;
        };
        let (changed, mut snapshot, console) =
            session.replace_input_tail(node_id, remove_chars, insert_text);
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
        }
        changed
    }

    /// Returns a semantic cursor shape for viewport device-pixel `(x, y)` based on the hit DOM node.
    pub fn cursor_at(&self, x: f32, y: f32) -> CursorHint {
        if self.link_at(x, y).is_some() {
            return CursorHint::Pointer;
        }
        let Some(node) = self.mouse_target(x, y) else {
            return CursorHint::Default;
        };
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return CursorHint::Default;
        };
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                match el.tag.as_str() {
                    "button" | "select" | "summary" | "label" => return CursorHint::Pointer,
                    "textarea" => return CursorHint::Text,
                    "input" => {
                        let ty = el.attrs.get("type").map(|s| s.to_ascii_lowercase());
                        return match ty.as_deref() {
                            Some(
                                "button" | "submit" | "reset" | "checkbox" | "radio" | "file"
                                | "range" | "color",
                            ) => CursorHint::Pointer,
                            _ => CursorHint::Text,
                        };
                    }
                    _ => {
                        if el
                            .attrs
                            .get("contenteditable")
                            .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
                        {
                            return CursorHint::Text;
                        }
                    }
                }
            }
            cur = doc.get(id).parent;
        }
        CursorHint::Default
    }

    /// Returns the resolved image URL if viewport device-pixel `(x, y)` hits an `<img>` element.
    pub fn image_at(&self, x: f32, y: f32) -> Option<String> {
        let node = self.mouse_target(x, y)?;
        let LoadState::Loaded {
            doc: Some(doc),
            url: page_url,
            ..
        } = &self.state
        else {
            return None;
        };
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                if el.tag == "img" {
                    if let Some(src) = el
                        .attrs
                        .get("src")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        return crate::resources::resolve_url(page_url, src);
                    }
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    /// Returns whether viewport device-pixel `(x, y)` hits an editable text input or contenteditable element.
    pub fn is_editable_at(&self, x: f32, y: f32) -> bool {
        self.cursor_at(x, y) == CursorHint::Text
    }
}

/// Encodes one or more straight-alpha RGBA8 page rasters into a valid PDF 1.5 document using
/// Flate-compressed RGB image streams (alpha composited onto white).
pub fn write_rgba_pages_pdf(
    pages: &[(u32, u32, &[u8])],
    title: &str,
    out: &mut impl Write,
) -> io::Result<()> {
    struct Counter<W> {
        inner: W,
        written: usize,
    }
    impl<W: Write> Write for Counter<W> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = self.inner.write(buf)?;
            self.written += n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    let mut w = Counter {
        inner: out,
        written: 0,
    };
    w.write_all(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n")?;

    let mut offsets: Vec<usize> = vec![0];
    let page_count = pages.len();
    let catalog_id = 1usize;
    let pages_id = 2usize;
    let info_id = 3usize;
    let first_page_id = 4usize;

    let mut page_ids = Vec::with_capacity(page_count);
    for i in 0..page_count {
        page_ids.push(first_page_id + i * 3);
    }

    offsets.push(w.written);
    write!(
        w,
        "{catalog_id} 0 obj\n<< /Type /Catalog /Pages {pages_id} 0 R >>\nendobj\n"
    )?;

    offsets.push(w.written);
    write!(w, "{pages_id} 0 obj\n<< /Type /Pages /Kids [")?;
    for id in &page_ids {
        write!(w, " {id} 0 R")?;
    }
    write!(w, " ] /Count {page_count} >>\nendobj\n")?;

    let escaped_title = title
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    offsets.push(w.written);
    write!(
        w,
        "{info_id} 0 obj\n<< /Title ({escaped_title}) /Producer (Untitled Browser) >>\nendobj\n"
    )?;

    for (i, &(pw, ph, rgba)) in pages.iter().enumerate() {
        let page_id = first_page_id + i * 3;
        let content_id = page_id + 1;
        let image_id = page_id + 2;

        let width_pt = (pw.max(1) as f64) * 72.0 / 96.0;
        let height_pt = (ph.max(1) as f64) * 72.0 / 96.0;

        let mut rgb = Vec::with_capacity((pw as usize) * (ph as usize) * 3);
        for px in rgba.as_chunks::<4>().0 {
            let a = u16::from(px[3]);
            let inv = 255 - a;
            rgb.push(((u16::from(px[0]) * a + 255 * inv) / 255) as u8);
            rgb.push(((u16::from(px[1]) * a + 255 * inv) / 255) as u8);
            rgb.push(((u16::from(px[2]) * a + 255 * inv) / 255) as u8);
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&rgb)?;
        let compressed = encoder.finish()?;

        offsets.push(w.written);
        write!(
            w,
            "{page_id} 0 obj\n<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {width_pt:.2} {height_pt:.2}] \
             /Resources << /XObject << /Im0 {image_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n"
        )?;

        let content = format!("q {width_pt:.2} 0 0 {height_pt:.2} 0 0 cm /Im0 Do Q\n");
        offsets.push(w.written);
        write!(
            w,
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n",
            content.len()
        )?;

        offsets.push(w.written);
        write!(
            w,
            "{image_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {pw} /Height {ph} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
            compressed.len()
        )?;
        w.write_all(&compressed)?;
        w.write_all(b"\nendstream\nendobj\n")?;
    }

    let xref_offset = w.written;
    write!(w, "xref\n0 {}\n0000000000 65535 f \n", offsets.len())?;
    for offset in offsets.iter().skip(1) {
        writeln!(w, "{offset:010} 00000 n ")?;
    }
    write!(
        w,
        "trailer\n<< /Size {} /Root {catalog_id} 0 R /Info {info_id} 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        offsets.len()
    )?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn writes_valid_pdf_header_and_trailer() {
        let rgba = vec![255u8; 4 * 4 * 4];
        let mut pdf = Vec::new();
        write_rgba_pages_pdf(&[(4, 4, &rgba)], "Test (Page)", &mut pdf).expect("pdf write");
        assert!(pdf.starts_with(b"%PDF-1.5\n"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Title (Test \\(Page\\))"));
    }

    #[test]
    fn file_chooser_ime_and_trusted_credentials_end_to_end() {
        let mut engine = Engine::new();
        engine.set_viewport(800, 600, 1.0);

        let saved_creds = Arc::new(Mutex::new(Vec::<js::CredSaveEvent>::new()));
        let saved_cb = Arc::clone(&saved_creds);
        engine.set_cred_save_handler(Some(Arc::new(move |ev| {
            saved_cb.lock().unwrap().push(ev);
        })));

        let html = r#"<!doctype html><html><body>
            <form id="login" action="/login" method="post">
                <input id="u" name="username" type="text" title="Enter username">
                <input id="p" name="password" type="password">
                <input id="f" name="upload" type="file" style="display:inline-block;width:120px;height:30px">
            </form>
        </body></html>"#;
        let mut path = std::env::temp_dir();
        path.push(format!("untitled_embed_core_{}.html", std::process::id()));
        std::fs::write(&path, html).unwrap();
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        let _ = engine.render();

        let u_id: usize = engine
            .console_eval("document.getElementById('u').__node")
            .parse()
            .expect("u node id");
        let p_id: usize = engine
            .console_eval("document.getElementById('p').__node")
            .parse()
            .expect("p node id");
        let f_id: usize = engine
            .console_eval("document.getElementById('f').__node")
            .parse()
            .expect("f node id");

        assert!(engine.focus_text_field(u_id));
        let _ = engine.render();
        assert!(engine.focused_input_rect().is_some());

        // IME preedit replacement & commit
        assert!(engine.replace_focused_tail(0, "al"));
        assert_eq!(
            engine.console_eval("document.getElementById('u').value"),
            "al"
        );
        assert!(engine.replace_focused_tail(2, "alice"));
        assert_eq!(
            engine.console_eval("document.getElementById('u').value"),
            "alice"
        );

        // Trusted Rust-native credential form detection, fill & save
        let cred_form = engine.cred_form_for_focused().expect("detected cred form");
        assert_eq!(cred_form.fields.len(), 2);
        // The first input event must see the complete fill.
        engine.console_eval(
            "document.getElementById('u').addEventListener('input', () => { \
                 window.observedFill = document.getElementById('p').value === 'hunter2'; \
             }, {once: true});",
        );
        assert!(engine.fill_credentials(
            &cred_form,
            &[(u_id, "alice".into()), (p_id, "hunter2".into())],
        ));
        assert_eq!(engine.console_eval("String(window.observedFill)"), "true");
        assert_eq!(
            engine.console_eval("document.getElementById('p').value"),
            "hunter2"
        );
        let _ = engine.console_eval("document.getElementById('login').requestSubmit()");
        let saves = saved_creds.lock().unwrap();
        assert_eq!(saves.len(), 1);
        assert_eq!(saves[0].username, "alice");
        assert_eq!(saves[0].password, "hunter2");
        let debug_str = format!("{:?}", saves[0]);
        assert!(
            !debug_str.contains("hunter2") && debug_str.contains("[REDACTED]"),
            "CredSaveEvent Debug must redact password: {debug_str}"
        );
        drop(saves);

        // Mutating a field's type or detaching it causes fill_credentials to reject without writing.
        let _ = engine.console_eval("document.getElementById('p').setAttribute('type', 'text')");
        assert!(!engine.fill_credentials(
            &cred_form,
            &[(u_id, "bob".into()), (p_id, "leaked-secret".into())],
        ));
        assert_eq!(
            engine.console_eval("document.getElementById('p').value"),
            "hunter2"
        );

        // Normal click activation on <input type="file"> opens exactly one chooser and completes.
        let requests = Arc::new(Mutex::new(Vec::<FileChooserRequest>::new()));
        let req_cb = Arc::clone(&requests);
        engine.set_file_chooser_handler(Some(Arc::new(move |req| {
            req_cb.lock().unwrap().push(req);
        })));
        let _ = engine.render();
        let (fx, fy, fw, fh) = engine.node_viewport_rect(f_id).expect("file input rect");
        assert!(engine.dispatch_click(fx as f32 + fw as f32 / 2.0, fy as f32 + fh as f32 / 2.0));
        let req = {
            let list = requests.lock().unwrap();
            assert_eq!(list.len(), 1);
            list[0].clone()
        };
        assert_eq!(req.node_id, f_id);

        let mut sample = std::env::temp_dir();
        sample.push(format!("untitled_upload_{}.txt", std::process::id()));
        std::fs::write(&sample, b"uploaded-data").unwrap();
        assert!(engine.complete_file_chooser(req.id, Some(std::slice::from_ref(&sample))));
        // Single-use: duplicate completion for the same request id must return false.
        assert!(!engine.complete_file_chooser(req.id, Some(std::slice::from_ref(&sample))));
        assert_eq!(
            engine.console_eval("String(document.getElementById('f').files.length)"),
            "1"
        );
        assert_eq!(
            engine.console_eval("document.getElementById('f').files[0].name"),
            sample.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(
            engine
                .console_eval("new FormData(document.getElementById('login')).get('upload').name"),
            sample.file_name().unwrap().to_str().unwrap()
        );

        // Removing or disabling the input after click must reject completion.
        let _ = engine.render();
        let (fx, fy, fw, fh) = engine.node_viewport_rect(f_id).expect("file input rect 2");
        assert!(engine.dispatch_click(fx as f32 + fw as f32 / 2.0, fy as f32 + fh as f32 / 2.0));
        let req2 = requests.lock().unwrap()[1].clone();
        let _ = engine.console_eval("document.getElementById('f').setAttribute('disabled', '')");
        assert!(!engine.complete_file_chooser(req2.id, Some(std::slice::from_ref(&sample))));

        // Navigating invalidates both stale CredFormInfo and any pending FileChooserRequest.
        let _ = engine.console_eval("document.getElementById('f').removeAttribute('disabled')");
        let _ = engine.render();
        let (fx, fy, fw, fh) = engine.node_viewport_rect(f_id).expect("file input rect 3");
        assert!(engine.dispatch_click(fx as f32 + fw as f32 / 2.0, fy as f32 + fh as f32 / 2.0));
        let req3 = requests.lock().unwrap()[2].clone();
        assert_eq!(engine.load_url("about:blank"), 0);
        assert!(!engine.complete_file_chooser(req3.id, Some(std::slice::from_ref(&sample))));
        assert!(!engine.fill_credentials(
            &cred_form,
            &[(u_id, "stale".into()), (p_id, "stale".into())],
        ));

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&sample);
    }

    #[test]
    fn chooser_and_credentials_are_bound_to_one_engine_document() {
        let path = std::env::temp_dir().join(format!("embed_tabs_{}.html", std::process::id()));
        std::fs::write(
            &path,
            r#"<!doctype html><form id="a">
            <input id="user" name="email"><input id="pass" type="password">
            <input id="upload" type="file" style="width:120px;height:30px">
            </form><form id="b"></form>"#,
        )
        .unwrap();
        let url = format!("file://{}", path.display());
        let open = || {
            let mut engine = Engine::new();
            engine.set_viewport(800, 600, 1.0);
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&requests);
            engine.set_file_chooser_handler(Some(Arc::new(move |r| log.lock().unwrap().push(r))));
            assert_eq!(engine.load_url(&url), 0);
            let _ = engine.render();
            let user = engine
                .console_eval("document.getElementById('user').__node")
                .parse()
                .unwrap();
            let upload = engine
                .console_eval("document.getElementById('upload').__node")
                .parse()
                .unwrap();
            assert!(engine.focus_text_field(user));
            let _ = engine.render();
            let form = engine.cred_form_for_focused().unwrap();
            let (x, y, w, h) = engine.node_viewport_rect(upload).unwrap();
            assert!(engine.dispatch_click(x as f32 + w as f32 / 2., y as f32 + h as f32 / 2.));
            let request = requests.lock().unwrap()[0].id;
            (engine, form, user, request)
        };
        let (_a, form_a, user, request_a) = open();
        let (mut b, form_b, _, request_b) = open();
        let files = Some(std::slice::from_ref(&path));
        assert!(!b.complete_file_chooser(request_a, files));
        assert!(!b.complete_file_chooser(request_b, None));
        assert!(!b.complete_file_chooser(request_b, files));
        assert!(!b.fill_credentials(&form_a, &[(user, "stale".into())]));
        let password = form_b
            .fields
            .iter()
            .find(|f| f.kind == "password")
            .unwrap()
            .node_id;
        let pairs = [(user, "test".into()), (password, "dummy".into())];
        b.console_eval("document.getElementById('pass').setAttribute('form','b')");
        assert!(!b.fill_credentials(&form_b, &pairs));
        assert_eq!(b.console_eval("document.getElementById('user').value"), "");
        b.console_eval(
            "document.getElementById('pass').removeAttribute('form'); \
             document.getElementById('user').setAttribute('type','hidden')",
        );
        assert!(!b.fill_credentials(&form_b, &pairs));

        // Restoring the control makes the snapshot valid again. A page
        // setter cannot run between writes and retarget the second field.
        b.console_eval(
            "window.setterRan = false; \
             const userControl = document.getElementById('user'); \
             userControl.removeAttribute('type'); \
             Object.defineProperty(userControl, 'value', { configurable: true, \
                 set() { window.setterRan = true; } });",
        );
        assert_eq!(
            b.console_eval("typeof Object.getOwnPropertyDescriptor(document.getElementById('user'), 'value').set"),
            "function"
        );
        assert!(b.fill_credentials(&form_b, &pairs));
        assert_eq!(b.console_eval("String(window.setterRan)"), "false");
        assert_eq!(
            b.console_eval("document.getElementById('pass').value"),
            "dummy"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn file_chooser_respects_prevent_default_and_click_removal() {
        let mut engine = Engine::new();
        engine.set_viewport(800, 600, 1.0);
        let requests = Arc::new(Mutex::new(Vec::<FileChooserRequest>::new()));
        let req_cb = Arc::clone(&requests);
        engine.set_file_chooser_handler(Some(Arc::new(move |req| {
            req_cb.lock().unwrap().push(req);
        })));

        let html = r#"<!doctype html><html><body>
            <input id="prevented" type="file" style="display:inline-block;width:120px;height:30px">
            <input id="removed" type="file" style="display:inline-block;width:120px;height:30px">
            <script>
                document.getElementById('prevented').addEventListener('click', function(e) {
                    e.preventDefault();
                });
                document.getElementById('removed').addEventListener('click', function(e) {
                    e.currentTarget.remove();
                });
            </script>
        </body></html>"#;
        let mut path = std::env::temp_dir();
        path.push(format!(
            "untitled_chooser_guard_{}.html",
            std::process::id()
        ));
        std::fs::write(&path, html).unwrap();
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        let _ = engine.render();

        let p_id: usize = engine
            .console_eval("document.getElementById('prevented').__node")
            .parse()
            .unwrap();
        let r_id: usize = engine
            .console_eval("document.getElementById('removed').__node")
            .parse()
            .unwrap();

        let _ = engine.render();
        let (px, py, pw, ph) = engine.node_viewport_rect(p_id).expect("prevented rect");
        assert!(engine.dispatch_click(px as f32 + pw as f32 / 2.0, py as f32 + ph as f32 / 2.0));
        assert!(
            requests.lock().unwrap().is_empty(),
            "preventDefault() must suppress file chooser activation"
        );

        let _ = engine.render();
        let (rx, ry, rw, rh) = engine.node_viewport_rect(r_id).expect("removed rect");
        assert!(engine.dispatch_click(rx as f32 + rw as f32 / 2.0, ry as f32 + rh as f32 / 2.0));
        assert!(
            requests.lock().unwrap().is_empty(),
            "removing the input during click must suppress file chooser activation"
        );

        let _ = std::fs::remove_file(&path);
    }
}
