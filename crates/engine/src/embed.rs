//! Trusted file chooser and credential hooks for embedders.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub use {dom, js, net, paint, style, wurl};

use crate::{Engine, LoadState};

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
    /// Rejects stale requests, inactive controls and selections exceeding the live input's
    /// file count limit before reading any bytes from disk.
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
        if !session.can_set_input_files(pending.node_id, paths.len()) {
            return false;
        }
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            use std::io::Read as _;

            let Ok(meta) = std::fs::metadata(path) else {
                return false;
            };
            if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
                return false;
            }
            let Ok(file) = std::fs::File::open(path) else {
                return false;
            };
            let mut bytes = Vec::new();
            // The file can grow after the metadata check.
            if file
                .take(MAX_FILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.len() as u64 > MAX_FILE_BYTES
            {
                return false;
            }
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

    /// Returns the DOM node id of the currently focused control, if any.
    fn focused_node_id(&self) -> Option<usize> {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn file_chooser_and_trusted_credentials_end_to_end() {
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
        assert!(engine.node_viewport_rect(u_id).is_some());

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
        engine.console_eval(
            r#"
            window.fileEvents = [];
            const upload = document.getElementById('f');
            upload.addEventListener('input', () => fileEvents.push('input'));
            upload.addEventListener('change', () => fileEvents.push('change'));
            Object.defineProperty(upload, 'files', {configurable: true, set() { fileEvents.push('setter'); }});
            window.originalFile = window.File;
            window.File = function() { fileEvents.push('constructor'); };
        "#,
        );
        assert!(engine.complete_file_chooser(req.id, Some(std::slice::from_ref(&sample))));
        assert_eq!(engine.console_eval("fileEvents.join(',')"), "input,change");
        assert_eq!(
            engine.console_eval(
                r#"(() => {
                    const f = document.getElementById('f');
                    const files = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'files');
                    const selected = files.get.call(f)[0];
                    const value = Object.getOwnPropertyDescriptor(f, 'value');
                    Object.defineProperty(f, 'value', {configurable: true, get() {
                        fileEvents.push('value');
                        throw Error('unexpected file value read');
                    }});
                    const data = new FormData(document.getElementById('login'));
                    Object.defineProperty(f, 'value', value);
                    return selected.size === 13 && data.get('upload') === selected;
                })()"#
            ),
            "true"
        );
        assert_eq!(engine.console_eval("fileEvents.join(',')"), "input,change");
        assert_eq!(
            engine
                .console_eval("new FormData(document.getElementById('login')).get('upload').name"),
            sample.file_name().unwrap().to_str().unwrap()
        );
        // An unreadable selection consumes the request and leaves the old file intact.
        let _ = engine.render();
        let (fx, fy, fw, fh) = engine.node_viewport_rect(f_id).expect("file input rect");
        assert!(engine.dispatch_click(fx as f32 + fw as f32 / 2.0, fy as f32 + fh as f32 / 2.0));
        let failed = requests.lock().unwrap()[1].id;
        let missing = sample.with_extension("nonexistent");
        assert!(!missing.exists());
        assert!(!engine.complete_file_chooser(failed, Some(&[missing])));
        assert!(!engine.complete_file_chooser(failed, Some(std::slice::from_ref(&sample))));
        assert_eq!(engine.console_eval("fileEvents.join(',')"), "input,change");
        assert_eq!(
            engine
                .console_eval("new FormData(document.getElementById('login')).get('upload').name"),
            sample.file_name().unwrap().to_str().unwrap()
        );
        engine.console_eval("delete document.getElementById('f').files");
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

        // Native FileList assignment updates the fake path without chooser events.
        assert_eq!(
            engine.console_eval("document.getElementById('f').value"),
            format!(
                r"C:\fakepath\{}",
                sample.file_name().unwrap().to_str().unwrap()
            )
        );
        assert_eq!(
            engine.console_eval(
                r#"(() => {
                    const f = document.getElementById('f');
                    const empty = document.createElement('input');
                    empty.type = 'file';
                    f.files = empty.files;
                    return f.files === empty.files && f.files.length === 0 && f.value === '' &&
                        !new FormData(document.getElementById('login')).has('upload');
                })()"#
            ),
            "true"
        );
        assert_eq!(
            engine.console_eval(
                r#"(() => {
                    window.File = window.originalFile;
                    const f = document.getElementById('f');
                    const transfer = new DataTransfer();
                    const other = new File(['data'], 'other.txt');
                    transfer.items.add(other);
                    f.files = transfer.files;
                    return f.files[0] === other && f.value === 'C:\\fakepath\\other.txt' &&
                        new FormData(document.getElementById('login')).get('upload') === other;
                })()"#
            ),
            "true"
        );
        assert_eq!(engine.console_eval("fileEvents.join(',')"), "input,change");

        // Removing or disabling the input after click must reject completion.
        let _ = engine.render();
        let (fx, fy, fw, fh) = engine.node_viewport_rect(f_id).expect("file input rect 2");
        assert!(engine.dispatch_click(fx as f32 + fw as f32 / 2.0, fy as f32 + fh as f32 / 2.0));
        let req2 = requests.lock().unwrap()[2].clone();
        let _ = engine.console_eval("document.getElementById('f').setAttribute('disabled', '')");
        assert!(!engine.complete_file_chooser(req2.id, Some(std::slice::from_ref(&sample))));

        // Navigating invalidates both stale CredFormInfo and any pending FileChooserRequest.
        let _ = engine.console_eval("document.getElementById('f').removeAttribute('disabled')");
        let _ = engine.render();
        let (fx, fy, fw, fh) = engine.node_viewport_rect(f_id).expect("file input rect 3");
        assert!(engine.dispatch_click(fx as f32 + fw as f32 / 2.0, fy as f32 + fh as f32 / 2.0));
        let req3 = requests.lock().unwrap()[3].clone();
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
    fn readonly_password_rejects_the_entire_fill_without_events() {
        let mut engine = Engine::new();
        assert_eq!(engine.load_url("about:blank"), 0);
        engine.console_eval(
            r#"document.body.innerHTML = '<form><input id="user" value="original"><input id="pass" type="password" value="locked"></form>';
               window.fillEvents = [];
               for (const type of ['input', 'change']) {
                   document.addEventListener(type, e => fillEvents.push(e.target.id + ':' + type));
               }"#,
        );
        engine.render();
        let user = engine
            .console_eval("document.getElementById('user').__node")
            .parse()
            .unwrap();
        let pass = engine
            .console_eval("document.getElementById('pass').__node")
            .parse()
            .unwrap();
        assert!(engine.focus_text_field(user));
        let form = engine.cred_form_for_focused().unwrap();
        let pairs = [(user, "alice".into()), (pass, "new-password".into())];

        engine.console_eval("document.getElementById('pass').setAttribute('readonly', '')");
        assert!(!engine.fill_credentials(&form, &pairs));
        assert_eq!(
            engine.console_eval("document.getElementById('user').value"),
            "original"
        );
        assert_eq!(
            engine.console_eval("document.getElementById('pass').value"),
            "locked"
        );
        assert_eq!(engine.console_eval("fillEvents.length"), "0");
        assert!(engine.cred_form_for_focused().is_none());

        engine.console_eval("document.getElementById('pass').removeAttribute('readonly')");
        assert!(engine.cred_form_for_focused().is_some());
        assert!(engine.fill_credentials(&form, &pairs));
        assert_eq!(
            engine.console_eval("fillEvents.join(',')"),
            "user:input,user:change,pass:input,pass:change"
        );
    }

    #[test]
    fn file_chooser_rechecks_multiple_before_replacing_a_selection() {
        let mut engine = Engine::new();
        engine.set_viewport(320, 200, 1.0);
        assert_eq!(engine.load_url("about:blank"), 0);
        engine.console_eval(
            r#"document.body.innerHTML = '<input id="upload" type="file" multiple style="width:150px;height:40px">';
               window.field = document.getElementById('upload');
               window.fileEvents = [];
               for (const type of ['input', 'change']) {
                   field.addEventListener(type, () => fileEvents.push(type));
               }"#,
        );
        let id = engine.console_eval("field.__node").parse().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        engine.set_file_chooser_handler(Some(Arc::new(move |req| tx.send(req).unwrap())));
        let open = |engine: &mut Engine| {
            engine.render();
            let (x, y, w, h) = engine.node_viewport_rect(id).unwrap();
            assert!(engine.dispatch_click(x as f32 + w as f32 / 2., y as f32 + h as f32 / 2.));
            let request = rx.try_recv().unwrap();
            assert!(request.multiple);
            request.id
        };
        let paths = ["first", "second"].map(|name| {
            let path =
                std::env::temp_dir().join(format!("chooser_{name}_{}.txt", std::process::id()));
            std::fs::write(&path, name).unwrap();
            path
        });
        let first = open(&mut engine);
        assert!(engine.complete_file_chooser(first, Some(&paths[..1])));
        engine.console_eval("window.originalSelection = field.files");
        let pending = open(&mut engine);
        engine.console_eval("field.removeAttribute('multiple')");
        assert!(!engine.complete_file_chooser(pending, Some(&paths)));
        assert!(!engine.complete_file_chooser(pending, Some(&paths[..1])));

        // A change during file I/O must also be caught at the session commit.
        let session = engine.session.as_ref().unwrap();
        assert!(session.can_set_input_files(id, 1));
        assert!(!session.can_set_input_files(id, 2));
        let files = ["first", "second"].map(|name| (name.into(), "text/plain".into(), vec![]));
        assert!(!session.set_input_files(id, files.into()).0);
        assert_eq!(
            engine.console_eval("field.files === originalSelection && field.files.length === 1"),
            "true"
        );
        assert_eq!(engine.console_eval("fileEvents.join(',')"), "input,change");

        engine.console_eval("field.setAttribute('multiple', '')");
        let next = open(&mut engine);
        assert!(engine.complete_file_chooser(next, Some(&paths)));
        assert_eq!(engine.console_eval("field.files.length"), "2");
        assert_eq!(
            engine.console_eval("fileEvents.join(',')"),
            "input,change,input,change"
        );
        for path in paths {
            std::fs::remove_file(path).unwrap();
        }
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
