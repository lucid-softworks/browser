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

/// Normalize a stylesheet link's legacy charset hint without exposing the decoder.
pub fn encoding_name(label: &str) -> Option<&'static str> {
    Encoding::for_label_no_replacement(label.as_bytes()).map(Encoding::name)
}

/// CSS Syntax's encoding declaration is a byte signature, not a parsed at-rule.
/// An ASCII declaration cannot have been encoded using UTF-16.
fn stylesheet_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    let prefix = bytes[..bytes.len().min(1024)].strip_prefix(b"@charset \"")?;
    let end = prefix.iter().position(|b| *b == b'"')?;
    if prefix.get(end + 1) != Some(&b';') {
        return None;
    }
    let encoding = Encoding::for_label_no_replacement(&prefix[..end])?;
    Some(if encoding == UTF_16BE || encoding == UTF_16LE {
        UTF_8
    } else {
        encoding
    })
}

/// Return both the source and its effective encoding, which is the fallback
/// for any imported sheets. A BOM wins over transport and declaration labels.
pub fn decode_stylesheet<'a>(
    bytes: &'a [u8],
    content_type: &str,
    environment: Option<&str>,
) -> (std::borrow::Cow<'a, str>, &'static str) {
    let (encoding, skip) = Encoding::for_bom(bytes).unwrap_or_else(|| {
        let fallback = charset(content_type)
            .or_else(|| stylesheet_charset(bytes))
            .or_else(|| {
                environment.and_then(|name| Encoding::for_label_no_replacement(name.as_bytes()))
            })
            .unwrap_or(UTF_8);
        (fallback, 0)
    });
    let (text, _) = encoding.decode_without_bom_handling(&bytes[skip..]);
    (text, encoding.name())
}

fn xml_encoding(bytes: &[u8], content_type: &str) -> (&'static Encoding, usize) {
    let declaration = || {
        if bytes.starts_with(b"\0<\0?") {
            return Some(UTF_16BE);
        }
        if bytes.starts_with(b"<\0?\0") {
            return Some(UTF_16LE);
        }
        let rest = bytes.strip_prefix(b"<?xml")?;
        if !rest.first()?.is_ascii_whitespace() {
            return None;
        }
        let end = rest.windows(2).position(|pair| pair == b"?>")?;
        let declaration = std::str::from_utf8(&rest[..end]).ok()?;
        let attr = declaration
            .split_once("encoding")?
            .1
            .trim_start()
            .strip_prefix('=')?
            .trim_start();
        let quote @ ('\'' | '"') = attr.chars().next()? else {
            return None;
        };
        let label = attr[1..].split_once(quote)?.0;
        Encoding::for_label_no_replacement(label.as_bytes())
    };
    Encoding::for_bom(bytes).unwrap_or_else(|| {
        (
            charset(content_type).or_else(declaration).unwrap_or(UTF_8),
            0,
        )
    })
}

/// Decode a top-level XML response and retain its encoding for linked resources.
pub fn parse_xml_bytes(bytes: &[u8], content_type: &str) -> Document {
    let (encoding, skip) = xml_encoding(bytes, content_type);
    let (text, _) = encoding.decode_without_bom_handling(&bytes[skip..]);
    let mut doc = super::parse_xml(&text);
    doc.source_encoding = Some(encoding.name());
    doc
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
    let is_xml = mime.ends_with("+xml") || matches!(mime.as_str(), "text/xml" | "application/xml");
    let (encoding, skip) = if is_xml {
        xml_encoding(bytes, content_type)
    } else {
        Encoding::for_bom(bytes).unwrap_or_else(|| (charset(content_type).unwrap_or(UTF_8), 0))
    };
    let (text, errors) = encoding.decode_without_bom_handling(&bytes[skip..]);
    let mut doc = if is_xml {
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
    fn css_encoding_precedence_and_signature_rules() {
        let decode = |bytes, mime| decode_stylesheet(bytes, mime, Some("windows-1252"));
        let (text, label) = decode(b"\xff\xfeA\0", "text/css; charset=utf-8");
        assert_eq!((text.as_ref(), label), ("A", "UTF-16LE"));
        let body = b"@charset \"utf-8\";.\x95\xbd\x98a{}";
        assert_eq!(
            decode(body, "text/css; charset=Shift_JIS").0,
            "@charset \"utf-8\";.平和{}"
        );
        assert_eq!(decode(b"@charset \"utf-16\";", "").1, "UTF-8");
        assert_eq!(decode(b"@charset \"Shift_JIS\";", "").1, "Shift_JIS");
        for invalid in [
            b" @charset \"utf-8\";".as_slice(),
            b"@charset 'utf-8';",
            b"@charset \"utf-8\"",
        ] {
            assert_eq!(decode(invalid, "").1, "windows-1252");
        }
        let too_late = format!("@charset \"{}utf-8\";", " ".repeat(1024));
        assert!(stylesheet_charset(too_late.as_bytes()).is_none());
    }

    #[test]
    fn xml_encoding_declaration_sets_resource_fallback() {
        let bytes = b"<?xml version='1.0' encoding = 'shift-JIS'?><html>\x95\xbd\x98a</html>";
        let doc = parse_xml_bytes(bytes, "application/xhtml+xml");
        assert_eq!(doc.source_encoding, Some("Shift_JIS"));
        assert!((0..doc.len())
            .any(|i| matches!(&doc.get(NodeId(i)).data,NodeData::Text(t) if t=="平和")));
        assert_eq!(
            parse_xml_bytes(bytes, "text/xml;charset=UTF-8").source_encoding,
            Some("UTF-8")
        );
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
