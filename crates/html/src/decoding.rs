//! HTML byte decoding. Keep encoding_rs types inside this module.
use dom::{Document, NodeData, NodeId};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252, X_USER_DEFINED};

fn charset(content_type: &str) -> Option<&'static Encoding> {
    content_type.split(';').find_map(|param| {
        let (name, value) = param.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        Encoding::for_label_no_replacement(value.trim().trim_matches(['"', '\'']).as_bytes())
    })
}

fn prescan(bytes: &[u8]) -> Option<&'static Encoding> {
    // Only ASCII syntax matters here. Use the HTML tokenizer to skip comments,
    // quoted attributes and raw text instead of searching for a charset substring.
    let prefix = &bytes[..bytes.len().min(1024)];
    if !prefix.windows(5).any(|w| w.eq_ignore_ascii_case(b"<meta")) {
        return None;
    }
    let doc = super::parse(&String::from_utf8_lossy(prefix));
    for i in 0..doc.len() {
        let NodeData::Element(el) = &doc.get(NodeId(i)).data else {
            continue;
        };
        if el.tag != "meta" {
            continue;
        }
        let encoding = if let Some(label) = el.attrs.get("charset") {
            Encoding::for_label_no_replacement(label.as_bytes())
        } else if el
            .attrs
            .get("http-equiv")
            .is_some_and(|v| v.eq_ignore_ascii_case("content-type"))
        {
            el.attrs.get("content").and_then(|value| charset(value))
        } else {
            None
        };
        if let Some(enc) = encoding {
            return Some(if enc == UTF_16LE || enc == UTF_16BE {
                UTF_8
            } else if enc == X_USER_DEFINED {
                WINDOWS_1252
            } else {
                enc
            });
        }
    }
    None
}

/// Decode a complete HTML response using its BOM, HTTP charset or meta declaration.
pub fn parse_bytes(bytes: &[u8], content_type: &str) -> Document {
    let (encoding, skip) = Encoding::for_bom(bytes).unwrap_or_else(|| {
        (
            charset(content_type)
                .or_else(|| prescan(bytes))
                .unwrap_or(UTF_8),
            0,
        )
    });
    let (text, _) = encoding.decode_without_bom_handling(&bytes[skip..]);
    let mut doc = super::parse(&text);
    doc.source_encoding = Some(encoding.name());
    doc
}

/// Frame navigations must never reinterpret non-HTML responses as HTML.
/// Keep XML's fatal parse errors separate from the tolerant HTML parser.
pub fn parse_frame_bytes(bytes: &[u8], content_type: &str) -> Document {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if mime.is_empty() || mime == "text/html" {
        return parse_bytes(bytes, content_type);
    }
    let (encoding, skip) =
        Encoding::for_bom(bytes).unwrap_or_else(|| (charset(content_type).unwrap_or(UTF_8), 0));
    let (text, errors) = encoding.decode_without_bom_handling(&bytes[skip..]);
    let mut doc =
        if mime.ends_with("+xml") || matches!(mime.as_str(), "text/xml" | "application/xml") {
            if errors {
                return super::xml::parser_error();
            }
            super::xml::parse_frame_xml(&text)
        } else {
            let mut doc = super::parse("<html><head></head><body></body></html>");
            if mime.starts_with("text/") || mime == "application/json" {
                let body = (0..doc.len())
                    .map(NodeId)
                    .find(|&n| matches!(&doc.get(n).data,NodeData::Element(e) if e.tag=="body"))
                    .unwrap();
                let pre = doc.append_element(body, "pre");
                doc.append_child(pre, NodeData::Text(text.into_owned()));
            }
            doc
        };
    doc.source_encoding = Some(encoding.name());
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_overrides_transport_and_transport_overrides_meta() {
        let content_type = "text/html; Charset=\"windows-1255\"";
        let doc = parse_bytes(b"\xef\xbb\xbf<meta charset=shift_jis>", content_type);
        assert_eq!(doc.source_encoding, Some("UTF-8"));
        let doc = parse_bytes(b"<meta charset=shift_jis><p>\xf8\xe5\xe8\xf8", content_type);
        assert_eq!(doc.source_encoding, Some("windows-1255"));
        assert!((0..doc.len())
            .any(|i| matches!(&doc.get(NodeId(i)).data, NodeData::Text(t) if t == "רוטר")));
    }

    #[test]
    fn prescan_skips_non_declarations_and_stops_at_1024_bytes() {
        let html = br#"<!-- <meta charset=gbk> -->
            <script>let x = '<meta charset=big5>';</script>
            <meta content="text/html; charset=windows-1255">
            <meta charset=unknown><META CHARSET=sjis>"#;
        assert_eq!(prescan(html), Some(encoding_rs::SHIFT_JIS));
        let late = format!("{}<meta charset=big5>", " ".repeat(1024));
        assert!(prescan(late.as_bytes()).is_none());
    }

    #[test]
    fn partial_snapshot_does_not_consume_a_split_shift_jis_character() {
        let mut stream = crate::StreamParser::new();
        stream.feed(b"<meta charset=shift_jis><p>\x89");
        assert_eq!(stream.snapshot().source_encoding, Some("Shift_JIS"));
        stream.feed(b"\xbf");
        let doc = stream.finish();
        assert!((0..doc.len())
            .any(|i| matches!(&doc.get(NodeId(i)).data, NodeData::Text(t) if t == "価")));
    }
}
