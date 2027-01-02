//! Hand-written HTML parsing (Phase 2): a tokenizer plus a forgiving tree builder that
//! populates an arena [`dom::Document`].
//!
//! This is intentionally a pragmatic subset of the HTML5 spec. We do not implement the full
//! adoption agency algorithm or `<table>`/`<select>` foster-parenting. We *do* implement a
//! small set of **insertion modes** so the final tree always has the
//! `Document → html → [head, body]` skeleton, exactly like a real browser: `document.body`
//! is never null on a real HTML page, even when the source omits `<html>`/`<head>`/`<body>`.
//!
//! ## Head vs body routing
//!
//! As tokens stream in we track an [`InsertMode`]:
//! `Initial → BeforeHtml → BeforeHead → InHead → InBody`. The first non-doctype/non-comment
//! token forces an `<html>` element (reusing an explicit `<html>` start tag if present), then
//! a `<head>`. Metadata start tags (`title`, `base`, `meta`, `link`, `style`, `script`,
//! `noscript`, `template`) stay in `<head>`; any *flow* content — a start tag that is not
//! metadata, or text with a non-whitespace character — implicitly closes `<head>`, opens
//! `<body>`, and switches to `InBody`. Once in body, everything (including late metadata and
//! content after `</body>`/`</html>`) is appended to the body subtree. Explicit
//! `<html>`/`<head>`/`<body>` tags are reused rather than duplicated.
//!
//! The goal is to produce a sensible tree for typical real-world pages and to *never panic*
//! on malformed input.

use dom::{Document, ElementData, NodeData, NodeId};

mod srcset;
pub use srcset::image_source;
pub mod xml;
pub use xml::parse_xml;

/// The SVG namespace URI (foreign content entered via an `<svg>` start tag).
const SVG_NS: &str = "http://www.w3.org/2000/svg";
/// The MathML namespace URI (foreign content entered via a `<math>` start tag).
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

// HTML §13.2.6.5. Only these start tags force the parser back out of
// foreign content. For example, an SVG <a> stays inside the graphic.
fn exits_foreign_content(tag: &str, attrs: &dom::AttrMap) -> bool {
    matches!(
        tag,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "strike"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    ) || (tag == "font"
        && ["color", "face", "size"]
            .iter()
            .any(|k| attrs.contains_key(*k)))
}

fn integration_point(el: &ElementData, child: &str) -> bool {
    match el.namespace.as_deref() {
        Some(SVG_NS) => matches!(el.tag.as_str(), "foreignobject" | "desc" | "title"),
        Some(MATHML_NS) => match el.tag.as_str() {
            "mi" | "mo" | "mn" | "ms" | "mtext" => !matches!(child, "mglyph" | "malignmark"),
            "annotation-xml" => {
                child == "svg"
                    || el.attrs.get("encoding").is_some_and(|v| {
                        v.eq_ignore_ascii_case("text/html")
                            || v.eq_ignore_ascii_case("application/xhtml+xml")
                    })
            }
            _ => false,
        },
        _ => false,
    }
}

/// DOM local name of a parser-created element. The tree builder uses folded
/// names for matching end tags and checking integration points. Expose HTML's
/// adjusted SVG names to DOM consumers without changing that internal key.
pub fn element_local_name(el: &ElementData) -> &str {
    if el.namespace.as_deref() != Some(SVG_NS) {
        return &el.tag;
    }
    match el.tag.as_str() {
        "altglyph" => "altGlyph",
        "altglyphdef" => "altGlyphDef",
        "altglyphitem" => "altGlyphItem",
        "animatecolor" => "animateColor",
        "animatemotion" => "animateMotion",
        "animatetransform" => "animateTransform",
        "clippath" => "clipPath",
        "feblend" => "feBlend",
        "fecolormatrix" => "feColorMatrix",
        "fecomponenttransfer" => "feComponentTransfer",
        "fecomposite" => "feComposite",
        "feconvolvematrix" => "feConvolveMatrix",
        "fediffuselighting" => "feDiffuseLighting",
        "fedisplacementmap" => "feDisplacementMap",
        "fedistantlight" => "feDistantLight",
        "fedropshadow" => "feDropShadow",
        "feflood" => "feFlood",
        "fefunca" => "feFuncA",
        "fefuncb" => "feFuncB",
        "fefuncg" => "feFuncG",
        "fefuncr" => "feFuncR",
        "fegaussianblur" => "feGaussianBlur",
        "feimage" => "feImage",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "femorphology" => "feMorphology",
        "feoffset" => "feOffset",
        "fepointlight" => "fePointLight",
        "fespecularlighting" => "feSpecularLighting",
        "fespotlight" => "feSpotLight",
        "fetile" => "feTile",
        "feturbulence" => "feTurbulence",
        "foreignobject" => "foreignObject",
        "glyphref" => "glyphRef",
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "textpath" => "textPath",
        tag => tag,
    }
}

/// The SVG foreign-content attribute case-adjustment table (HTML spec §13.2.6.5 "adjust SVG
/// attributes"). The HTML tokenizer lowercases all attribute names, but SVG defines many camelCase
/// attribute names (`attributeName`, `viewBox`, `gradientUnits`, …); inside SVG content the parser
/// restores the correct case so `getAttribute("viewBox")` and SVG presentation/SMIL attributes work.
/// Maps the lowercased name (as the tokenizer produces) to the correct camelCase name.
fn adjust_svg_attr_name(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "attributename" => "attributeName",
        "attributetype" => "attributeType",
        "basefrequency" => "baseFrequency",
        "baseprofile" => "baseProfile",
        "calcmode" => "calcMode",
        "clippathunits" => "clipPathUnits",
        "diffuseconstant" => "diffuseConstant",
        "edgemode" => "edgeMode",
        "filterunits" => "filterUnits",
        "glyphref" => "glyphRef",
        "gradienttransform" => "gradientTransform",
        "gradientunits" => "gradientUnits",
        "kernelmatrix" => "kernelMatrix",
        "kernelunitlength" => "kernelUnitLength",
        "keypoints" => "keyPoints",
        "keysplines" => "keySplines",
        "keytimes" => "keyTimes",
        "lengthadjust" => "lengthAdjust",
        "limitingconeangle" => "limitingConeAngle",
        "markerheight" => "markerHeight",
        "markerunits" => "markerUnits",
        "markerwidth" => "markerWidth",
        "maskcontentunits" => "maskContentUnits",
        "maskunits" => "maskUnits",
        "numoctaves" => "numOctaves",
        "pathlength" => "pathLength",
        "patterncontentunits" => "patternContentUnits",
        "patterntransform" => "patternTransform",
        "patternunits" => "patternUnits",
        "pointsatx" => "pointsAtX",
        "pointsaty" => "pointsAtY",
        "pointsatz" => "pointsAtZ",
        "preservealpha" => "preserveAlpha",
        "preserveaspectratio" => "preserveAspectRatio",
        "primitiveunits" => "primitiveUnits",
        "refx" => "refX",
        "refy" => "refY",
        "repeatcount" => "repeatCount",
        "repeatdur" => "repeatDur",
        "requiredextensions" => "requiredExtensions",
        "requiredfeatures" => "requiredFeatures",
        "specularconstant" => "specularConstant",
        "specularexponent" => "specularExponent",
        "spreadmethod" => "spreadMethod",
        "startoffset" => "startOffset",
        "stddeviation" => "stdDeviation",
        "stitchtiles" => "stitchTiles",
        "surfacescale" => "surfaceScale",
        "systemlanguage" => "systemLanguage",
        "tablevalues" => "tableValues",
        "targetx" => "targetX",
        "targety" => "targetY",
        "textlength" => "textLength",
        "viewbox" => "viewBox",
        "viewtarget" => "viewTarget",
        "xchannelselector" => "xChannelSelector",
        "ychannelselector" => "yChannelSelector",
        "zoomandpan" => "zoomAndPan",
        _ => return None,
    })
}

/// Elements that never have children and need no end tag.
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "frame", "hr", "img", "input", "link", "meta", "param",
    "source", "track", "wbr",
];

/// Elements whose content is raw text (not parsed as HTML): markup inside is literal
/// text until the matching end tag. `noscript` counts because this engine always runs
/// scripts (the spec only parses `<noscript>` children when scripting is disabled).
/// `plaintext` is handled separately — it has no end tag.
const RAWTEXT_ELEMENTS: &[&str] = &[
    "script", "style", "xmp", "iframe", "noembed", "noframes", "noscript",
];

/// Elements whose content is RCDATA: like raw text but character references are decoded.
const RCDATA_ELEMENTS: &[&str] = &["title", "textarea"];

/// "Metadata content" start tags that belong in `<head>` when they appear before any flow
/// content. Anything not in this set is treated as flow content and opens `<body>`.
const METADATA_ELEMENTS: &[&str] = &[
    "base", "basefont", "bgsound", "link", "meta", "noscript", "script", "style", "template",
    "title",
];

/// Whether an HTML local name is a void element in HTML and XML serialization.
pub fn is_void(tag: &str) -> bool {
    VOID_ELEMENTS.contains(&tag)
}

fn is_rawtext(tag: &str) -> bool {
    RAWTEXT_ELEMENTS.contains(&tag)
}

fn is_rcdata(tag: &str) -> bool {
    RCDATA_ELEMENTS.contains(&tag)
}

fn is_metadata(tag: &str) -> bool {
    METADATA_ELEMENTS.contains(&tag)
}

/// Where the tree builder currently is in the implied `html > head, body` skeleton. We only
/// model the handful of modes needed to route head vs body correctly; everything inside
/// `<body>` uses the lenient stack-based builder (mode stays [`InsertMode::InBody`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum InsertMode {
    /// Nothing inserted yet (doctype/comments/whitespace allowed).
    Initial,
    /// `<html>` not yet open.
    BeforeHtml,
    /// `<html>` open, `<head>` not yet open.
    BeforeHead,
    /// `<head>` open and current; metadata goes here, flow content closes it.
    InHead,
    /// `<body>` open and current (or we are otherwise placing flow content).
    InBody,
}

/// Parse an HTML string into a [`dom::Document`].
pub fn parse(html: &str) -> Document {
    // The input is already validated UTF-8. Streaming callers use the same parser
    // after assembling and decoding their chunks.
    Parser::new(html).run()
}

/// Return a boundary after a complete top-level element or comment. Keep
/// unfinished tokens, text references and open subtrees for the next write.
/// Using the tree builder avoids treating delimiters inside attributes, raw
/// text or nested elements as independent fragments.
pub fn complete_fragment_prefix(html: &str, context: &str) -> (usize, bool) {
    if is_rawtext(context) || is_rcdata(context) || context == "plaintext" || !html.contains('>') {
        return (0, false);
    }
    let mut parser = Parser::new(html);
    parser.ensure_body();
    parser.context = Some(context);
    parser.doc.quirks_mode = false;
    let mut complete = 0;
    let mut open = false;
    let mut count = parser.doc.len();
    parser.consume_tokens(|p, start| {
        // A complete start tag can be published before its children arrive.
        // Do not expose a truncated attribute, comment or raw-text token.
        let token = &p.input[start..p.pos];
        open = p.current_parent().0 >= count
            && token.starts_with(b"<")
            && token.ends_with(b">")
            && !is_rawtext(p.tag_of(p.current_parent()))
            && !is_rcdata(p.tag_of(p.current_parent()));
        count = p.doc.len();
        if Some(p.current_parent()) != p.body || !p.pending_formatting.is_empty() {
            return;
        }
        if (token.starts_with(b"</") && token.ends_with(b">"))
            || (token.starts_with(b"<!--") && token.ends_with(b"-->"))
        {
            complete = p.pos;
        }
    });
    (complete, open && complete == 0)
}

