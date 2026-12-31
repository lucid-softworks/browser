/// Concatenate every descendant `Text` node under `id`, in document order.
pub(crate) fn text_content(doc: &dom::Document, id: dom::NodeId) -> String {
    // Per the DOM standard's `textContent` getter: for a Text/Comment/PI node it's the node's own
    // data; for an Element/DocumentFragment it's the concatenation of all *descendant Text* node
    // data in tree order (Comment data is NOT included for those).
    match &doc.get(id).data {
        dom::NodeData::Text(t) => return t.clone(),
        dom::NodeData::Comment(c) => return c.clone(),
        dom::NodeData::Cdata(c) => return c.clone(),
        dom::NodeData::ProcessingInstruction(p) => return p.data.clone(),
        _ => {}
    }
    let mut out = String::new();
    fn walk(doc: &dom::Document, id: dom::NodeId, out: &mut String) {
        match &doc.get(id).data {
            dom::NodeData::Text(t) => out.push_str(t),
            dom::NodeData::Cdata(t) => out.push_str(t),
            _ => {
                for &child in &doc.get(id).children {
                    if !doc.get(child).is_shadow_root {
                        walk(doc, child, out);
                    }
                }
            }
        }
    }
    walk(doc, id, &mut out);
    out
}

/// Whether the content attribute `attr` of `e` gives `document` a named property: `name` on an
/// iframe, embed, form, img or object, and `id` on all of those but iframe. Keep it in step with
/// the native document named property resolver.
pub(crate) fn attr_names_document(e: &dom::ElementData, attr: &str) -> bool {
    let is = |tag: &&str| e.tag.eq_ignore_ascii_case(tag);
    match attr {
        "name" => ["iframe", "embed", "form", "img", "object"].iter().any(is),
        "id" => ["embed", "form", "img", "object"].iter().any(is),
        _ => false,
    }
}

/// Whether `id` or one of its descendants gives `document` a named property.
pub(crate) fn subtree_names_document(doc: &dom::Document, id: dom::NodeId) -> bool {
    // Walk single-child chains without a heap allocation. Only branches
    // with more elements to visit need a pending sibling stack.
    let mut stack = Vec::new();
    let mut current = Some(id);
    while let Some(id) = current {
        let node = doc.get(id);
        if let dom::NodeData::Element(e) = &node.data {
            let named = |attr: &&str| {
                attr_names_document(e, attr) && e.attrs.get(*attr).is_some_and(|v| !v.is_empty())
            };
            if !e.attrs.is_empty() && ["name", "id"].iter().any(named) {
                return true;
            }
        }
        current = match node.children.split_last() {
            Some((&last, siblings)) => {
                stack.extend_from_slice(siblings);
                Some(last)
            }
            None => stack.pop(),
        };
    }
    false
}

/// Serialize the children of `id` back to an HTML string (the `innerHTML` of `id`).
pub(crate) fn inner_html(doc: &dom::Document, id: dom::NodeId) -> String {
    html_markup(doc, id, false)
}

/// Serialize `id` itself and its descendants (the element's `outerHTML`).
pub(crate) fn outer_html(doc: &dom::Document, id: dom::NodeId) -> String {
    html_markup(doc, id, true)
}

