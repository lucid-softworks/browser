//! Helpers for embedders that provide their own UI.

use std::collections::HashMap;
use std::io::{self, Write};

use flate2::{write::ZlibEncoder, Compression};

use crate::{Engine, LoadState};

/// Semantic cursor hint reported for a viewport device-pixel coordinate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorHint {
    Default,
    Pointer,
    Text,
}

impl Engine {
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
                        let base = crate::resources::base_url(doc, page_url);
                        let resolved = crate::resources::resolve_url(&base, href)?;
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

    /// Returns the nearest `title` at viewport device-pixel `(x, y)`. An empty title suppresses inheritance.
    pub fn tooltip_at(&self, x: f32, y: f32) -> Option<String> {
        let node = self.mouse_target(x, y)?;
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return None;
        };
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                if let Some(title) = el.attrs.get("title") {
                    let title = title.trim();
                    return (!title.is_empty()).then(|| title.to_owned());
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    /// Returns the DOM node id of the currently focused control, if any.
    pub fn focused_node_id(&self) -> Option<usize> {
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return None;
        };
        self.js_context
            .focus_id()
            .filter(|&id| id < doc.len() && doc.in_document(dom::NodeId(id)))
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
        self.sync_script_focus();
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
                        if let Some(value) = el.attrs.get("contenteditable") {
                            if value.eq_ignore_ascii_case("false") {
                                return CursorHint::Default;
                            }
                            if crate::traversal::is_editable_text_field(doc, id) {
                                return CursorHint::Text;
                            }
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
                        let base = crate::resources::base_url(doc, page_url);
                        return crate::resources::resolve_url(&base, src);
                    }
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    /// Returns whether viewport device-pixel `(x, y)` hits an editable text input or contenteditable element.
    pub fn is_editable_at(&self, x: f32, y: f32) -> bool {
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return false;
        };
        self.mouse_target(x, y)
            .and_then(|node| crate::traversal::editable_text_ancestor(doc, node))
            .is_some()
    }
}