/// Parse into a disposable arena with the receiving element as the context.
/// Keep the synthetic document skeleton separate from the fragment contents.
/// If table wrappers will be replaced by their children, there is no table
/// insertion anchor for fostered content. Append it in token order instead.
pub fn parse_fragment(html: &str, context: &str, unwrap_tables: bool) -> Document {
    let mut parser = Parser::new(html);
    parser.ensure_body();
    parser.doc.quirks_mode = false;
    parser.context = Some(context);
    parser.unwrap_tables = unwrap_tables;
    if is_rawtext(context) || context == "plaintext" {
        parser.text_buf.push_str(html);
        parser.pos = html.len();
    } else if is_rcdata(context) {
        while parser.pos < html.len() {
            parser.consume_text_until_lt();
            if parser.pos < html.len() {
                parser.text_buf.push('<');
                parser.pos += 1;
            }
        }
    }
    parser.run()
}

mod decoding;
mod entities;
pub use decoding::{
    decode_stylesheet, encoding_name, parse_bytes, parse_frame_bytes, parse_xml_bytes,
};

/// Retain original bytes until the response headers and encoding declaration are available.
/// A snapshot can end inside a multibyte character without affecting the final parse.
#[derive(Default)]
pub struct StreamParser {
    bytes: Vec<u8>,
}

impl StreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn snapshot(&self) -> Document {
        decoding::parse_bytes(&self.bytes, "")
    }

    pub fn finish(self) -> Document {
        self.finish_with_content_type("")
    }

    pub fn finish_with_content_type(self, content_type: &str) -> Document {
        decoding::parse_bytes(&self.bytes, content_type)
    }
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
    doc: Document,
    /// Stack of currently-open element nodes. The document root is the implicit bottom.
    open: Vec<NodeId>,
    /// Accumulated text characters, flushed to a text node when the next tag begins.
    text_buf: String,
    /// Current insertion mode (drives the implied `html > head, body` skeleton).
    mode: InsertMode,
    /// The `<html>` element once created.
    html: Option<NodeId>,
    /// The `<head>` element once created.
    head: Option<NodeId>,
    /// The `<body>` element once created.
    body: Option<NodeId>,
    context: Option<&'a str>,
    unwrap_tables: bool,
    pending_formatting: Vec<ElementData>,
}

impl<'a> Parser<'a> {
    fn new(html: &'a str) -> Self {
        let mut doc = Document::new();
        doc.quirks_mode = true;
        Parser {
            input: html.as_bytes(),
            pos: 0,
            doc,
            open: Vec::new(),
            text_buf: String::new(),
            mode: InsertMode::Initial,
            html: None,
            head: None,
            body: None,
            context: None,
            unwrap_tables: false,
            pending_formatting: Vec::new(),
        }
    }

    /// The element we should append new nodes to: the top of the open stack, or the
    /// document root if nothing is open.
    fn current_parent(&self) -> NodeId {
        *self.open.last().unwrap_or(&self.doc.root())
    }

    /// The lowercased tag name of an open element (empty for non-elements).
    fn tag_of(&self, id: NodeId) -> &str {
        match &self.doc.get(id).data {
            NodeData::Element(e) => &e.tag,
            _ => "",
        }
    }

    /// Close an open `<p>` (pop the stack down to and including it) if one is in button scope.
    fn close_p_in_button_scope(&mut self) {
        const STOP: &[&str] = &[
            "button", "applet", "object", "marquee", "td", "th", "caption", "html", "table",
            "template",
        ];
        for i in (0..self.open.len()).rev() {
            let name = self.tag_of(self.open[i]);
            if name == "p" {
                self.open.truncate(i);
                return;
            }
            if STOP.contains(&name) {
                return;
            }
        }
    }

    /// Pop the open stack down to and including the nearest of `targets`, stopping at a `stops` boundary.
    fn close_to(&mut self, targets: &[&str], stops: &[&str]) {
        for i in (0..self.open.len()).rev() {
            let name = self.tag_of(self.open[i]);
            if targets.contains(&name) {
                self.open.truncate(i);
                return;
            }
            if stops.contains(&name) {
                return;
            }
        }
    }

    // ---- implied skeleton (html > head, body) ----

    /// Ensure an `<html>` element exists under the document root and is on the open stack.
    /// Reuses `attrs` only when synthesizing (an explicit `<html>` start tag is handled in
    /// `parse_start_tag`, which calls this then merges its attributes).
    fn ensure_html(&mut self) -> NodeId {
        if let Some(html) = self.html {
            return html;
        }
        let root = self.doc.root();
        let html = self.doc.append_child(
            root,
            NodeData::Element(ElementData {
                value: None,
                tag: "html".into(),
                attrs: Default::default(),
                namespace: None,
            }),
        );
        self.html = Some(html);
        self.open.push(html);
        if self.mode == InsertMode::Initial || self.mode == InsertMode::BeforeHtml {
            self.mode = InsertMode::BeforeHead;
        }
        html
    }

    /// Ensure a `<head>` element exists under `<html>` and is current (mode `InHead`).
    fn ensure_head(&mut self) -> NodeId {
        if let Some(head) = self.head {
            return head;
        }
        let html = self.ensure_html();
        let head = self.doc.append_child(
            html,
            NodeData::Element(ElementData {
                value: None,
                tag: "head".into(),
                attrs: Default::default(),
                namespace: None,
            }),
        );
        self.head = Some(head);
        self.open.push(head);
        self.mode = InsertMode::InHead;
        head
    }

    /// Pop the `<head>` (and anything above it) off the open stack, leaving `<html>` current.
    fn pop_head(&mut self) {
        if let Some(head) = self.head {
            if let Some(idx) = self.open.iter().rposition(|&id| id == head) {
                self.open.truncate(idx);
            }
        }
    }

    /// Ensure a `<body>` element exists under `<html>` and is current (mode `InBody`). Closes
    /// an open `<head>` first. Idempotent once body exists.
    fn ensure_body(&mut self) -> NodeId {
        if let Some(body) = self.body {
            return body;
        }
        // Make sure head exists (even if empty) so head precedes body in document order.
        let html = self.ensure_html();
        if self.head.is_none() {
            let head = self.doc.append_child(
                html,
                NodeData::Element(ElementData {
                    value: None,
                    tag: "head".into(),
                    attrs: Default::default(),
                    namespace: None,
                }),
            );
            self.head = Some(head);
        }
        self.pop_head();
        let body = self.doc.append_child(
            html,
            NodeData::Element(ElementData {
                value: None,
                tag: "body".into(),
                attrs: Default::default(),
                namespace: None,
            }),
        );
        self.body = Some(body);
        self.open.push(body);
        self.mode = InsertMode::InBody;
        body
    }

    fn consume_tokens(&mut self, mut consumed: impl FnMut(&Self, usize)) {
        while self.pos < self.input.len() {
            let start = self.pos;
            let c = self.input[self.pos];
            if c == b'<' {
                // Possible tag/comment/doctype. Peek ahead.
                if self.starts_with("<!--") {
                    self.flush_text();
                    self.parse_comment();
                } else if self.starts_with_ci("<!doctype") {
                    self.flush_text();
                    self.parse_doctype();
                } else if self.peek_at(1).map(is_tag_name_start).unwrap_or(false) {
                    self.flush_text();
                    self.parse_start_tag();
                } else if self.peek_at(1) == Some(b'/') {
                    self.flush_text();
                    self.parse_end_tag();
                } else if self.peek_at(1) == Some(b'!') || self.peek_at(1) == Some(b'?') {
                    self.flush_text();
                    let instruction = self.peek_at(1) == Some(b'?');
                    self.pos += if instruction { 1 } else { 2 };
                    let start = self.pos;
                    self.consume_until_byte(b'>');
                    let content = String::from_utf8_lossy(&self.input[start..self.pos])
                        .replace('\0', "\u{fffd}");
                    // Unknown declarations and invalid targets are bogus comments.
                    // Preserve the initial '?' for template marker comments.
                    let node = if instruction {
                        match processing_instruction(&content[1..]) {
                            Some(_) if self.pos == self.input.len() => break,
                            Some(pi) => NodeData::ProcessingInstruction(pi),
                            None if content == "?" && self.pos == self.input.len() => break,
                            None => NodeData::Comment(content),
                        }
                    } else {
                        NodeData::Comment(content)
                    };
                    self.doc.append_child(self.current_parent(), node);
                    self.consume_byte(); // the '>'
                } else {
                    // A stray '<' that doesn't begin a markup construct: literal text.
                    self.text_buf.push('<');
                    self.pos += 1;
                }
            } else {
                // Text. Accumulate decoded characters until the next '<'.
                self.consume_text_until_lt();
            }
            consumed(self, start);
        }
    }

    fn run(mut self) -> Document {
        self.consume_tokens(|_, _| {});
        self.flush_text();
        // Guarantee the full skeleton even for empty / comment-only / head-only input so
        // `document.body` is never null. `ensure_body` synthesizes head (if missing) then body.
        self.ensure_body();
        self.doc
    }