fn html_markup(doc: &dom::Document, id: dom::NodeId, include_root: bool) -> String {
    fn is_void(tag: &str) -> bool {
        matches!(
            tag.to_ascii_lowercase().as_str(),
            "area"
                | "base"
                | "br"
                | "col"
                | "embed"
                | "hr"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "param"
                | "source"
                | "track"
                | "wbr"
        )
    }
    fn escape_text(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('\u{a0}', "&nbsp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    fn escape_attr(s: &str) -> String {
        s.replace('&', "&amp;").replace('"', "&quot;")
    }
    fn serialize_node(doc: &dom::Document, id: dom::NodeId, out: &mut String) {
        if doc.get(id).is_shadow_root {
            return;
        }
        match &doc.get(id).data {
            dom::NodeData::Text(t) => {
                let raw_text = doc.get(id).parent.is_some_and(|parent| {
                    matches!(&doc.get(parent).data, dom::NodeData::Element(e)
                        if (e.namespace.is_none() || e.namespace.as_deref() == Some("http://www.w3.org/1999/xhtml"))
                        && matches!(e.tag.to_ascii_lowercase().as_str(),
                            "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"))
                });
                if raw_text {
                    out.push_str(t);
                } else {
                    out.push_str(&escape_text(t));
                }
            }
            dom::NodeData::Cdata(c) => {
                out.push_str("<![CDATA[");
                out.push_str(c);
                out.push_str("]]>");
            }
            dom::NodeData::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            dom::NodeData::Element(e) => {
                out.push('<');
                out.push_str(&e.tag);
                if let Some(name) = doc
                    .get(id)
                    .is_value
                    .as_deref()
                    .filter(|_| !e.attrs.contains_key("is"))
                {
                    out.push_str(" is=\"");
                    out.push_str(&escape_attr(name));
                    out.push('"');
                }
                for (k, v) in &e.attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(&escape_attr(v));
                    out.push('"');
                }
                out.push('>');
                if !is_void(&e.tag) {
                    for &child in &doc.get(id).children {
                        serialize_node(doc, child, out);
                    }
                    out.push_str("</");
                    out.push_str(&e.tag);
                    out.push('>');
                }
            }
            dom::NodeData::DocumentType(d) => {
                out.push_str("<!DOCTYPE ");
                out.push_str(&d.name);
                out.push('>');
            }
            dom::NodeData::ProcessingInstruction(p) => {
                out.push_str("<?");
                out.push_str(&p.target);
                out.push(' ');
                out.push_str(&p.data);
                out.push_str("?>");
            }
            dom::NodeData::Document | dom::NodeData::DocumentFragment => {
                for &child in &doc.get(id).children {
                    serialize_node(doc, child, out);
                }
            }
        }
    }
    let mut out = String::new();
    if include_root {
        serialize_node(doc, id, &mut out);
    } else {
        for &child in &doc.get(id).children {
            serialize_node(doc, child, &mut out);
        }
    }
    out
}

pub(crate) fn clear_light_dom(doc: &mut dom::Document, id: dom::NodeId) {
    for child in std::mem::take(&mut doc.get_mut(id).children) {
        if doc.get(child).is_shadow_root {
            doc.get_mut(id).children.push(child);
        } else {
            doc.get_mut(child).parent = None;
        }
    }
}

/// Replace all children of `id` with a single `Text` node holding `text`.
pub(crate) fn set_text_content(doc: &mut dom::Document, id: dom::NodeId, text: &str) {
    // For a Text/Comment node, mutating `.textContent`/`.data`/`.nodeValue` updates the node's own
    // string value in place (Vue's `setText` patches text/comment anchors this way).
    match &mut doc.get_mut(id).data {
        dom::NodeData::Text(t) => {
            *t = text.to_string();
            return;
        }
        dom::NodeData::Comment(c) => {
            *c = text.to_string();
            return;
        }
        dom::NodeData::Cdata(c) => {
            *c = text.to_string();
            return;
        }
        dom::NodeData::ProcessingInstruction(p) => {
            p.data = text.to_string();
            return;
        }
        _ => {}
    }
    clear_light_dom(doc, id);
    // Per spec: only insert a Text node when the new value is non-empty (empty string => no child).
    if !text.is_empty() {
        doc.append_child(id, dom::NodeData::Text(text.to_string()));
    }
}

/// Parse `html` and replace `target`'s children with the resulting real nodes in the live `doc`.
pub(crate) fn set_inner_html(doc: &mut dom::Document, target: dom::NodeId, html: &str) {
    clear_light_dom(doc, target);
    let target_is_html = matches!(
        &doc.get(target).data,
        dom::NodeData::Element(e) if e.tag.eq_ignore_ascii_case("html")
    );
    // Fragment content is already in a body-like insertion context. Parsing it as a
    // complete document drops leading/inter-comment whitespace in before-body mode,
    // which changes the sibling anchors used by compiled templates.
    let mut frag = if target_is_html {
        html::parse(html)
    } else {
        html::parse(&format!("<body>{html}"))
    };
    let frag_root = frag.root();
    if target_is_html {
        if let Some(src_html) = find_by_tag(&frag, frag_root, "html") {
            for &child in &frag.get(src_html).children {
                copy_subtree_into(doc, target, &frag, child);
            }
            return;
        }
    }
    move_children_into(doc, target, &mut frag, frag_root);
}