/// Encodes one or more straight-alpha RGBA8 page rasters into a valid PDF 1.5 document using
/// Flate-compressed RGB image streams (alpha composited onto white).
pub fn write_rgba_pages_pdf(
    pages: &[(u32, u32, &[u8])],
    title: &str,
    out: &mut impl Write,
) -> io::Result<()> {
    if pages.is_empty()
        || pages.iter().any(|&(width, height, pixels)| {
            width == 0
                || height == 0
                || (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|n| n.checked_mul(4))
                    != Some(pixels.len())
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected non-empty RGBA8 pages matching their dimensions",
        ));
    }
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

    offsets.push(w.written);
    write!(w, "{info_id} 0 obj\n<< /Title ")?;
    if title.is_ascii() {
        let escaped = title
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)");
        write!(w, "({escaped})")?;
    } else {
        // PDF 1.5 Unicode text strings start with a UTF-16BE byte order mark.
        w.write_all(b"<FEFF")?;
        for unit in title.encode_utf16() {
            write!(w, "{unit:04X}")?;
        }
        w.write_all(b">")?;
    }
    w.write_all(b" /Producer (Untitled Browser) >>\nendobj\n")?;

    for (i, &(pw, ph, rgba)) in pages.iter().enumerate() {
        let page_id = first_page_id + i * 3;
        let content_id = page_id + 1;
        let image_id = page_id + 2;

        let width_pt = f64::from(pw) * 72.0 / 96.0;
        let height_pt = f64::from(ph) * 72.0 / 96.0;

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

    #[test]
    fn editable_hits_follow_controls_and_editing_boundaries() {
        let path = std::env::temp_dir().join(format!("headless-hits-{}.html", std::process::id()));
        std::fs::write(
            &path,
            r#"<style>input,textarea,p {display:block;width:180px;height:24px;margin:4px}</style>
            <input id=editable><input id=readonly readonly>
            <textarea id=disabled disabled></textarea>
            <fieldset disabled><input id=grouped></fieldset>
            <div contenteditable=true>
                <p id=inherited>editable</p>
                <div contenteditable=false><p id=blocked>blocked</p>
                    <p id=nested contenteditable=plaintext-only>nested</p>
                </div>
            </div>"#,
        )
        .unwrap();
        let mut engine = Engine::new();
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        std::fs::remove_file(path).unwrap();
        let cases = [
            ("editable", true),
            ("readonly", false),
            ("disabled", false),
            ("grouped", false),
            ("inherited", true),
            ("blocked", false),
            ("nested", true),
        ]
        .map(|(name, editable)| {
            let id = engine
                .console_eval(&format!("document.getElementById('{name}').__node"))
                .parse()
                .unwrap();
            (name, id, editable)
        });
        engine.render();
        for (name, id, editable) in cases {
            let (x, y, w, h) = engine.node_viewport_rect(id).expect(name);
            let center = (x as f32 + w as f32 / 2., y as f32 + h as f32 / 2.);
            assert_eq!(
                engine.mouse_target(center.0, center.1),
                Some(dom::NodeId(id)),
                "{name}"
            );
            assert_eq!(
                engine.is_editable_at(center.0, center.1),
                editable,
                "{name}"
            );
            if name == "readonly" {
                assert_eq!(engine.cursor_at(center.0, center.1), CursorHint::Text);
            }
        }
    }

    #[test]
    fn ime_follows_focus_changes_and_stops_after_blur() {
        let path = std::env::temp_dir().join(format!("headless-focus-{}.html", std::process::id()));
        std::fs::write(
            &path,
            r#"<input id=a><input id=b>
            <script>
                const first = document.getElementById('a');
                const second = document.getElementById('b');
                first.oninput = () => second.focus();
                second.oninput = () => second.blur();
            </script>"#,
        )
        .unwrap();
        let mut engine = Engine::new();
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        std::fs::remove_file(path).unwrap();
        let a = engine.console_eval("first.__node").parse().unwrap();
        let b = engine.console_eval("second.__node").parse().unwrap();
        engine.render();
        assert!(engine.focus_text_field(a));
        assert!(engine.replace_focused_tail(0, "one"));
        assert_eq!(engine.focused_node_id(), Some(b));
        assert!(
            !engine
                .session
                .as_ref()
                .unwrap()
                .replace_input_tail(a, 0, "stale")
                .0
        );
        assert!(engine.replace_focused_tail(0, "two"));
        assert_eq!(engine.focused_node_id(), None);
        assert!(!engine.replace_focused_tail(0, "blocked"));
        assert_eq!(
            engine.console_eval("[first.value, second.value].join()"),
            "one,two"
        );
    }

    #[test]
    fn ime_moves_the_caret_before_input_and_the_next_keystroke() {
        let path = std::env::temp_dir().join(format!("headless-caret-{}.html", std::process::id()));
        std::fs::write(&path, "<input id=x value=a>").unwrap();
        let mut engine = Engine::new();
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        std::fs::remove_file(path).unwrap();
        let id = engine
            .console_eval("var field = document.getElementById('x'); field.__node")
            .parse()
            .unwrap();
        engine.render();
        assert!(engine.focus_text_field(id));
        engine.console_eval(
            r#"
            var seen;
            field.setSelectionRange(1, 1);
            field.oninput = () => { seen = [field.selectionStart, field.selectionEnd]; };
        "#,
        );
        assert!(engine.replace_focused_tail(0, "🌐"));
        assert_eq!(engine.console_eval("seen.join()"), "3,3");
        engine.dispatch_key("b", "KeyB");
        assert_eq!(engine.console_eval("field.value"), "a🌐b");
    }

    #[test]
    fn ime_preserves_readonly_controls_and_sanitizes_single_line_edits() {
        let path = std::env::temp_dir().join(format!("headless-ime-{}.html", std::process::id()));
        std::fs::write(&path, "<input id=x value=a>").unwrap();
        let mut engine = Engine::new();
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        let id = engine
            .console_eval("document.getElementById('x').__node")
            .parse()
            .unwrap();
        engine.render();
        assert!(engine.focus_text_field(id));
        engine.console_eval("document.getElementById('x').readOnly = true");
        assert!(!engine.replace_focused_tail(0, "blocked"));
        assert_eq!(
            engine.console_eval("document.getElementById('x').value"),
            "a"
        );
        engine.console_eval("document.getElementById('x').readOnly = false");
        assert!(engine.replace_focused_tail(0, "b\nc"));
        assert_eq!(
            engine.console_eval("var field = document.getElementById('x'); [field.value, field.selectionStart, field.selectionEnd].join()"),
            "abc,3,3"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_malformed_pages_before_writing() {
        for (w, h) in [(0, 0), (2, 1), (u32::MAX, u32::MAX)] {
            let mut bytes = Vec::new();
            let err = write_rgba_pages_pdf(&[(1, 1, &[0; 4]), (w, h, &[0; 4])], "", &mut bytes)
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(bytes.is_empty());
        }
    }

    #[test]
    fn pdf_unicode_title_uses_utf16be_with_a_byte_order_mark() {
        let mut pdf = Vec::new();
        write_rgba_pages_pdf(&[(1, 1, &[0; 4])], "Café 東京 🌐", &mut pdf).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Title <FEFF00430061006600E9002067714EAC0020D83CDF10>"));
    }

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
}