    // ---- low-level cursor helpers ----

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.input.get(self.pos + offset).copied()
    }

    fn consume_byte(&mut self) {
        if self.pos < self.input.len() {
            self.pos += 1;
        }
    }

    fn starts_with(&self, s: &str) -> bool {
        self.input[self.pos..].starts_with(s.as_bytes())
    }

    /// Case-insensitive `starts_with` for ASCII.
    fn starts_with_ci(&self, s: &str) -> bool {
        let bytes = s.as_bytes();
        if self.pos + bytes.len() > self.input.len() {
            return false;
        }
        self.input[self.pos..self.pos + bytes.len()]
            .iter()
            .zip(bytes)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }

    fn consume_until_byte(&mut self, byte: u8) {
        while let Some(c) = self.peek_at(0) {
            if c == byte {
                break;
            }
            self.pos += 1;
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(c) = self.peek_at(0) {
            if c.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    // ---- text ----

    /// Consume a run of text (not raw text), decoding character references, until the next
    /// `<` or end of input.
    fn consume_text_until_lt(&mut self) {
        while let Some(c) = self.peek_at(0) {
            if c == b'<' {
                break;
            }
            if c == b'&' {
                self.consume_entity_into_text();
            } else {
                // Both delimiters are ASCII, so a complete run ends on a UTF-8 boundary.
                let start = self.pos;
                while self.pos < self.input.len() && !matches!(self.input[self.pos], b'<' | b'&') {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.input[start..self.pos]).unwrap_or("");
                self.text_buf.push_str(s);
            }
        }
    }

    /// Decode a character reference starting at the current `&` into `text_buf`. On any
    /// malformed reference, the literal `&` (and consumed chars) pass through.
    fn consume_entity_into_text(&mut self) {
        let decoded = self.read_entity(false);
        self.text_buf.push_str(&decoded);
    }

    /// Read a character reference at the cursor (which is on `&`). Advances the cursor and
    /// returns the decoded string, or the literal text if it is not a valid reference.
    fn read_entity(&mut self, in_attribute: bool) -> String {
        debug_assert_eq!(self.peek_at(0), Some(b'&'));
        let amp_start = self.pos;
        self.pos += 1; // consume '&'

        if self.peek_at(0) == Some(b'#') {
            self.pos += 1; // consume '#'
            let hex = matches!(self.peek_at(0), Some(b'x') | Some(b'X'));
            if hex {
                self.pos += 1;
            }
            let digits_start = self.pos;
            while let Some(c) = self.peek_at(0) {
                let ok = if hex {
                    c.is_ascii_hexdigit()
                } else {
                    c.is_ascii_digit()
                };
                if ok {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == digits_start {
                // No digits: not a valid numeric reference.
                return self.literal_from(amp_start);
            }
            let digits = std::str::from_utf8(&self.input[digits_start..self.pos]).unwrap_or("");
            let code = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok();
            // Optional trailing semicolon.
            if self.peek_at(0) == Some(b';') {
                self.pos += 1;
            }
            return match code {
                Some(n) => decode_numeric_reference(n).to_string(),
                None => '\u{FFFD}'.to_string(),
            };
        }

        if let Some((len, replacement)) = entities::lookup(&self.input[self.pos..], in_attribute) {
            self.pos += len;
            replacement.to_owned()
        } else {
            self.literal_from(amp_start)
        }
    }

    /// Return the literal input bytes from `start` to the current cursor as a string.
    fn literal_from(&self, start: usize) -> String {
        std::str::from_utf8(&self.input[start..self.pos])
            .unwrap_or("")
            .to_string()
    }

    /// Foster fragment content and misplaced document line breaks before the nearest table.
    /// Leave the open-element stack intact so children follow their foster parent.
    fn fragment_insert(&mut self, data: NodeData, foster: bool) -> NodeId {
        let parent = self.current_parent();
        let line_break =
            matches!(&data, NodeData::Element(e) if e.tag=="br" && e.namespace.is_none());
        if (self.context.is_some() || line_break)
            && foster
            && matches!(
                self.tag_of(parent),
                "table" | "tr" | "thead" | "tbody" | "tfoot"
            )
        {
            for &id in self.open.iter().rev() {
                match self.tag_of(id) {
                    "template" => break,
                    "table" => {
                        if self.unwrap_tables {
                            return self.doc.append_child(id, data);
                        }
                        if let Some(dst) = self.doc.get(id).parent {
                            let node = self.doc.alloc(data, Some(dst));
                            let children = &mut self.doc.get_mut(dst).children;
                            let at = children
                                .iter()
                                .rposition(|&n| n == id)
                                .unwrap_or(children.len());
                            children.insert(at, node);
                            return node;
                        }
                        break;
                    }
                    _ => (),
                }
            }
        }
        self.doc.append_child(parent, data)
    }

    fn fragment_table_start(&mut self, tag: &str) {
        if !matches!(tag, "td" | "th" | "tr" | "col") {
            return;
        }
        let Some(context) = self.context else { return };
        let mut name = context;
        for (index, &id) in self.open.iter().enumerate().rev() {
            match self.tag_of(id) {
                "template" | "td" | "th" => return,
                "tr" | "thead" | "tbody" | "tfoot" | "table" | "colgroup" => {
                    name = match self.tag_of(id) {
                        "table" => "table",
                        "tr" => "tr",
                        "colgroup" => "colgroup",
                        _ => "tbody",
                    };
                    self.open.truncate(index + 1);
                    break;
                }
                _ => (),
            }
        }
        let row =
            matches!(name, "table" | "tbody" | "thead" | "tfoot") && matches!(tag, "td" | "th");
        if name == "table" {
            let group = self.doc.append_element(
                self.current_parent(),
                if tag == "col" { "colgroup" } else { "tbody" },
            );
            self.open.push(group);
        }
        if row {
            let tr = self.doc.append_element(self.current_parent(), "tr");
            self.open.push(tr);
        }
    }

    fn reconstruct_formatting(&mut self) {
        for el in std::mem::take(&mut self.pending_formatting) {
            let id = self.fragment_insert(NodeData::Element(el), true);
            self.open.push(id);
        }
    }

    fn flush_text(&mut self) {
        if self.text_buf.is_empty() {
            return;
        }
        // Before we're in body, only non-whitespace text that would land directly under a
        // skeleton container (root / html / head) counts as flow content: it implicitly closes
        // `<head>` and opens `<body>`. Text inside an open element (e.g. `<title>`) just appends
        // there. Pure inter-element whitespace before body is dropped (matching browsers — it
        // would otherwise become stray text under root/head).
        if self.mode != InsertMode::InBody {
            let parent = self.current_parent();
            let in_container =
                Some(parent) == self.html || Some(parent) == self.head || parent == self.doc.root();
            if in_container {
                if self.text_buf.trim().is_empty() {
                    self.text_buf.clear();
                    return;
                }
                self.ensure_body();
            }
        }
        self.reconstruct_formatting();
        let text = std::mem::take(&mut self.text_buf);
        let foster = !text.trim().is_empty();
        self.fragment_insert(NodeData::Text(text), foster);
    }

    // ---- comments / doctype ----

    fn parse_comment(&mut self) {
        // cursor on "<!--"
        self.pos += 4;
        let start = self.pos;
        let end = loop {
            if self.pos >= self.input.len() {
                break self.input.len();
            }
            if self.input[self.pos..].starts_with(b"-->") {
                break self.pos;
            }
            self.pos += 1;
        };
        let content = std::str::from_utf8(&self.input[start..end])
            .unwrap_or("")
            .to_string();
        if self.pos < self.input.len() {
            self.pos += 3; // consume "-->"
        }
        let parent = self.current_parent();
        self.doc.append_child(parent, NodeData::Comment(content));
    }

    // Unlike attributes, doctype identifiers do not expand character references.
    fn doctype_identifier(&mut self) -> Option<String> {
        self.skip_whitespace();
        let quote = self.peek_at(0)?;
        if !matches!(quote, b'\'' | b'"') {
            return None;
        }
        self.consume_byte();
        let start = self.pos;
        while let Some(c) = self.peek_at(0) {
            if c == quote {
                let id = String::from_utf8_lossy(&self.input[start..self.pos]).into_owned();
                self.consume_byte();
                return Some(id);
            }
            if c == b'>' {
                break;
            }
            self.consume_byte();
        }
        None
    }

    fn parse_doctype(&mut self) {
        self.pos += "<!doctype".len();
        self.skip_whitespace();
        let start = self.pos;
        while self.pos < self.input.len() {
            let b = self.input[self.pos];
            if b == b'>' || b.is_ascii_whitespace() {
                break;
            }
            self.pos += 1;
        }
        let name = std::str::from_utf8(&self.input[start..self.pos])
            .unwrap_or("")
            .to_ascii_lowercase();
        self.skip_whitespace();
        let mut public_id = String::new();
        let mut system_id = None;
        let mut malformed = false;
        if self.starts_with_ci("public") {
            self.pos += 6;
            if let Some(id) = self.doctype_identifier() {
                public_id = id;
                self.skip_whitespace();
                if self.peek_at(0) != Some(b'>') {
                    system_id = self.doctype_identifier();
                    malformed = system_id.is_none();
                }
            } else {
                malformed = true;
            }
        } else if self.starts_with_ci("system") {
            self.pos += 6;
            system_id = self.doctype_identifier();
            malformed = system_id.is_none();
        } else if self.peek_at(0) != Some(b'>') {
            malformed = true;
        }
        self.consume_until_byte(b'>');
        malformed |= self.peek_at(0).is_none();
        self.consume_byte();
        // A doctype is only inserted before the root element (Initial insertion mode). Append it to
        // the document root so `document.doctype` reflects it.
        if self.mode != InsertMode::Initial {
            return;
        }
        self.mode = InsertMode::BeforeHtml;
        let public = public_id.to_ascii_lowercase();
        self.doc.quirks_mode = malformed
            || name != "html"
            || public.starts_with("-//w3c//dtd html 3.")
            || public.starts_with("-//w3c//dtd html 4.0 transitional//")
            || public.starts_with("-//w3c//dtd html 4.0 frameset//")
            || (system_id.is_none()
                && (public.starts_with("-//w3c//dtd html 4.01 transitional//")
                    || public.starts_with("-//w3c//dtd html 4.01 frameset//")));
        let root = self.doc.root();
        self.doc.append_child(
            root,
            NodeData::DocumentType(dom::DoctypeData {
                name,
                public_id,
                system_id: system_id.unwrap_or_default(),
            }),
        );
    }

    // ---- tags ----

    fn parse_start_tag(&mut self) {
        // cursor on '<'
        self.pos += 1;
        let mut tag = self.read_tag_name();
        if tag.is_empty() {
            // Shouldn't happen given the caller's check, but be defensive.
            return;
        }
        let mut attrs: dom::AttrMap = dom::AttrMap::new();
        let mut self_closing = false;

        loop {
            self.skip_whitespace();
            match self.peek_at(0) {
                None if self.context.is_some() => return,
                None => break,
                Some(b'>') => {
                    self.pos += 1;
                    break;
                }
                Some(b'/') => {
                    self.pos += 1;
                    if self.peek_at(0) == Some(b'>') {
                        self_closing = true;
                        self.pos += 1;
                        break;
                    }
                    // stray '/', keep going
                }
                _ => {
                    let (name, value) = self.read_attribute();
                    if !name.is_empty() {
                        attrs.entry(name).or_insert(value);
                    } else {
                        // No progress would loop forever; force advance.
                        self.consume_byte();
                    }
                }
            }
        }

        // Reprocess an HTML breakout tag at the nearest HTML ancestor
        // or integration point, before applying HTML implied end tags.
        if exits_foreign_content(&tag, &attrs) {
            while let Some(&id) = self.open.last() {
                let NodeData::Element(el) = &self.doc.get(id).data else {
                    break;
                };
                if el.namespace.is_none() || integration_point(el, &tag) {
                    break;
                }
                self.open.pop();
            }
        }

        // ---- skeleton handling: html / head / body and head-vs-body routing ----
        // The `<html>`, `<head>`, `<body>` tags reuse the implied elements rather than creating
        // duplicates; their attributes are merged onto the existing element.
        match tag.as_str() {
            "html" => {
                let html = self.ensure_html();
                self.merge_attrs(html, attrs);
                return;
            }
            "head" => {
                // An explicit <head>: ensure it (creating html first), make it current.
                let head = self.ensure_head();
                self.merge_attrs(head, attrs);
                return;
            }
            // A top-level frameset occupies the document's body slot. Nested
            // framesets go through the ordinary element insertion path.
            "frameset"
                if self.body.is_none()
                    && !self.open.iter().any(|&id| self.tag_of(id) == "template") =>
            {
                let body = self.ensure_body();
                if let NodeData::Element(el) = &mut self.doc.get_mut(body).data {
                    el.tag = tag;
                    el.attrs = attrs;
                }
                return;
            }
            "body" => {
                let body = self.ensure_body();
                self.merge_attrs(body, attrs);
                return;
            }
            _ => {}
        }

        // Decide the destination based on the current mode and whether this is metadata.
        // Children of <template> are its inert contents, so keep inserting under the template
        // instead of letting a flow child implicitly close <head> and open <body>.
        let in_template = self.mode != InsertMode::InBody
            && self.open.iter().any(|&id| self.tag_of(id) == "template");
        if !in_template {
            match self.mode {
                InsertMode::Initial | InsertMode::BeforeHtml | InsertMode::BeforeHead => {
                    if is_metadata(&tag) {
                        self.ensure_head();
                    } else {
                        self.ensure_body();
                    }
                }
                InsertMode::InHead => {
                    if !is_metadata(&tag) {
                        // First flow content: implicitly close head, open body.
                        self.ensure_body();
                    }
                    // Metadata stays in head (current parent is head).
                }
                InsertMode::InBody => {}
            }
        }

        // "In body" auto-closing: certain start tags implicitly close an open `<p>`, list item, or
        // heading before being inserted (so e.g. `<p>a<p>b` and `<li>a<li>b` become siblings).
        let lt = tag.as_str();
        match lt {
            // A table start tag only implies </p> outside quirks mode.
            "table" if self.doc.quirks_mode => {}
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog"
            | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header"
            | "hgroup" | "main" | "menu" | "nav" | "ol" | "p" | "section" | "summary" | "ul"
            | "pre" | "listing" | "hr" | "table" | "xmp" | "plaintext" | "h1" | "h2" | "h3"
            | "h4" | "h5" | "h6" => {
                self.close_p_in_button_scope();
                if matches!(lt, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
                    && matches!(
                        self.open.last().map(|&n| self.tag_of(n)),
                        Some("h1") | Some("h2") | Some("h3") | Some("h4") | Some("h5") | Some("h6")
                    )
                {
                    self.open.pop();
                }
            }
            "li" => {
                self.close_to(
                    &["li"],
                    &[
                        "ul", "ol", "menu", "dir", "table", "template", "html", "body", "caption",
                        "td", "th",
                    ],
                );
                self.close_p_in_button_scope();
            }
            "dd" | "dt" => {
                self.close_to(
                    &["dd", "dt"],
                    &["dl", "template", "html", "body", "caption", "td", "th"],
                );
                self.close_p_in_button_scope();
            }
            // A caption starts in the table itself, including after an
            // implied tbody whose end tag was omitted.
            "caption" => self.close_to(
                &["thead", "tbody", "tfoot", "caption"],
                &["table", "template", "html"],
            ),
            // A new row group ends any current cell, row and row group.
            // The nearest table bounds this operation even inside a cell.
            "thead" | "tbody" | "tfoot" => {
                self.close_to(&["thead", "tbody", "tfoot"], &["table", "template", "html"])
            }
            // Cell and row end tags are optional. Stop at the current table
            // so starting a nested row cannot close its enclosing cell.
            "td" | "th" => self.close_to(
                &["td", "th"],
                &["tr", "thead", "tbody", "tfoot", "table", "template", "html"],
            ),
            "tr" => {
                self.close_to(
                    &["tr"],
                    &["thead", "tbody", "tfoot", "table", "template", "html"],
                );
                // Clear stray wrappers between rows back to the nearest table
                // or row group. Never cross a template or an inner table.
                for i in (0..self.open.len()).rev() {
                    match self.tag_of(self.open[i]) {
                        "thead" | "tbody" | "tfoot" | "table" => {
                            self.open.truncate(i + 1);
                            break;
                        }
                        "template" | "html" => break,
                        _ => {}
                    }
                }
            }
            "option" | "optgroup" => {
                if self.open.last().map(|&n| self.tag_of(n)) == Some("option") {
                    self.open.pop();
                }
                if lt == "optgroup" && self.open.last().map(|&n| self.tag_of(n)) == Some("optgroup")
                {
                    self.open.pop();
                }
            }
            _ => {}
        }

        if tag == "br" {
            self.reconstruct_formatting();
        }
        // In the column-group insertion mode, table content other
        // than a column implicitly closes the current column group.
        if matches!(
            tag.as_str(),
            "caption" | "colgroup" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th"
        ) && self.tag_of(self.current_parent()) == "colgroup"
        {
            self.open.pop();
        }
        self.fragment_table_start(&tag);
        if matches!(tag.as_str(), "tr" | "td" | "th")
            && self.tag_of(self.current_parent()) == "table"
        {
            let group = self.doc.append_element(self.current_parent(), "tbody");
            self.open.push(group);
        }
        // A cell directly in a table or row group implies a new row.
        if matches!(tag.as_str(), "td" | "th")
            && matches!(
                self.tag_of(self.current_parent()),
                "table" | "tbody" | "thead" | "tfoot"
            )
        {
            let row = self.doc.append_element(self.current_parent(), "tr");
            self.open.push(row);
        }
        let parent = self.current_parent();
        let namespace = match &self.doc.get(parent).data {
            NodeData::Element(el) if el.namespace.is_some() && !integration_point(el, &tag) => {
                el.namespace.clone()
            }
            _ if tag == "svg" => Some(SVG_NS.to_string()),
            _ if tag == "math" => Some(MATHML_NS.to_string()),
            _ => None,
        };
        // HTML reprocesses the legacy <image> start tag as the void <img>.
        // Resolve the namespace first so SVG images keep their own semantics.
        if namespace.is_none() && tag == "image" {
            tag = "img".into();
        }
        // Inside SVG content, restore the camelCase of SVG's adjusted attribute names (the tokenizer
        // lowercases them). Rebuild the map preserving insertion order; later duplicates keep the
        // first-wins behavior of the original map.
        let attrs = if namespace.as_deref() == Some(SVG_NS) {
            let mut adjusted: dom::AttrMap = dom::AttrMap::new();
            for (k, v) in attrs {
                match adjust_svg_attr_name(&k) {
                    Some(camel) => {
                        adjusted.entry(camel.to_string()).or_insert(v);
                    }
                    None => {
                        adjusted.entry(k).or_insert(v);
                    }
                }
            }
            adjusted
        } else {
            attrs
        };

        let is_foreign = namespace.is_some();
        let foster = !matches!(
            tag.as_str(),
            "caption"
                | "col"
                | "colgroup"
                | "tbody"
                | "thead"
                | "tfoot"
                | "tr"
                | "td"
                | "th"
                | "script"
                | "style"
                | "template"
        ) && !(tag == "input"
            && attrs
                .get("type")
                .is_some_and(|v| v.eq_ignore_ascii_case("hidden")));
        let node = self.fragment_insert(
            NodeData::Element(ElementData {
                value: None,
                tag: tag.clone(),
                attrs,
                namespace,
            }),
            foster,
        );

        if is_void(&tag) || (self_closing && is_foreign) {
            // Void elements never open a scope. The self-closing flag is honored only in
            // foreign content (SVG/MathML); on an HTML element it's a parse error and is
            // ignored, so `<div/>x` keeps `x` inside the div and `<script/>` still enters
            // raw text until `</script>`.
            return;
        }

        if tag == "plaintext" {
            // The PLAINTEXT state has no end tag: everything left is literal text.
            self.open.push(node);
            let text = std::str::from_utf8(&self.input[self.pos..])
                .unwrap_or("")
                .to_string();
            self.pos = self.input.len();
            if !text.is_empty() {
                self.doc.append_child(node, NodeData::Text(text));
            }
            return;
        }

        if is_rawtext(&tag) || (!is_foreign && is_rcdata(&tag)) {
            // `<textarea>` additionally discards one newline immediately after its start
            // tag (the source-formatting LF, shared with pre/listing below).
            if tag == "textarea" && self.peek_at(0) == Some(b'\n') {
                self.pos += 1;
            }
            // Text-only element: consume everything up to the matching end tag as one
            // text node and do not push onto the open stack.
            self.consume_text_only(&tag, node, is_rcdata(&tag));
            return;
        }

        // A newline immediately after `<pre>`/`<listing>` is a source-formatting
        // artifact, not content — skip it.
        if matches!(tag.as_str(), "pre" | "listing") && self.peek_at(0) == Some(b'\n') {
            self.pos += 1;
        }

        self.open.push(node);
    }

    /// Merge `attrs` onto an existing element, keeping already-present attributes (first wins,
    /// matching how duplicate `<html>`/`<body>` start tags behave).
    fn merge_attrs(&mut self, node: NodeId, attrs: dom::AttrMap) {
        if attrs.is_empty() {
            return;
        }
        // Structural elements can be allocated before their start tag.
        let current = self.doc.get_mut(node);
        if current.is_value.is_none() {
            current.is_value = attrs.get("is").map(|v| v.as_str().into());
        }
        if let NodeData::Element(e) = &mut current.data {
            for (k, v) in attrs {
                e.attrs.entry(k).or_insert(v);
            }
        }
    }

    /// Consume text-only content — raw text (`script`/`style`/`xmp`/`iframe`/`noembed`/
    /// `noframes`/`noscript`) or RCDATA (`title`/`textarea`) — up to the *appropriate* end
    /// tag, appending it as a single text child of `node`. RCDATA additionally decodes
    /// character references; raw text passes `&` through literally.
    fn consume_text_only(&mut self, tag: &str, node: NodeId, rcdata: bool) {
        let close = format!("</{tag}");
        let mut content = String::new();
        // `seg` bounds the pending run of verbatim bytes between decoded references.
        let mut seg = self.pos;
        while self.pos < self.input.len() {
            if self.at_appropriate_end_tag(&close) {
                break;
            }
            if rcdata && self.peek_at(0) == Some(b'&') {
                content.push_str(std::str::from_utf8(&self.input[seg..self.pos]).unwrap_or(""));
                let decoded = self.read_entity(false);
                content.push_str(&decoded);
                seg = self.pos;
            } else {
                self.pos += 1;
            }
        }
        content.push_str(std::str::from_utf8(&self.input[seg..self.pos]).unwrap_or(""));
        if !content.is_empty() {
            self.doc.append_child(node, NodeData::Text(content));
        }
        // Consume the end tag if present.
        if self.pos < self.input.len() {
            // skip "</tag" then up to and including '>'
            self.pos += close.len();
            self.consume_until_byte(b'>');
            self.consume_byte();
        }
    }

    /// True at an "appropriate end tag" for a text-only element: `</tag` (ASCII
    /// case-insensitive) followed by whitespace, `/`, or `>`. A partial `</tag` at EOF or
    /// a name mismatch like `</titlex` is content, not a closer.
    fn at_appropriate_end_tag(&self, close: &str) -> bool {
        self.starts_with_ci(close)
            && matches!(
                self.input.get(self.pos + close.len()),
                Some(b) if b.is_ascii_whitespace() || *b == b'/' || *b == b'>'
            )
    }

    /// Handle a misnested formatting end tag across a block. Move the block
    /// after the formatting element and wrap its existing contents in a clone.
    /// Formatting inside that block resumes on the next run of inline content.
    fn adopt_block(&mut self, idx: usize) -> bool {
        let Some(&child) = self.open.get(idx + 1) else {
            return false;
        };
        let formatting = self.open[idx];
        let direct = matches!(self.tag_of(child), "p" | "center" | "div" | "blockquote");
        let block_idx = if direct { idx + 1 } else { self.open.len() - 1 };
        let block = self.open[block_idx];
        let trailing = &self.open[block_idx + 1..];
        if !trailing.iter().all(|&id| {
            matches!(&self.doc.get(id).data,
            NodeData::Element(el) if is_formatting(el))
        }) {
            return false;
        }
        // In fragments a special block can be separated from the formatting
        // element by inline wrappers. Keep those wrappers in their old parent.
        if !direct
            && (self.context.is_none()
                || !matches!(
                    self.tag_of(block),
                    "p" | "article" | "aside" | "div" | "section" | "nav" | "main" | "blockquote"
                )
                || self.open[idx + 1..self.open.len() - 1].iter().any(|&id| {
                    matches!(
                        self.tag_of(id),
                        "table" | "td" | "th" | "template" | "div" | "p"
                    )
                }))
        {
            return false;
        }
        let block_parent = self.open[block_idx - 1];
        let NodeData::Element(el) = &self.doc.get(formatting).data else {
            return false;
        };
        if !is_formatting(el) || self.doc.get(block_parent).children.last() != Some(&block) {
            return false;
        }
        let Some(parent) = self.doc.get(formatting).parent else {
            return false;
        };
        // The open block is the last child, since insertion is append-only.
        let copy = el.clone();
        self.doc.get_mut(block_parent).children.pop();
        self.doc.get_mut(parent).children.push(block);
        self.doc.get_mut(block).parent = Some(parent);

        let contents = std::mem::take(&mut self.doc.get_mut(block).children);
        let wrapper = self.doc.append_child(block, NodeData::Element(copy));
        for &child in &contents {
            self.doc.get_mut(child).parent = Some(wrapper);
        }
        self.doc.get_mut(wrapper).children = contents;
        for &id in trailing {
            if let NodeData::Element(el) = &self.doc.get(id).data {
                self.pending_formatting.push(el.clone());
            }
        }
        self.open.truncate(idx);
        self.open.push(block);
        true
    }

    fn parse_end_tag(&mut self) {
        // cursor on '<', next is '/'
        self.pos += 2;
        let tag = self.read_tag_name();
        // Consume to '>'.
        self.consume_until_byte(b'>');
        self.consume_byte();
        if tag.is_empty() {
            return;
        }

        // Skeleton end tags get special, lenient handling so the head/body shape is preserved.
        match tag.as_str() {
            "head" => {
                // Close head and move to body for subsequent content. (Per spec the mode goes
                // to "after head"; we open body lazily, but pop head off the stack now so it is
                // no longer current.)
                if self.head.is_some() {
                    self.pop_head();
                    if self.mode == InsertMode::InHead {
                        // No body yet; switch out of head so the next flow content opens body.
                        self.mode = InsertMode::BeforeHead;
                    }
                }
                return;
            }
            "body" | "html" => {
                // Lenient: content after `</body>`/`</html>` still goes in body. Ensure body
                // exists but do NOT pop it off the open stack, so later nodes land in body.
                self.ensure_body();
                return;
            }
            _ => {}
        }

        // In body, these end tags require a matching element in scope. In
        // particular, a stray closer in a cell must not pop the entire table.
        if matches!(
            tag.as_str(),
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "button"
                | "center"
                | "details"
                | "dialog"
                | "dir"
                | "div"
                | "dl"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "header"
                | "hgroup"
                | "listing"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "pre"
                | "search"
                | "section"
                | "summary"
                | "ul"
        ) {
            self.close_to(
                &[&tag],
                &[
                    "applet", "caption", "html", "table", "td", "th", "marquee", "object",
                    "template",
                ],
            );
            return;
        }

        if let Some(index) = self.pending_formatting.iter().rposition(|el| el.tag == tag) {
            self.pending_formatting.remove(index);
            return;
        }
        // Find nearest matching open element.
        if let Some(idx) = self
            .open
            .iter()
            .rposition(|&id| matches!(&self.doc.get(id).data, NodeData::Element(e) if e.tag == tag))
        {
            // A stray row or cell closer inside a nested table must not
            // match an open element belonging to an enclosing table.
            if matches!(
                tag.as_str(),
                "tr" | "td" | "th" | "thead" | "tbody" | "tfoot"
            ) && self.open[idx + 1..]
                .iter()
                .any(|&id| matches!(self.tag_of(id), "table" | "template"))
            {
                return;
            }
            // Don't pop past the body element: a stray `</div>` must never unwind body/html.
            let floor = self
                .body
                .and_then(|b| self.open.iter().rposition(|&id| id == b))
                .map(|i| i + 1)
                .unwrap_or(0);
            if idx >= floor && !self.adopt_block(idx) {
                // Formatting popped by a misnested closer is reconstructed
                // when text resumes. Compare original token attributes here,
                // before the fragment sanitizer can remove any of them.
                if self.context.is_some() {
                    for &id in &self.open[idx + 1..] {
                        let NodeData::Element(e) = &self.doc.get(id).data else {
                            continue;
                        };
                        if !is_formatting(e) {
                            continue;
                        }
                        let same =
                            |other: &&ElementData| other.tag == e.tag && other.attrs == e.attrs;
                        if self.pending_formatting.iter().filter(same).count() >= 3 {
                            let index = self
                                .pending_formatting
                                .iter()
                                .position(|other| same(&other))
                                .unwrap();
                            self.pending_formatting.remove(index);
                        }
                        self.pending_formatting.push(e.clone());
                    }
                }
                self.open.truncate(idx);
            }
        }
        // If there's no match, ignore the stray end tag.
    }

    /// Read a lowercased tag name at the cursor.
    fn read_tag_name(&mut self) -> String {
        let start = self.pos;
        while let Some(c) = self.peek_at(0) {
            if is_tag_name_char(c) {
                self.pos += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.input[start..self.pos])
            .unwrap_or("")
            .to_ascii_lowercase()
    }

    /// Read one attribute (name plus optional value) at the cursor.
    fn read_attribute(&mut self) -> (String, String) {
        // Read name.
        let name_start = self.pos;
        while let Some(c) = self.peek_at(0) {
            if c.is_ascii_whitespace() || c == b'=' || c == b'>' || c == b'/' {
                break;
            }
            self.pos += 1;
        }
        let name = std::str::from_utf8(&self.input[name_start..self.pos])
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.is_empty() {
            return (String::new(), String::new());
        }

        self.skip_whitespace();
        if self.peek_at(0) != Some(b'=') {
            // Boolean attribute.
            return (name, String::new());
        }
        self.pos += 1; // consume '='
        self.skip_whitespace();

        let value = match self.peek_at(0) {
            Some(q @ (b'"' | b'\'')) => {
                self.pos += 1; // opening quote
                let v = self.read_attr_value_until(|c| c == q);
                if self.peek_at(0) == Some(q) {
                    self.pos += 1; // closing quote
                }
                v
            }
            _ => self.read_attr_value_until(|c| c.is_ascii_whitespace() || c == b'>'),
        };
        (name, value)
    }

    /// Read an attribute value with entity decoding, stopping when `stop` matches (the
    /// stop byte is not consumed).
    fn read_attr_value_until(&mut self, stop: impl Fn(u8) -> bool) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek_at(0) {
            if stop(c) {
                break;
            }
            if c == b'&' {
                out.push_str(&self.read_entity(true));
            } else {
                let start = self.pos;
                while self.pos < self.input.len()
                    && self.input[self.pos] != b'&'
                    && !stop(self.input[self.pos])
                {
                    self.pos += 1;
                }
                out.push_str(std::str::from_utf8(&self.input[start..self.pos]).unwrap_or(""));
            }
        }
        out
    }
}

fn processing_instruction(input: &str) -> Option<dom::ProcessingInstructionData> {
    let input = input.strip_suffix('?').unwrap_or(input);
    let space = |c| matches!(c, ' ' | '\t' | '\r' | '\n' | '\x0c');
    let end = input.find(|c| space(c) || c == '?').unwrap_or(input.len());
    let (target, data) = input.split_at(end);
    if !target.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !target
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || target.eq_ignore_ascii_case("xml")
        || target.eq_ignore_ascii_case("xml-stylesheet")
    {
        return None;
    }
    Some(dom::ProcessingInstructionData {
        target: target.to_owned(),
        data: data
            .trim_start_matches(space)
            .replace("\r\n", "\n")
            .replace('\r', "\n"),
    })
}

fn is_tag_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

fn is_formatting(el: &ElementData) -> bool {
    el.namespace.is_none()
        && matches!(
            el.tag.as_str(),
            "a" | "b"
                | "big"
                | "code"
                | "em"
                | "font"
                | "i"
                | "nobr"
                | "s"
                | "small"
                | "strike"
                | "strong"
                | "tt"
                | "u"
        )
}

fn is_tag_name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b':' || c == b'_'
}

/// Decode a numeric character reference using the HTML spec's Windows-1252
/// replacements for C1 controls (e.g. `&#150;` is an en dash, not U+0096).
fn decode_numeric_reference(code: u32) -> char {
    match code {
        0x00 => '\u{FFFD}',
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        n => char::from_u32(n).unwrap_or('\u{FFFD}'),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: collect child node ids of `id`.
    fn children(doc: &Document, id: NodeId) -> Vec<NodeId> {
        doc.get(id).children.clone()
    }

    fn tag_of(doc: &Document, id: NodeId) -> &str {
        match &doc.get(id).data {
            NodeData::Element(e) => &e.tag,
            _ => "",
        }
    }

    fn text_of(doc: &Document, id: NodeId) -> Option<&str> {
        match &doc.get(id).data {
            NodeData::Text(t) => Some(t),
            _ => None,
        }
    }

    /// The `<html>` element (always the first/only child of root after normalization).
    fn html_of(doc: &Document) -> NodeId {
        children(doc, doc.root())
            .into_iter()
            .find(|&id| tag_of(doc, id) == "html")
            .expect("document should always have <html>")
    }

    /// The `<head>` element.
    fn head_of(doc: &Document) -> NodeId {
        children(doc, html_of(doc))
            .into_iter()
            .find(|&id| tag_of(doc, id) == "head")
            .expect("document should always have <head>")
    }

    /// The `<body>` element.
    fn body_of(doc: &Document) -> NodeId {
        children(doc, html_of(doc))
            .into_iter()
            .find(|&id| tag_of(doc, id) == "body")
            .expect("document should always have <body>")
    }

    #[test]
    fn empty_parse_has_root_node_zero() {
        let doc = parse("");
        assert_eq!(doc.root(), dom::NodeId(0));
    }

    #[test]
    fn nests_p_under_body_under_html() {
        let doc = parse("<html><body><p>hi</p></body></html>");
        let root = doc.root();
        let html = children(&doc, root)[0];
        assert_eq!(tag_of(&doc, html), "html");
        // html > head, body — head is synthesized even though the source omitted it.
        let html_kids = children(&doc, html);
        assert_eq!(tag_of(&doc, html_kids[0]), "head");
        let body = html_kids[1];
        assert_eq!(tag_of(&doc, body), "body");
        let p = children(&doc, body)[0];
        assert_eq!(tag_of(&doc, p), "p");
        let text = children(&doc, p)[0];
        assert_eq!(text_of(&doc, text), Some("hi"));
    }

    #[test]
    fn parses_attributes_quoted_unquoted_boolean() {
        let doc = parse(r#"<input type="text" name='n' size=10 disabled>"#);
        // `<input>` is flow content → goes in body.
        let input = children(&doc, body_of(&doc))[0];
        let attrs = match &doc.get(input).data {
            NodeData::Element(e) => &e.attrs,
            _ => panic!("expected element"),
        };
        assert_eq!(attrs.get("type").map(String::as_str), Some("text"));
        assert_eq!(attrs.get("name").map(String::as_str), Some("n"));
        assert_eq!(attrs.get("size").map(String::as_str), Some("10"));
        assert_eq!(attrs.get("disabled").map(String::as_str), Some(""));
    }

    #[test]
    fn image_alias_is_void_only_in_html() {
        let doc = parse("<IMAGE src=photo.jpg srcset='small.jpg 320w'></image>caption<svg><image href='art.png'/><foreignObject><image src=icon.png></foreignObject></svg>");
        let body = children(&doc, body_of(&doc));
        assert!(matches!(&doc.get(body[0]).data, NodeData::Element(el)
            if el.tag=="img" && el.attrs.get("src").map(String::as_str)==Some("photo.jpg") && el.attrs.get("srcset").map(String::as_str)==Some("small.jpg 320w")));
        assert_eq!(text_of(&doc, body[1]), Some("caption"));
        let svg = children(&doc, body[2]);
        assert!(matches!(&doc.get(svg[0]).data,NodeData::Element(el)
            if el.tag=="image" && el.namespace.as_deref()==Some(SVG_NS)));
        assert_eq!(tag_of(&doc, children(&doc, svg[1])[0]), "img");
    }

    #[test]
    fn void_element_has_no_children_and_siblings_attach() {
        let doc = parse("<div><img src=x>after</div>");
        let div = children(&doc, body_of(&doc))[0];
        let kids = children(&doc, div);
        assert_eq!(tag_of(&doc, kids[0]), "img");
        assert!(children(&doc, kids[0]).is_empty());
        // The text "after" is a sibling of img under div, not a child of img.
        assert_eq!(text_of(&doc, kids[1]), Some("after"));
    }

    #[test]
    fn decodes_entities_in_text() {
        let doc = parse("<p>a &amp; b &lt;c&gt; &#39;x&#39; &#x41; &nbsp;&copy;</p>");
        let p = children(&doc, body_of(&doc))[0];
        let t = children(&doc, p)[0];
        assert_eq!(text_of(&doc, t), Some("a & b <c> 'x' A \u{00A0}\u{00A9}"));
    }

    #[test]
    fn numeric_refs_follow_html_replacement_rules() {
        let doc = parse("<p>&#150; &#x97; &#128; &#x9F; &#0;</p>");
        let p = children(&doc, body_of(&doc))[0];
        let t = children(&doc, p)[0];
        assert_eq!(
            text_of(&doc, t),
            Some("\u{2013} \u{2014} \u{20AC} \u{0178} \u{FFFD}")
        );
    }

    #[test]
    fn numeric_refs_in_attributes_and_rcdata_preserve_unmapped_controls() {
        let doc = parse(
            "<textarea title='&#128;&#x81;'>&#150;&#xD800;&#1114112;&#99999999999;</textarea>",
        );
        let area = children(&doc, body_of(&doc))[0];
        let NodeData::Element(el) = &doc.get(area).data else {
            panic!("expected textarea")
        };
        assert_eq!(el.attrs["title"], "€\u{81}");
        assert_eq!(text_of(&doc, children(&doc, area)[0]), Some("–���"));
    }

    #[test]
    fn decodes_comprehensive_named_entities() {
        let doc = parse(
            "<p>&middot;&mdash;&hellip;&rarr;&eacute;&deg;&times;&frac12;&alpha;&euro;&trade;&copy;</p>",
        );
        let p = children(&doc, body_of(&doc))[0];
        let t = children(&doc, p)[0];
        assert_eq!(
            text_of(&doc, t),
            Some("\u{00B7}\u{2014}\u{2026}\u{2192}\u{00E9}\u{00B0}\u{00D7}\u{00BD}\u{03B1}\u{20AC}\u{2122}\u{00A9}")
        );
    }

    #[test]
    fn legacy_references_use_the_longest_match_and_respect_attribute_boundaries() {
        let doc = parse(
            r#"<textarea title='&AMP &AMP1 &notit; &copy= &copy;X &copy!' data-x=&ampX>&AMP &notin; &notit; &apos &copy= &AMp;</textarea>"#,
        );
        let area = children(&doc, body_of(&doc))[0];
        let NodeData::Element(el) = &doc.get(area).data else {
            panic!("expected textarea")
        };
        assert_eq!(el.attrs["title"], "& &AMP1 &notit; &copy= ©X ©!");
        assert_eq!(el.attrs["data-x"], "&ampX");
        assert_eq!(
            text_of(&doc, children(&doc, area)[0]),
            Some("& ∉ ¬it; &apos ©= &AMp;")
        );
    }

    #[test]
    fn unknown_entity_passes_through() {
        let doc = parse("<p>5 &unknown; x</p>");
        let p = children(&doc, body_of(&doc))[0];
        let t = children(&doc, p)[0];
        assert_eq!(text_of(&doc, t), Some("5 &unknown; x"));
    }

    #[test]
    fn creates_comment_node() {
        let doc = parse("<div><!-- hello --></div>");
        let div = children(&doc, body_of(&doc))[0];
        let c = children(&doc, div)[0];
        match &doc.get(c).data {
            NodeData::Comment(s) => assert_eq!(s, " hello "),
            other => panic!("expected comment, got {other:?}"),
        }
    }

    #[test]
    fn processing_instructions_preserve_target_case_and_normalize_data() {
        let doc =
            parse("<div><?_Foo-2  a\r\nb\0??><?t><?XML-stylesheet?><?bad=target?><?unfinished");
        let div = children(&doc, body_of(&doc))[0];
        let nodes = children(&doc, div);
        assert_eq!(nodes.len(), 4);
        let NodeData::ProcessingInstruction(pi) = &doc.get(nodes[0]).data else {
            panic!("expected instruction")
        };
        assert_eq!(pi.target, "_Foo-2");
        assert_eq!(pi.data, "a\nb\u{fffd}?");
        assert!(
            matches!(&doc.get(nodes[1]).data, NodeData::ProcessingInstruction(pi) if pi.target == "t" && pi.data.is_empty())
        );
        assert!(
            matches!(&doc.get(nodes[2]).data, NodeData::Comment(data) if data == "?XML-stylesheet?")
        );
        assert!(
            matches!(&doc.get(nodes[3]).data, NodeData::Comment(data) if data == "?bad=target?")
        );
    }

    #[test]
    fn bogus_comments_preserve_template_markers() {
        let doc = parse("<div><?marker$><!unknown><?></div>");
        let div = children(&doc, body_of(&doc))[0];
        let data: Vec<_> = children(&doc, div)
            .iter()
            .map(|id| match &doc.get(*id).data {
                NodeData::Comment(s) => s.as_str(),
                other => panic!("expected comment, got {other:?}"),
            })
            .collect();
        assert_eq!(data, ["?marker$", "unknown", "?"]);
    }

    #[test]
    fn script_rawtext_is_not_parsed() {
        let doc = parse("<script>if (a<b) { x = 0; }</script>");
        // A leading <script> is metadata content → lives in <head>.
        let script = children(&doc, head_of(&doc))[0];
        assert_eq!(tag_of(&doc, script), "script");
        let kids = children(&doc, script);
        assert_eq!(kids.len(), 1);
        assert_eq!(text_of(&doc, kids[0]), Some("if (a<b) { x = 0; }"));
        // No bogus <b> element anywhere.
        for n in 0..doc.len() {
            assert_ne!(tag_of(&doc, NodeId(n)), "b");
        }
    }

    #[test]
    fn style_rawtext_is_not_parsed() {
        let doc = parse("<style>a > b { color: red }</style>");
        // <style> is metadata content → lives in <head>.
        let style = children(&doc, head_of(&doc))[0];
        assert_eq!(tag_of(&doc, style), "style");
        let kids = children(&doc, style);
        assert_eq!(text_of(&doc, kids[0]), Some("a > b { color: red }"));
    }

    #[test]
    fn doctype_identifiers_select_legacy_mode() {
        for (markup, quirks, public, system) in [
            (
                "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">",
                true,
                "-//W3C//DTD HTML 3.2 Final//EN",
                "",
            ),
            (
                "<!doctype html public '-//W3C//DTD HTML 4.01 Transitional//EN'>",
                true,
                "-//W3C//DTD HTML 4.01 Transitional//EN",
                "",
            ),
            (
                "<!doctype html public '-//W3C//DTD HTML 4.01 Transitional//EN' 'x&amp;y'>",
                false,
                "-//W3C//DTD HTML 4.01 Transitional//EN",
                "x&amp;y",
            ),
            (
                "<!doctype html SYSTEM 'about:legacy-compat'>",
                false,
                "",
                "about:legacy-compat",
            ),
            ("<!doctype html PUBLIC 'broken>", true, "", ""),
        ] {
            let doc = parse(&format!("{markup}<p>content"));
            assert_eq!(doc.quirks_mode, quirks, "{markup}");
            let first = children(&doc, doc.root())[0];
            let NodeData::DocumentType(d) = &doc.get(first).data else {
                panic!("missing doctype")
            };
            assert_eq!(d.public_id, public);
            assert_eq!(d.system_id, system);
            assert_eq!(tag_of(&doc, children(&doc, body_of(&doc))[0]), "p");
        }
    }

    #[test]
    fn doctype_produces_node() {
        let doc = parse("<!DOCTYPE html><html></html>");
        let kids = children(&doc, doc.root());
        // A DocumentType node (named "html") followed by the html element.
        assert_eq!(kids.len(), 2);
        match &doc.get(kids[0]).data {
            NodeData::DocumentType(d) => assert_eq!(d.name, "html"),
            other => panic!("expected DocumentType, got {other:?}"),
        }
        assert_eq!(tag_of(&doc, kids[1]), "html");
    }

    #[test]
    fn self_closing_tag() {
        let doc = parse("<div><br/>x</div>");
        let div = children(&doc, body_of(&doc))[0];
        let kids = children(&doc, div);
        assert_eq!(tag_of(&doc, kids[0]), "br");
        assert!(children(&doc, kids[0]).is_empty());
        assert_eq!(text_of(&doc, kids[1]), Some("x"));
    }

    #[test]
    fn self_closing_flag_ignored_on_html_elements() {
        // A trailing "/" on a non-void HTML element is a parse error and the element
        // still opens (html5lib-tests): `<div/>x` puts `x` inside the div.
        let doc = parse("<div/>x");
        let div = children(&doc, body_of(&doc))[0];
        assert_eq!(tag_of(&doc, div), "div");
        assert_eq!(text_of(&doc, children(&doc, div)[0]), Some("x"));

        // `</div>` still closes the element it stayed open.
        let doc = parse("<div/><p>in</p></div><p>out</p>");
        let div = children(&doc, body_of(&doc))[0];
        assert_eq!(tag_of(&doc, div), "div");
        let p_in = children(&doc, div)[0];
        assert_eq!(tag_of(&doc, p_in), "p");
        assert_eq!(text_of(&doc, children(&doc, p_in)[0]), Some("in"));
        let p_out = children(&doc, body_of(&doc))[1];
        assert_eq!(tag_of(&doc, p_out), "p");
        assert_eq!(text_of(&doc, children(&doc, p_out)[0]), Some("out"));
    }

    #[test]
    fn self_closing_flag_does_not_escape_rawtext() {
        // `<script/>` still opens a raw-text element: the following source stays script
        // text (and never becomes page text) until the matching `</script>`.
        let doc = parse("<script/>var x = 1;</script><p>after</p>");
        let script = children(&doc, head_of(&doc))[0];
        assert_eq!(tag_of(&doc, script), "script");
        assert_eq!(text_of(&doc, children(&doc, script)[0]), Some("var x = 1;"));
        let p = children(&doc, body_of(&doc))[0];
        assert_eq!(tag_of(&doc, p), "p");
        assert_eq!(text_of(&doc, children(&doc, p)[0]), Some("after"));
    }

    #[test]
    fn html_div_breaks_out_of_an_unclosed_svg_sprite() {
        let doc = parse("<body><div><svg style='visibility:hidden'><symbol><path/></symbol><style>.price{color:red}</style><div>banner</div><app-root>shop</app-root></div>");
        let wrapper = children(&doc, body_of(&doc))[0];
        let nodes = children(&doc, wrapper);
        assert_eq!(nodes.len(), 3);
        assert_eq!(tag_of(&doc, nodes[0]), "svg");
        assert_eq!(tag_of(&doc, nodes[1]), "div");
        assert_eq!(tag_of(&doc, nodes[2]), "app-root");
        for &id in &nodes[1..] {
            assert!(matches!(&doc.get(id).data, NodeData::Element(e) if e.namespace.is_none()));
        }
    }

    #[test]
    fn foreign_breakout_respects_integration_points_and_font_attributes() {
        let doc = parse("<svg><a/><font/><foreignObject><svg><g><div>html</div></foreignObject><font color=red>out</font>");
        let body = children(&doc, body_of(&doc));
        assert_eq!(body.len(), 2);
        let svg = children(&doc, body[0]);
        assert_eq!(svg.len(), 3);
        assert_eq!(tag_of(&doc, svg[0]), "a");
        assert_eq!(tag_of(&doc, svg[1]), "font");
        let inside = children(&doc, svg[2]);
        assert_eq!(tag_of(&doc, inside[1]), "div");
        for &id in &[inside[1], body[1]] {
            assert!(matches!(&doc.get(id).data, NodeData::Element(e) if e.namespace.is_none()));
        }
    }

    #[test]
    fn mathml_text_integrates_html_but_keeps_mglyph_foreign() {
        let doc = parse("<math><mi><mglyph/><span>x</span></mi><mrow><p>out");
        let body = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, body[1]), "p");
        let items = children(&doc, children(&doc, body[0])[0]);
        assert!(
            matches!(&doc.get(items[0]).data, NodeData::Element(e) if e.namespace.as_deref() == Some(MATHML_NS))
        );
        assert!(matches!(&doc.get(items[1]).data, NodeData::Element(e) if e.namespace.is_none()));
    }

    #[test]
    fn self_closing_flag_honored_in_foreign_content() {
        // In SVG (and MathML) the flag is honored: `<path/>` is an empty element.
        let doc = parse("<svg><path/></svg><p>after</p>");
        let body_kids = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, body_kids[0]), "svg");
        let path = children(&doc, body_kids[0])[0];
        assert_eq!(tag_of(&doc, path), "path");
        assert!(children(&doc, path).is_empty());
        assert_eq!(tag_of(&doc, body_kids[1]), "p");
    }

    #[test]
    fn rcdata_elements_keep_markup_as_text() {
        // title/textarea contents are text, not elements; references decode (RCDATA).
        let doc = parse("<title>a &amp; <b>c</title>");
        let title = children(&doc, head_of(&doc))[0];
        assert_eq!(tag_of(&doc, title), "title");
        assert_eq!(text_of(&doc, children(&doc, title)[0]), Some("a & <b>c"));

        let doc = parse("<div><textarea><b>x</b> &amp; y</textarea></div>");
        let div = children(&doc, body_of(&doc))[0];
        let ta = children(&doc, div)[0];
        assert_eq!(tag_of(&doc, ta), "textarea");
        assert_eq!(text_of(&doc, children(&doc, ta)[0]), Some("<b>x</b> & y"));
    }

    #[test]
    fn rawtext_elements_keep_markup_as_text() {
        // iframe/xmp/noembed/noframes contents are literal text — markup and
        // references both pass through untouched.
        let doc = parse("<div><iframe><p>fallback</p> &amp;</iframe><p>after</p></div>");
        let div = children(&doc, body_of(&doc))[0];
        let iframe = children(&doc, div)[0];
        assert_eq!(tag_of(&doc, iframe), "iframe");
        assert_eq!(
            text_of(&doc, children(&doc, iframe)[0]),
            Some("<p>fallback</p> &amp;")
        );
        let p = children(&doc, div)[1];
        assert_eq!(tag_of(&doc, p), "p");

        let doc = parse("<div><xmp><b>shown</b></xmp></div>");
        let xmp = children(&doc, children(&doc, body_of(&doc))[0])[0];
        assert_eq!(tag_of(&doc, xmp), "xmp");
        assert_eq!(text_of(&doc, children(&doc, xmp)[0]), Some("<b>shown</b>"));
    }

    #[test]
    fn text_only_end_tag_needs_a_terminator() {
        // `</titlex` is not the appropriate end tag — it stays content, and the
        // real `</title>` still closes.
        let doc = parse("<title>a</titlex>b</title>");
        let title = children(&doc, head_of(&doc))[0];
        assert_eq!(text_of(&doc, children(&doc, title)[0]), Some("a</titlex>b"));
    }

    #[test]
    fn pre_and_textarea_skip_leading_newline() {
        // pre/listing/textarea discard a single LF right after the start tag.
        let doc = parse("<pre>\nline</pre>");
        let pre = children(&doc, body_of(&doc))[0];
        assert_eq!(text_of(&doc, children(&doc, pre)[0]), Some("line"));

        let doc = parse("<textarea>\nvalue</textarea>");
        let ta = children(&doc, body_of(&doc))[0];
        assert_eq!(text_of(&doc, children(&doc, ta)[0]), Some("value"));
    }

    #[test]
    fn plaintext_consumes_everything_to_eof() {
        // The PLAINTEXT state has no end tag: the rest of the document is text.
        let doc = parse("<div><plaintext><p>not</p> markup");
        let div = children(&doc, body_of(&doc))[0];
        let pt = children(&doc, div)[0];
        assert_eq!(tag_of(&doc, pt), "plaintext");
        assert_eq!(
            text_of(&doc, children(&doc, pt)[0]),
            Some("<p>not</p> markup")
        );
    }

    #[test]
    fn stray_elements_between_rows_do_not_wrap_the_next_row() {
        for group in ["", "<tbody>"] {
            let doc = parse(&format!(
                "<table>{group}<tr><td>Name</td></tr><tab><br><tr><td>file<td>size</table>"
            ));
            let table = children(&doc, body_of(&doc))[0];
            let parent = children(&doc, table)[0];
            assert_eq!(tag_of(&doc, parent), "tbody");
            let rows: Vec<_> = children(&doc, parent)
                .into_iter()
                .filter(|&id| tag_of(&doc, id) == "tr")
                .collect();
            assert_eq!(rows.len(), 2);
            assert_eq!(children(&doc, rows[1]).len(), 2);
        }
    }

    #[test]
    fn stray_nested_row_closer_keeps_following_content_in_the_outer_cell() {
        for group in ["", "<tbody>"] {
            let doc = parse(&format!("<table><tr><td><table>{group}<tr><td>A</td></tr></tr><td>B<td>C</tr></table><p>after</p></td></tr></table>"));
            let table = children(&doc, body_of(&doc))[0];
            let outer = children(&doc, children(&doc, children(&doc, table)[0])[0])[0];
            let contents = children(&doc, outer);
            assert_eq!(tag_of(&doc, contents[1]), "p");
            let parent = children(&doc, contents[0])[0];
            let rows = children(&doc, parent);
            assert_eq!(rows.len(), 2);
            assert_eq!(tag_of(&doc, rows[1]), "tr");
            assert_eq!(children(&doc, rows[1]).len(), 2);
        }
    }

    #[test]
    fn misplaced_row_breaks_precede_the_nearest_table() {
        let doc = parse(
            "<table><tr><td><table><tr><br><br><br><td><br></td></tr></table></td></tr></table>",
        );
        let child = |id| children(&doc, id)[0];
        let cell = child(child(child(child(body_of(&doc)))));
        let nodes = children(&doc, cell);
        assert_eq!(
            nodes.iter().map(|&id| tag_of(&doc, id)).collect::<Vec<_>>(),
            ["br", "br", "br", "table"]
        );
        assert_eq!(tag_of(&doc, child(child(child(child(nodes[3]))))), "br");
    }

    #[test]
    fn caption_after_rows_closes_the_implied_row_group() {
        let doc = parse("<table><tr><td>one</td></tr><caption>below</caption></table>");
        let table = children(&doc, body_of(&doc))[0];
        let parts = children(&doc, table);
        assert_eq!(parts.len(), 2);
        assert_eq!(tag_of(&doc, parts[0]), "tbody");
        assert_eq!(tag_of(&doc, parts[1]), "caption");
    }

    #[test]
    fn cell_after_an_open_column_group_implies_a_body_and_row() {
        let doc = parse("<table><colgroup><col><td>cell</table>");
        let table = children(&doc, body_of(&doc))[0];
        let parts = children(&doc, table);
        assert_eq!(parts.len(), 2);
        assert_eq!(tag_of(&doc, parts[0]), "colgroup");
        assert_eq!(tag_of(&doc, parts[1]), "tbody");
        let row = children(&doc, parts[1])[0];
        assert_eq!(tag_of(&doc, row), "tr");
        assert_eq!(tag_of(&doc, children(&doc, row)[0]), "td");
    }

    #[test]
    fn row_group_start_closes_the_previous_group_and_its_open_cell() {
        let doc = parse(
            "<table><thead><tr><td>A<tfoot><tr><td>B<tbody><tr><td>C<tbody><tr><td>D</table>",
        );
        let table = children(&doc, body_of(&doc))[0];
        let parts = children(&doc, table);
        assert_eq!(
            parts.iter().map(|&id| tag_of(&doc, id)).collect::<Vec<_>>(),
            ["thead", "tfoot", "tbody", "tbody"]
        );
        for group in parts {
            let row = children(&doc, group)[0];
            assert_eq!(tag_of(&doc, row), "tr");
            assert_eq!(children(&doc, row).len(), 1);
        }
    }

    #[test]
    fn omitted_table_end_tags_close_cells_and_rows_in_the_nearest_table() {
        let doc = parse(
            "<table><tr><th>A<td><b>B<td>C<tr><td><table><tr><td>D<td>E</table><td>F</table>",
        );
        let table = children(&doc, body_of(&doc))[0];
        let rows = children(&doc, children(&doc, table)[0]);
        assert_eq!(rows.len(), 2);
        let first = children(&doc, rows[0]);
        assert_eq!(first.len(), 3);
        assert_eq!(tag_of(&doc, first[0]), "th");
        assert_eq!(tag_of(&doc, first[1]), "td");
        let second = children(&doc, rows[1]);
        assert_eq!(second.len(), 2);
        let nested = children(&doc, second[0])[0];
        assert_eq!(tag_of(&doc, nested), "table");
        let inner_row = children(&doc, children(&doc, nested)[0])[0];
        assert_eq!(children(&doc, inner_row).len(), 2);
        assert_eq!(text_of(&doc, children(&doc, second[1])[0]), Some("F"));
    }

    #[test]
    fn block_end_tags_cannot_escape_a_table_cell() {
        for (tag, cell, contents) in [
            ("center", "td", "<b><center><font>mirror</b></a><br>links"),
            ("div", "th", "header"),
        ] {
            let doc = parse(&format!(
                "<{tag}><table><tr><{cell}>{contents}</{tag}></{cell}></tr></table><table></table></{tag}><p>after"
            ));
            let body = children(&doc, body_of(&doc));
            let tables = children(&doc, body[0]);
            assert_eq!(tables.len(), 2, "{tag}");
            assert!(tables.into_iter().all(|id| tag_of(&doc, id) == "table"));
            assert_eq!(tag_of(&doc, body[1]), "p");
        }
    }

    #[test]
    fn formatting_across_a_center_keeps_the_break_inside_the_block() {
        let doc = parse("<b><center><font color=green>title</b></a><br>links</center>");
        let body = children(&doc, body_of(&doc));
        assert_eq!(body.len(), 2);
        let center = body[1];
        assert_eq!(tag_of(&doc, center), "center");
        let runs = children(&doc, center);
        assert_eq!(tag_of(&doc, runs[0]), "b");
        assert_eq!(tag_of(&doc, runs[1]), "font");
        let links = children(&doc, runs[1]);
        assert_eq!(tag_of(&doc, links[0]), "br");
        assert_eq!(text_of(&doc, links[1]), Some("links"));
    }

    #[test]
    fn closing_formatting_across_a_paragraph_keeps_the_paragraph_open() {
        let doc = parse("<b>before<font size=6><p align=center>B</font>old</b> plain</p>after");
        let body = body_of(&doc);
        let [original, paragraph, tail] = children(&doc, body)[..] else {
            panic!("expected paragraph to follow the original bold element")
        };
        assert_eq!(text_of(&doc, children(&doc, original)[0]), Some("before"));
        assert_eq!(tag_of(&doc, paragraph), "p");
        assert_eq!(text_of(&doc, tail), Some("after"));
        let [bold, plain] = children(&doc, paragraph)[..] else {
            panic!("expected bold and plain runs")
        };
        assert_eq!(tag_of(&doc, bold), "b");
        assert_eq!(text_of(&doc, plain), Some(" plain"));
        let [font, rest] = children(&doc, bold)[..] else {
            panic!("expected font and trailing bold text")
        };
        assert!(
            matches!(&doc.get(font).data, NodeData::Element(el) if el.tag == "font" && el.attrs.get("size").is_some_and(|v|v=="6"))
        );
        assert_eq!(text_of(&doc, children(&doc, font)[0]), Some("B"));
        assert_eq!(text_of(&doc, rest), Some("old"));
        for i in 0..doc.len() {
            let parent = NodeId(i);
            for &child in &doc.get(parent).children {
                assert_eq!(doc.get(child).parent, Some(parent));
            }
        }
    }

    #[test]
    fn ordinary_container_end_tag_still_closes_its_paragraph() {
        let doc = parse("<div><p>inside</div>outside");
        let body = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, children(&doc, body[0])[0]), "p");
        assert_eq!(text_of(&doc, body[1]), Some("outside"));
    }

    #[test]
    fn mismatched_end_tag_pops_to_ancestor() {
        // </b> has no match; should be ignored. </span> closes span.
        let doc = parse("<span>a</b>b</span>c");
        let body = body_of(&doc);
        let span = children(&doc, body)[0];
        assert_eq!(tag_of(&doc, span), "span");
        // span has two text children "a" and "b".
        let kids = children(&doc, span);
        assert_eq!(text_of(&doc, kids[0]), Some("a"));
        assert_eq!(text_of(&doc, kids[1]), Some("b"));
        // "c" is a sibling of span under body.
        let body_kids = children(&doc, body);
        assert_eq!(text_of(&doc, body_kids[1]), Some("c"));
    }

    #[test]
    fn unbalanced_input_does_not_panic() {
        // A grab-bag of malformed constructs.
        let _ = parse("<<<>>> <div class=>< <!-- unterminated <p attr");
        let _ = parse("</></p></div>< & &# &#x &;");
        let _ = parse("<script>unterminated");
        let _ = parse("<!DOCTYPE");
        let _ = parse("<a href=\"unclosed quote>text");
        // If we got here without panicking, the test passes.
    }

    #[test]
    fn tag_names_are_lowercased() {
        let doc = parse("<DIV><SPAN>x</SPAN></DIV>");
        let div = children(&doc, body_of(&doc))[0];
        assert_eq!(tag_of(&doc, div), "div");
        let span = children(&doc, div)[0];
        assert_eq!(tag_of(&doc, span), "span");
    }

    // ---- StreamParser tests ----

    /// Total node count, used to compare tree structure between parses.
    fn node_count(doc: &Document) -> usize {
        doc.len()
    }

    #[test]
    fn stream_feed_in_two_halves_equals_one_shot() {
        let whole = "<html><body><p>Hello, world</p><div class=\"x\">more</div></body></html>";
        // Split mid-tag: the first half ends inside `<div`.
        let split = whole.find("class").unwrap() - 4; // somewhere inside the <div tag
        let (a, b) = whole.split_at(split);

        let mut p = StreamParser::new();
        p.feed(a.as_bytes());
        p.feed(b.as_bytes());
        let streamed = p.finish();

        let one_shot = parse(whole);
        assert_eq!(node_count(&streamed), node_count(&one_shot));

        // Structural spot-check: html > head, body; body > p with text "Hello, world".
        let html = children(&streamed, streamed.root())[0];
        assert_eq!(tag_of(&streamed, html), "html");
        let body = body_of(&streamed);
        let para = children(&streamed, body)[0];
        let text = children(&streamed, para)[0];
        assert_eq!(text_of(&streamed, text), Some("Hello, world"));
    }

    #[test]
    fn stream_multibyte_utf8_split_across_feeds() {
        let whole = "<p>café 🎉</p>";
        let bytes = whole.as_bytes();
        // Find a split point that lands in the middle of the emoji's 4-byte sequence.
        let emoji_start = whole.find('🎉').unwrap();
        let split = emoji_start + 2; // mid-emoji byte boundary

        let mut p = StreamParser::new();
        p.feed(&bytes[..split]);
        p.feed(&bytes[split..]);
        let doc = p.finish();

        let para = children(&doc, body_of(&doc))[0];
        let text = children(&doc, para)[0];
        assert_eq!(text_of(&doc, text), Some("café 🎉"));
    }

    #[test]
    fn stream_snapshot_on_truncated_prefix_does_not_panic() {
        let mut p = StreamParser::new();
        p.feed(b"<html><body><p>Hello");
        let doc = p.snapshot();

        // The lenient tree builder auto-closes open elements; the partial text is present.
        let body = body_of(&doc);
        let para = children(&doc, body)[0];
        let text = children(&doc, para)[0];
        assert_eq!(text_of(&doc, text), Some("Hello"));

        // Snapshotting again with a truncated open tag must also not panic.
        p.feed(b"<div class=\"");
        let _ = p.snapshot();
    }

    #[test]
    fn stream_regression_matches_parse() {
        let cases = [
            "<html><body><p>hi</p></body></html>",
            r#"<input type="text" name='n' size=10 disabled>"#,
            "<div><img src=x>after</div>",
            "<script>if (a<b) { x = 0; }</script>",
            "<span>a</b>b</span>c",
        ];
        for case in cases {
            let mut p = StreamParser::new();
            p.feed(case.as_bytes());
            let streamed = p.finish();
            let one_shot = parse(case);
            assert_eq!(
                node_count(&streamed),
                node_count(&one_shot),
                "node count mismatch for {case:?}"
            );
        }
    }

    // ---- skeleton (html > head, body) tests ----

    /// Every parse yields exactly one `<html>` containing `<head>` then `<body>` (in that order).
    fn assert_skeleton(doc: &Document) {
        let root_kids: Vec<_> = children(doc, doc.root())
            .into_iter()
            .filter(|&id| tag_of(doc, id) == "html")
            .collect();
        assert_eq!(root_kids.len(), 1, "exactly one <html>");
        let html_kids: Vec<_> = children(doc, root_kids[0])
            .into_iter()
            .filter(|&id| matches!(tag_of(doc, id), "head" | "body"))
            .collect();
        assert_eq!(tag_of(doc, html_kids[0]), "head", "head first");
        assert_eq!(tag_of(doc, html_kids[1]), "body", "body second");
        assert_eq!(html_kids.len(), 2, "exactly one head + one body");
    }

    #[test]
    fn bare_flow_content_gets_skeleton_and_body() {
        let doc = parse("<p>hi</p>");
        assert_skeleton(&doc);
        // head is empty, the <p> is in body.
        assert!(children(&doc, head_of(&doc)).is_empty());
        let p = children(&doc, body_of(&doc))[0];
        assert_eq!(tag_of(&doc, p), "p");
        assert_eq!(text_of(&doc, children(&doc, p)[0]), Some("hi"));
    }

    #[test]
    fn metadata_to_head_flow_to_body() {
        let doc = parse("<!doctype html><title>T</title><div>x</div>");
        assert_skeleton(&doc);
        // <title> in head.
        let head_kids = children(&doc, head_of(&doc));
        assert_eq!(tag_of(&doc, head_kids[0]), "title");
        assert_eq!(text_of(&doc, children(&doc, head_kids[0])[0]), Some("T"));
        // <div> in body.
        let body_kids = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, body_kids[0]), "div");
        assert_eq!(text_of(&doc, children(&doc, body_kids[0])[0]), Some("x"));
    }

    #[test]
    fn explicit_skeleton_is_not_duplicated() {
        let doc = parse(
            "<html><head><meta charset=\"utf-8\"><title>T</title></head><body><p>hi</p></body></html>",
        );
        assert_skeleton(&doc);
        let head_kids = children(&doc, head_of(&doc));
        assert_eq!(tag_of(&doc, head_kids[0]), "meta");
        assert_eq!(tag_of(&doc, head_kids[1]), "title");
        let body_kids = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, body_kids[0]), "p");
    }

    #[test]
    fn head_script_runs_before_body_script_in_document_order() {
        // Both scripts must survive, head's first then body's. Document order of execution is the
        // tree's depth-first order: head/script precedes body/script.
        let doc = parse("<script>a()</script><div></div><script>b()</script>");
        let head_scripts = children(&doc, head_of(&doc));
        assert_eq!(tag_of(&doc, head_scripts[0]), "script");
        assert_eq!(
            text_of(&doc, children(&doc, head_scripts[0])[0]),
            Some("a()")
        );
        let body_kids = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, body_kids[0]), "div");
        assert_eq!(tag_of(&doc, body_kids[1]), "script");
        assert_eq!(text_of(&doc, children(&doc, body_kids[1])[0]), Some("b()"));
    }

    #[test]
    fn empty_input_yields_skeleton() {
        assert_skeleton(&parse(""));
    }

    #[test]
    fn text_only_input_yields_skeleton_with_body_text() {
        let doc = parse("just text");
        assert_skeleton(&doc);
        assert_eq!(
            text_of(&doc, children(&doc, body_of(&doc))[0]),
            Some("just text")
        );
    }

    #[test]
    fn comment_only_input_yields_skeleton() {
        let doc = parse("<!-- just a comment -->");
        assert_skeleton(&doc);
    }

    #[test]
    fn head_only_input_yields_empty_body() {
        let doc = parse("<head><title>T</title></head>");
        assert_skeleton(&doc);
        assert_eq!(tag_of(&doc, children(&doc, head_of(&doc))[0]), "title");
        assert!(children(&doc, body_of(&doc)).is_empty());
    }

    #[test]
    fn template_keeps_flow_content_as_children() {
        let doc = parse(r#"<template><div id="bar"><span id="foo"></span></div></template>"#);
        assert_skeleton(&doc);
        let template = children(&doc, head_of(&doc))
            .into_iter()
            .find(|&id| tag_of(&doc, id) == "template")
            .expect("template should stay in head");
        let div = children(&doc, template)[0];
        assert_eq!(tag_of(&doc, div), "div");
        let div_attrs = match &doc.get(div).data {
            NodeData::Element(e) => &e.attrs,
            _ => panic!("expected div element"),
        };
        assert_eq!(div_attrs.get("id").map(String::as_str), Some("bar"));
        let span = children(&doc, div)[0];
        assert_eq!(tag_of(&doc, span), "span");
    }

    #[test]
    fn content_after_body_close_stays_in_body() {
        let doc = parse("<body><p>a</p></body><div>b</div>");
        assert_skeleton(&doc);
        let body_kids = children(&doc, body_of(&doc));
        assert_eq!(tag_of(&doc, body_kids[0]), "p");
        assert_eq!(tag_of(&doc, body_kids[1]), "div");
    }

    #[test]
    fn stray_end_tag_does_not_unwind_body() {
        // </body> with content after it must not strand later nodes outside body.
        let doc = parse("<div>a</div></body><span>b</span>");
        assert_skeleton(&doc);
        let body_kids = children(&doc, body_of(&doc));
        // Both <div> and the post-</body> <span> remain children of body.
        assert_eq!(tag_of(&doc, body_kids[0]), "div");
        assert_eq!(tag_of(&doc, body_kids[1]), "span");
    }
}