/// Copy `src_node` and all descendants without flattening structural HTML elements.
fn copy_subtree_into(
    doc: &mut dom::Document,
    dst_parent: dom::NodeId,
    frag: &dom::Document,
    src_node: dom::NodeId,
) {
    let new_id = doc.append_child(dst_parent, frag.get(src_node).data.clone());
    for &child in &frag.get(src_node).children {
        copy_subtree_into(doc, new_id, frag, child);
    }
}

/// Transfer a disposable parse tree without cloning text or attribute maps.
/// Synthesized structural wrappers are flattened as before. The source tree
/// must be private to the parser, never a live document with JS references.
fn move_children_into(
    doc: &mut dom::Document,
    dst_parent: dom::NodeId,
    frag: &mut dom::Document,
    src_node: dom::NodeId,
) {
    for child in std::mem::take(&mut frag.get_mut(src_node).children) {
        let data = std::mem::replace(
            &mut frag.get_mut(child).data,
            dom::NodeData::DocumentFragment,
        );
        let parent = match data {
            dom::NodeData::Element(e) if matches!(e.tag.as_str(), "html" | "head" | "body") => {
                dst_parent
            }
            data => doc.append_child(dst_parent, data),
        };
        move_children_into(doc, parent, frag, child);
    }
}

/// Parse a full HTML document string and copy the parsed `<head>`'s children under `head` and the
/// parsed `<body>`'s children under `body` (either may be `None`). Backs DOMParser's `text/html`
/// path, which builds a fresh, independent document and fills its head/body from the string — unlike
/// `set_inner_html`, which flattens the html/head/body wrappers into a single target.
pub(crate) fn parse_html_into_sections(
    doc: &mut dom::Document,
    head: Option<dom::NodeId>,
    body: Option<dom::NodeId>,
    html: &str,
) {
    let mut frag = html::parse(html);
    let frag_root = frag.root();
    if let (Some(h), Some(fh)) = (head, find_by_tag(&frag, frag_root, "head")) {
        move_children_into(doc, h, &mut frag, fh);
    }
    if let (Some(b), Some(fb)) = (body, find_by_tag(&frag, frag_root, "body")) {
        move_children_into(doc, b, &mut frag, fb);
    }
}

/// Depth-first search for the first element whose tag equals `tag` (ASCII case-insensitive).
pub(crate) fn find_by_tag(
    doc: &dom::Document,
    root: dom::NodeId,
    tag: &str,
) -> Option<dom::NodeId> {
    if let dom::NodeData::Element(e) = &doc.get(root).data {
        if e.tag.eq_ignore_ascii_case(tag) {
            return Some(root);
        }
    }
    for &child in &doc.get(root).children {
        if let Some(found) = find_by_tag(doc, child, tag) {
            return Some(found);
        }
    }
    None
}

/// Collect every element matching `tag` (ASCII case-insensitive), document order.
pub(crate) fn collect_by_tag(
    doc: &dom::Document,
    root: dom::NodeId,
    tag: &str,
    out: &mut Vec<dom::NodeId>,
) {
    if let dom::NodeData::Element(e) = &doc.get(root).data {
        if tag == "*" || e.tag.eq_ignore_ascii_case(tag) {
            out.push(root);
        }
    }
    for &child in &doc.get(root).children {
        collect_by_tag(doc, child, tag, out);
    }
}

/// Depth-first search for the first element with `id` equal to `id`.
pub(crate) fn find_by_id(doc: &dom::Document, root: dom::NodeId, id: &str) -> Option<dom::NodeId> {
    if let dom::NodeData::Element(e) = &doc.get(root).data {
        if e.id() == Some(id) {
            return Some(root);
        }
    }
    for &child in &doc.get(root).children {
        if let Some(found) = find_by_id(doc, child, id) {
            return Some(found);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// CSS selector engine (type / .class / #id / compound / descendant). Reused verbatim.
// ---------------------------------------------------------------------------------------------
