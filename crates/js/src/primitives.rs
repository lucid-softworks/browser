use crate::*;

/// Render a JavaScript value, falling back to "undefined" when coercion throws.
pub(crate) fn render_value(scope: &mut Ctx, value: Value) -> String {
    scope
        .coerce_string(&value)
        .map(|s| decode_lumen_string(&s))
        .unwrap_or_else(|_| "undefined".to_string())
}

pub(crate) fn arg_str(scope: &mut Ctx, args: &NativeArgs, i: i32) -> String {
    if i >= args.length() {
        return String::new();
    }
    render_value(scope, args.get(i))
}

/// Whether the realm's page is itself a `file:` document. Read from the rust-side `page_url`
/// (not the script-writable `__pageURL` global), so page scripts cannot spoof the initiator.
pub(crate) fn page_is_file(scope: &mut Ctx) -> bool {
    let state = host_state(scope);
    let page = state.page_url.borrow();
    wurl::Url::parse(page.as_str()).is_ok_and(|u| u.scheme() == "file")
}

/// Whether `target` is a local-scheme URL this realm may not request. Per the Fetch spec's
/// local-scheme rule, `file:` targets are only reachable from a `file:` initiator; for any other
/// initiator `origin()` is `None`, which would otherwise treat the request as same-origin and let
/// a remote page read local files.
pub(crate) fn local_file_blocked(scope: &mut Ctx, target: &str) -> bool {
    !page_is_file(scope) && wurl::Url::parse(target).is_ok_and(|u| u.scheme() == "file")
}

pub(crate) fn arg_node(scope: &mut Ctx, args: &NativeArgs, i: i32) -> Option<dom::NodeId> {
    if i >= args.length() {
        return None;
    }
    let n = scope.coerce_number(&args.get(i)).ok()?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let id = dom::NodeId(n as usize);
    if id.0 >= host_state(scope).doc.borrow().len() {
        return None;
    }
    Some(id)
}

// Lumen represents lone UTF-16 surrogate units using the private-use scalar range
// U+10F800..U+10FFFF. Real scalars in that range are represented as two encoded units.
// Decode at the Rust boundary exactly as UTF-16 lossy conversion did for the old VM.
pub(crate) fn decode_lumen_string(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    if !s
        .chars()
        .any(|c| (0x10f800..=0x10ffff).contains(&(c as u32)))
    {
        return s.to_string();
    }
    let mut units = Vec::with_capacity(s.len());
    for c in s.chars() {
        if (0x10f800..=0x10ffff).contains(&(c as u32)) {
            units.push((c as u32 - 0x10f800 + 0xd800) as u16);
        } else {
            let mut pair = [0; 2];
            units.extend_from_slice(c.encode_utf16(&mut pair));
        }
    }
    String::from_utf16_lossy(&units)
}

fn encode_lumen_string(s: &str) -> String {
    if s.is_ascii() {
        return s.to_owned();
    }
    let mut encoded = String::with_capacity(s.len());
    for c in s.chars() {
        if (0x10f800..=0x10ffff).contains(&(c as u32)) {
            let mut pair = [0; 2];
            for &unit in c.encode_utf16(&mut pair).iter() {
                encoded.push(char::from_u32(0x10f800 + u32::from(unit) - 0xd800).unwrap());
            }
        } else {
            encoded.push(c);
        }
    }
    encoded
}

pub(crate) fn js_str(_scope: &mut Ctx, s: &str) -> Value {
    if s.is_ascii() {
        return Value::str(s);
    }
    Value::from_string(encode_lumen_string(s))
}

/// Allocate a packed array in the active realm without consulting page code
/// or converting every index into a property name.
fn js_array(scope: &mut Ctx, elements: Vec<Value>) -> Value {
    scope.make_array(elements)
}

pub(crate) fn js_id_array(scope: &mut Ctx, ids: &[dom::NodeId]) -> Value {
    js_array(
        scope,
        ids.iter().map(|id| Value::Num(id.0 as f64)).collect(),
    )
}

pub(crate) fn js_str_array(scope: &mut Ctx, items: &[String]) -> Value {
    js_array(
        scope,
        items
            .iter()
            .map(|s| Value::from_string(encode_lumen_string(s)))
            .collect(),
    )
}

// ---------------------------------------------------------------------------------------------
// Native primitive callbacks. These are bare functions (callbacks receive the realm context); they
// recover the shared DOM + console from the context slot via `host_state(scope)`. The JS
// native wrapper registry builds `document`/element objects on top of these.
// ---------------------------------------------------------------------------------------------

/// `__consoleLog(...args)` — push a space-joined line into the shared console buffer.
pub(crate) fn prim_console_log(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let mut parts = Vec::with_capacity(args.length() as usize);
    for i in 0..args.length() {
        let v = args.get(i);
        parts.push(render_value(scope, v));
    }
    let line = parts.join(" ");
    host_state(scope).console.borrow_mut().push(line);
}

/// `__createElement(tag) -> id`
pub(crate) fn prim_create_element(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let tag = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let id = state.doc.borrow_mut().alloc(
        dom::NodeData::Element(dom::ElementData {
            value: None,
            tag,
            attrs: Default::default(),
            namespace: match args.get(1) {
                Value::Str(ns) if !ns.is_empty() && &*ns != "http://www.w3.org/1999/xhtml" => {
                    Some(ns.to_string())
                }
                _ => None,
            },
        }),
        None,
    );
    rv.set_double(id.0 as f64);
}

/// `__createText(text) -> id`
pub(crate) fn prim_create_text(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let text = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let id = state
        .doc
        .borrow_mut()
        .alloc(dom::NodeData::Text(text), None);
    rv.set_double(id.0 as f64);
}

/// `__createComment(text) -> id`
pub(crate) fn prim_create_comment(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let text = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let id = state
        .doc
        .borrow_mut()
        .alloc(dom::NodeData::Comment(text), None);
    rv.set_double(id.0 as f64);
}

/// `__createCData(text) -> id` — a parentless CDATASection node.
pub(crate) fn prim_create_cdata(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let text = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let id = state
        .doc
        .borrow_mut()
        .alloc(dom::NodeData::Cdata(text), None);
    rv.set_double(id.0 as f64);
}

/// `__createDocumentNode() -> id` — a fresh, detached `Document` arena node (nodeType 9). Backs the
/// off-document documents produced by `new Document()` / `DOMImplementation.create{HTML,}Document`,
/// so they have a real tree (appendChild / childNodes / traversal all work).
pub(crate) fn prim_create_document_node(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let state = host_state(scope);
    let id = state.doc.borrow_mut().alloc(dom::NodeData::Document, None);
    rv.set_double(id.0 as f64);
}

/// `__createDocumentFragment() -> id` — a parentless `DocumentFragment` arena node.
pub(crate) fn prim_create_document_fragment(
    scope: &mut Ctx,
    _args: NativeArgs,
    rv: &mut NativeReturn,
) {
    let state = host_state(scope);
    let id = state
        .doc
        .borrow_mut()
        .alloc(dom::NodeData::DocumentFragment, None);
    rv.set_double(id.0 as f64);
}

/// `__createDocumentType(name, publicId, systemId) -> id` — a parentless `DocumentType` node.
pub(crate) fn prim_create_document_type(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let name = arg_str(scope, &args, 0);
    let public_id = arg_str(scope, &args, 1);
    let system_id = arg_str(scope, &args, 2);
    let state = host_state(scope);
    let id = state.doc.borrow_mut().alloc(
        dom::NodeData::DocumentType(dom::DoctypeData {
            name,
            public_id,
            system_id,
        }),
        None,
    );
    rv.set_double(id.0 as f64);
}

/// `__createProcessingInstruction(target, data) -> id` — a parentless PI node.
pub(crate) fn prim_create_processing_instruction(
    scope: &mut Ctx,
    args: NativeArgs,
    rv: &mut NativeReturn,
) {
    let target = arg_str(scope, &args, 0);
    let data = arg_str(scope, &args, 1);
    let state = host_state(scope);
    let id = state.doc.borrow_mut().alloc(
        dom::NodeData::ProcessingInstruction(dom::ProcessingInstructionData { target, data }),
        None,
    );
    rv.set_double(id.0 as f64);
}

/// `__doctypeInfo(id) -> { name, publicId, systemId } | null` for a DocumentType node.
pub(crate) fn prim_doctype_info(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let info = node.and_then(|n| match &state.doc.borrow().get(n).data {
        dom::NodeData::DocumentType(d) => {
            Some((d.name.clone(), d.public_id.clone(), d.system_id.clone()))
        }
        _ => None,
    });
    match info {
        Some((name, public_id, system_id)) => {
            let obj = Value::Obj(scope.new_object());
            let k = "name";
            let v = js_str(scope, &name);
            let _ = scope.member_set(&obj, k, v);
            let k = "publicId";
            let v = js_str(scope, &public_id);
            let _ = scope.member_set(&obj, k, v);
            let k = "systemId";
            let v = js_str(scope, &system_id);
            let _ = scope.member_set(&obj, k, v);
            rv.set(obj);
        }
        None => rv.set_null(),
    }
}

/// `__piTarget(id) -> string | null` — a ProcessingInstruction node's target.
pub(crate) fn prim_pi_target(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let target = node.and_then(|n| match &state.doc.borrow().get(n).data {
        dom::NodeData::ProcessingInstruction(p) => Some(p.target.clone()),
        _ => None,
    });
    match target {
        Some(t) => {
            let s = js_str(scope, &t);
            rv.set(s);
        }
        None => rv.set_null(),
    }
}

/// Deep/shallow clone of `id` in the arena. The clone is parentless. Element attributes are copied;
/// with `deep`, children are recursively cloned and appended. Returns the new node id (or the
/// original `id` if it's out of range). Namespace metadata is copied by the wrapper.
pub(crate) fn clone_node_arena(
    doc: &mut dom::Document,
    id: dom::NodeId,
    deep: bool,
) -> dom::NodeId {
    let data = doc.get(id).data.clone();
    let new_id = doc.alloc(data, None);
    doc.get_mut(new_id).is_value = doc.get(id).is_value.clone();
    doc.get_mut(new_id).selectedness = doc.get(id).selectedness;
    doc.get_mut(new_id).option_dirty = doc.get(id).option_dirty;
    // The live value and dirty value flag were cloned with ElementData.
    // Checkedness and indeterminateness are independent of attributes too.
    doc.get_mut(new_id).checkedness = doc.get(id).checkedness;
    doc.get_mut(new_id).indeterminate = doc.get(id).indeterminate;
    if deep {
        let kids = doc.get(id).children.clone();
        for child in kids {
            let cloned = clone_node_arena(doc, child, true);
            doc.get_mut(cloned).parent = Some(new_id);
            doc.get_mut(new_id).children.push(cloned);
        }
    }
    new_id
}

/// `__cloneNode(id, deep) -> id` — clone an arena node (see [`clone_node_arena`]).
pub(crate) fn prim_clone_node(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let deep = args.get(1).boolean_value(scope);
    let state = host_state(scope);
    match node {
        Some(n) => {
            let new_id = clone_node_arena(&mut state.doc.borrow_mut(), n, deep);
            rv.set_double(new_id.0 as f64);
        }
        None => rv.set_double(-1.0),
    }
}

/// `__getAttr(id, name) -> string | null`
pub(crate) fn prim_get_attr(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let name = arg_str(scope, &args, 1);
    let state = host_state(scope);
    let val = node.and_then(|n| match &state.doc.borrow().get(n).data {
        dom::NodeData::Element(e) => e.attrs.get(&name).cloned(),
        _ => None,
    });
    match val {
        Some(v) => {
            let s = js_str(scope, &v);
            rv.set(s);
        }
        None => rv.set_null(),
    }
}

fn prim_input_value(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let value = node
        .and_then(|node| match &state.doc.borrow().get(node).data {
            dom::NodeData::Element(element) => Some(environment::input::value(element)),
            _ => None,
        })
        .unwrap_or_default();
    rv.set(js_str(scope, &value));
}

fn prim_set_input_value(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let value = arg_str(scope, &args, 1);
    let state = host_state(scope);
    if let Some(node) = node {
        if let dom::NodeData::Element(element) = &mut state.doc.borrow_mut().get_mut(node).data {
            element.value = Some(value);
        }
        state.bump_dom_version();
    }
}

// ---------------------------------------------------------------------------------------------
// getComputedStyle support (computed in-Session).
//
// The Session's JS runs on its own worker thread while the engine is blocked, and most
// feature-detection (browserscore.dev etc.) reads `getComputedStyle(probe).someProp` during init,
// before any layout exists — so we cannot call back into the engine for the cascade. Instead we run
// the *same* `style::cascade` here over the live DOM, caching it and invalidating on every DOM
// mutation (via `dom_version`).
//
// Author sheets include inline `<style>` blocks and enabled external stylesheet links, fetched
// through the host capability using the document's base URL. Each sheet retains its own base for
// relative CSS resources. The cascade also adds the UA sheet and inline style attributes.
// ---------------------------------------------------------------------------------------------

/// Join `href` onto `base` (both treated as URLs); returns `base` if either fails to parse.
pub(crate) fn join_url(base: &str, href: &str) -> String {
    wurl::resolve(href.trim(), base).unwrap_or_else(|| base.to_string())
}

/// The document's base URL: the first `<base href>` resolved against the page URL, else the page URL.
pub(crate) fn document_base_url(doc: &dom::Document, page_url: &str) -> String {
    match doc.base_href() {
        Some(href) if !page_url.is_empty() => join_url(page_url, href),
        _ => page_url.to_string(),
    }
}

#[derive(PartialEq)]
struct SheetSource {
    import_media: Vec<std::sync::Arc<str>>,
    shadow_root: Option<usize>,
    css: Rc<str>,
    base: String,
    media: Option<String>,
}

#[derive(Default)]
pub(crate) struct LinkedCss {
    sources: Vec<SheetSource>,
    data_names: std::cell::OnceCell<Option<std::collections::HashSet<String>>>,
    parsed: Rc<[css::Stylesheet]>,
    // Consumed by the first cascade, after link and import resolution.
    seeded: HashMap<String, (Rc<str>, css::Stylesheet)>,
    // Cache completed MIME rejections without letting them select a style set.
    links: HashMap<dom::NodeId, (String, Option<Rc<str>>)>,
    imports: HashMap<String, Rc<str>>,
}

impl LinkedCss {
    pub(crate) fn seed_link(&mut self, link: LinkedStyle) {
        let text = css_mime(&link.mime).then(|| Rc::<str>::from(link.text.as_ref()));
        if let (Some(source), Some(sheet)) = (&text, link.parsed) {
            self.seeded
                .insert(link.url.clone(), (source.clone(), sheet));
        }
        self.links.insert(link.node, (link.url, text));
    }

    /// Index possible references once per parsed sheet set. Overcounting is
    /// safe: selectors, generated content and typed attr() must all invalidate.
    pub(crate) fn references_attribute(&self, name: &str) -> bool {
        let names = self.data_names.get_or_init(|| {
            let mut names = std::collections::HashSet::new();
            let mut record = |source: &str| {
                // Escapes can spell any attribute name. Avoid a second CSS
                // tokenizer and fall back to normal invalidation in that case.
                if source.contains('\\') {
                    return None;
                }
                let text = source.to_ascii_lowercase();
                for word in
                    text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
                {
                    if word.starts_with("data-") || word == "class" {
                        names.insert(word.to_owned());
                    }
                }
                Some(())
            };
            for sheet in self.parsed.iter() {
                for rule in sheet.rules.iter() {
                    for selector in &rule.selectors {
                        for attr in selector.split('[').skip(1) {
                            record(attr.split(['=', ']']).next().unwrap_or_default())?;
                        }
                    }
                    for (_, value) in &rule.declarations {
                        if value.contains('\\') || value.to_ascii_lowercase().contains("attr(") {
                            record(value)?;
                        }
                    }
                }
                for rule in &sheet.position_try_rules {
                    for (_, value) in &rule.declarations {
                        if value.contains('\\') || value.to_ascii_lowercase().contains("attr(") {
                            record(value)?;
                        }
                    }
                }
            }
            Some(names)
        });
        names.as_ref().is_none_or(|set| set.contains(name))
    }
}

/// Collect applicable inline and linked author stylesheets in document order, preserving bases.
pub(crate) fn collect_author_sheets(
    doc: &dom::Document,
    fetcher: &Rc<dyn Fn(&str) -> Option<(String, String)>>,
    page_url: &str,
    linked: &mut LinkedCss,
) -> Rc<[css::Stylesheet]> {
    // Resolve the document base URL (honoring `<base href>`) and publish it so the cascade resolves
    // relative `url(...)` in inline `style=""` attributes (which have no stylesheet of their own).
    let doc_base = document_base_url(doc, page_url);
    style::set_document_base_url(if doc_base.is_empty() {
        None
    } else {
        Some(&doc_base)
    });

    /// One author stylesheet in document order. `seq` is the node id (arena nodes are allocated in
    /// creation order), which determines the preferred set independent of final tree order. `base` is
    /// the URL relative `url(...)`s in this sheet resolve against (the sheet's own URL).
    #[derive(Clone)]
    struct SheetEntry {
        import_media: Vec<std::sync::Arc<str>>,
        media: Option<String>,
        title: Option<String>,
        alternate: bool,
        css: Rc<str>,
        seq: usize,
        base: String,
    }
    fn walk(
        doc: &dom::Document,
        id: dom::NodeId,
        out: &mut Vec<SheetEntry>,
        load: &mut impl FnMut(dom::NodeId, &str) -> Option<Rc<str>>,
        doc_base: &str,
    ) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if doc.disabled_stylesheets.contains(&id) {
                return;
            }
            if e.tag.eq_ignore_ascii_case("style") {
                // An adopted-stylesheet mirror carries its constructed sheet's base via
                // `data-base-url`; a normal <style>'s rules resolve against the document base.
                let base = e
                    .attrs
                    .get("data-base-url")
                    .filter(|b| !b.is_empty())
                    .cloned()
                    .unwrap_or_else(|| doc_base.to_string());
                out.push(SheetEntry {
                    import_media: Vec::new(),
                    media: e.attrs.get("media").cloned(),
                    title: e.attrs.get("title").cloned(),
                    alternate: false,
                    css: text_content(doc, id).into(),
                    seq: id.0,
                    base,
                });
                return; // don't descend into a <style>'s text as if it were markup
            }
            if e.tag.eq_ignore_ascii_case("link") {
                // An enabled (no `disabled` attribute) stylesheet `<link>` contributes its fetched CSS
                // to the cascade so `getComputedStyle` reflects `<link>` styles. `data:` URLs are
                // decoded inline; others go through the host fetcher (warmed by the cascade fetch).
                if let Some((href, alternate)) = e.stylesheet_link() {
                    let resolved = join_url(doc_base, href);
                    if let Some(css) = load(id, &resolved) {
                        out.push(SheetEntry {
                            import_media: Vec::new(),
                            media: e.attrs.get("media").cloned(),
                            title: e.attrs.get("title").cloned(),
                            alternate,
                            css,
                            seq: id.0,
                            base: resolved,
                        });
                    }
                }
                return;
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, out, load, doc_base);
        }
    }
    let mut entries: Vec<SheetEntry> = Vec::new();
    // Rebuild the active set so removed or disabled links release their bodies.
    // A different document base or href must load the newly resolved URL.
    let mut previous = std::mem::take(linked);
    let mut load = |id: dom::NodeId, url: &str| {
        let css = match previous.links.remove(&id) {
            Some((old_url, css)) if old_url == url => css,
            _ => fetch_link_response(url, fetcher)?.map(Rc::from),
        };
        linked.links.insert(id, (url.to_owned(), css.clone()));
        css
    };
    walk(doc, doc.root(), &mut entries, &mut load, &doc_base);

    // The "preferred style sheet set" name: the title of the first non-alternate sheet with a
    // non-empty title. Sheets with no/empty title are persistent (always apply); a non-empty title
    // names a set, and only the preferred set's sheets apply by default. Alternates we treat as
    // enabled when present (the DOM doesn't tell us which set, if any, the user selected).
    let preferred: Option<&str> = entries
        .iter()
        .filter(|e| !e.alternate && e.title.as_deref().map(|t| !t.is_empty()).unwrap_or(false))
        .min_by_key(|e| e.seq)
        .and_then(|e| e.title.as_deref());

    // Parse each applicable sheet against its own base, in document order (the cascade applies sheets
    // in order, so per-sheet parsing preserves the previous concatenated order while keeping bases).
    // Include imported sheets before their owner, just as painting does. Keep
    // the owner metadata, but resolve nested URLs against the imported file.
    fn expand(
        entry: SheetEntry,
        seen: &mut std::collections::HashSet<String>,
        load: &mut impl FnMut(&str) -> Option<Rc<str>>,
        out: &mut Vec<SheetEntry>,
    ) {
        if entry.css.contains('@') {
            for (spec, media) in style::stylesheet_imports(&entry.css) {
                let url = join_url(&entry.base, &spec);
                if !seen.insert(url.clone()) {
                    continue;
                }
                if let Some(css) = load(&url) {
                    let mut import_media = entry.import_media.clone();
                    import_media.extend(media.map(std::sync::Arc::from));
                    expand(
                        SheetEntry {
                            base: url.clone(),
                            import_media,
                            css,
                            ..entry.clone()
                        },
                        seen,
                        load,
                        out,
                    );
                }
                // Only ancestors form a cycle. A sibling may import the same
                // resource with different media or cascade order.
                seen.remove(&url);
            }
        }
        out.push(entry);
    }
    let mut remaining = 100usize;
    let mut load_import = |url: &str| {
        remaining = remaining.checked_sub(1)?;
        if let Some(text) = linked.imports.get(url) {
            return Some(Rc::clone(text));
        }
        let text: Rc<str> = previous
            .imports
            .remove(url)
            .or_else(|| fetch_link_css(url, fetcher).map(Rc::from))?;
        linked.imports.insert(url.to_owned(), Rc::clone(&text));
        Some(text)
    };
    // Imports belong to the same style set as their owner. Resolve them once
    // in source order before selecting the active set, as for linked sheets.
    let mut ordered = Vec::new();
    for entry in &entries {
        if !entry.css.contains('@') {
            ordered.push(entry.clone());
            continue;
        }
        let mut seen = std::collections::HashSet::from([entry.base.clone()]);
        expand(entry.clone(), &mut seen, &mut load_import, &mut ordered);
    }
    // Recheck imports and style-set selection first. Only retain the last
    // active sequence, so editing a sheet cannot grow a history of parse trees.
    for e in ordered {
        let applies = e.alternate
            || match e.title.as_deref() {
                None | Some("") => true,
                Some(t) => Some(t) == preferred,
            };
        if applies && !e.css.trim().is_empty() {
            linked.sources.push(SheetSource {
                import_media: e.import_media,
                shadow_root: doc.stylesheet_root(dom::NodeId(e.seq)).map(|id| id.0),
                css: e.css,
                base: e.base,
                media: e.media,
            });
        }
    }
    linked.parsed = if linked.sources == previous.sources {
        linked.data_names = previous.data_names;
        previous.parsed
    } else {
        linked
            .sources
            .iter()
            .map(|source| {
                // Only the exact body retained for this link can reuse its parse.
                // Owner metadata comes from the live DOM below.
                let seed = previous
                    .seeded
                    .remove(&source.base)
                    .filter(|(text, _)| Rc::ptr_eq(text, &source.css));
                let mut sheet = if let Some((_, sheet)) = seed {
                    sheet
                } else if source.base.is_empty() {
                    css::parse(&source.css)
                } else {
                    css::parse_with_base(&source.css, &source.base)
                };
                sheet.owner_media.clone_from(&source.media);
                sheet.import_media.clone_from(&source.import_media);
                sheet.shadow_root = source.shadow_root;
                sheet
            })
            .collect()
    };
    Rc::clone(&linked.parsed)
}

/// Fetch the CSS text behind a stylesheet `<link href>`. `data:` URLs are decoded directly (the
/// `text/css` body after the comma, percent-decoded); anything else goes through the host GET fetcher.
pub(crate) fn fetch_link_css(
    href: &str,
    fetcher: &Rc<dyn Fn(&str) -> Option<(String, String)>>,
) -> Option<String> {
    fetch_link_response(href, fetcher).flatten()
}

/// A missing response can be retried. A completed response can still lack
/// usable CSS if its MIME type disallows it.
fn fetch_link_response(
    href: &str,
    fetcher: &Rc<dyn Fn(&str) -> Option<(String, String)>>,
) -> Option<Option<String>> {
    if let Some(rest) = href.strip_prefix("data:") {
        let comma = rest.find(',')?;
        let (meta, data) = (&rest[..comma], &rest[comma + 1..]);
        if !css_mime(meta) {
            return Some(None);
        }
        let data = percent_decode_bytes(data);
        let bytes = if meta.trim_end().to_ascii_lowercase().ends_with(";base64") {
            std::str::from_utf8(&data).ok().and_then(base64_decode)
        } else {
            Some(data)
        };
        return Some(bytes.map(|b| html::decode_stylesheet(&b, meta, None).0.into_owned()));
    }
    let (body, ctype) = fetcher(href)?;
    // A linked stylesheet whose response declares a non-`text/css` type isn't a CSS resource and
    // must not be applied (HTML "obtain a CSS style sheet" / CORB). An absent type stays lenient.
    Some(css_mime(&ctype).then_some(body))
}

fn css_mime(ctype: &str) -> bool {
    let essence = ctype.split(';').next().unwrap_or("").trim();
    essence.is_empty() || essence.eq_ignore_ascii_case("text/css")
}

/// Minimal percent-decoding for `data:` URL bodies (`%XX` → byte; other chars pass through).
pub(crate) fn percent_decode_str(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s)).into_owned()
}

pub(crate) fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// `__cookie()` -> string — current document.cookie value for the page URL (from the host jar).
pub(crate) fn prim_cookie(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let state = host_state(scope);
    let url = state.page_url.borrow().clone();
    let s = (state.cookie_getter)(&url);
    rv.set(js_str(scope, &s));
}

/// `__setCookie(v)` — set a cookie string (from document.cookie = "...").
pub(crate) fn prim_set_cookie(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let v = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let url = state.page_url.borrow().clone();
    let _ = (state.cookie_setter)(&url, &v);
}

/// Removed dialogs lose modality and removed popovers stay closed on reinsertion.
fn clear_removed_top_layer(state: &HostState, child: dom::NodeId) {
    let mut doc = state.doc.borrow_mut();
    let mut ancestor = doc.fullscreen_element;
    while let Some(id) = ancestor {
        if id == child {
            doc.fullscreen_element = None;
            break;
        }
        ancestor = doc.get(id).parent;
    }
    if doc.open_popovers.is_empty() && doc.modal_dialogs.is_empty() {
        return;
    }
    let open = doc.open_popovers.clone();
    let dialogs = doc.modal_dialogs.clone();
    for &id in open.iter().chain(dialogs.iter()) {
        let mut node = Some(id);
        while let Some(n) = node {
            if n == child {
                std::sync::Arc::make_mut(&mut doc.open_popovers).shift_remove(&id);
                std::sync::Arc::make_mut(&mut doc.modal_dialogs).shift_remove(&id);
                break;
            }
            node = doc.get(n).parent;
        }
    }
}

/// `__appendChild(parentId, childId)` — reparent child under parent.
pub(crate) fn prim_append_child(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let parent = arg_node(scope, &args, 0);
    let child = arg_node(scope, &args, 1);
    let state = host_state(scope);
    if let (Some(parent), Some(child)) = (parent, child) {
        if state.doc.borrow().get(child).parent.is_some() {
            environment::ranges::live::removing(scope, child);
            crate::traversal::before_remove(scope, child);
            clear_removed_top_layer(&state, child);
        }
        state.bump_dom_version(); // invalidate getComputedStyle cache
        state.note_document_names(child);
        let old_parent = {
            let mut d = state.doc.borrow_mut();
            let old_parent = d.get(child).parent;
            if let Some(old_parent) = old_parent {
                d.get_mut(old_parent).children.retain(|&c| c != child);
            }
            d.get_mut(child).parent = Some(parent);
            d.get_mut(parent).children.push(child);
            environment::elements::controls::inserted(&mut d, child);
            old_parent
        };
        environment::remote::exit_if_detached(scope, &state);
        environment::ranges::live::inserted(scope, child);
        if state.observers_active.get() {
            // A move is a removal from the old parent + an addition to the new one.
            if let Some(old_parent) = old_parent {
                if old_parent != parent {
                    state.record_mutation(MutationRec {
                        kind: "childList",
                        target: old_parent,
                        attr_name: None,
                        old_value: None,
                        added: Vec::new(),
                        removed: vec![child],
                    });
                }
            }
            state.record_mutation(MutationRec {
                kind: "childList",
                target: parent,
                attr_name: None,
                old_value: None,
                added: vec![child],
                removed: Vec::new(),
            });
        }
    }
}

/// `__insertBefore(parentId, childId, refIdOrMinus1)`
pub(crate) fn prim_insert_before(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let parent = arg_node(scope, &args, 0);
    let child = arg_node(scope, &args, 1);
    // ref is -1 (append) or a node id.
    let ref_node = arg_node(scope, &args, 2);
    if let (Some(parent), Some(child)) = (parent, child) {
        let state = host_state(scope);
        insert_before(scope, &state, parent, child, ref_node);
    }
}

pub(super) fn insert_before(
    scope: &mut Ctx,
    state: &HostState,
    parent: dom::NodeId,
    child: dom::NodeId,
    ref_node: Option<dom::NodeId>,
) {
    if state.doc.borrow().get(child).parent.is_some() {
        environment::ranges::live::removing(scope, child);
        crate::traversal::before_remove(scope, child);
        clear_removed_top_layer(state, child);
    }
    state.bump_dom_version(); // invalidate getComputedStyle cache
    state.note_document_names(child);
    let old_parent = {
        let mut d = state.doc.borrow_mut();
        let old_parent = d.get(child).parent;
        if let Some(old) = old_parent {
            d.get_mut(old).children.retain(|&c| c != child);
        }
        d.get_mut(child).parent = Some(parent);
        let pos = ref_node.and_then(|r| d.get(parent).children.iter().position(|&c| c == r));
        match pos {
            Some(i) => d.get_mut(parent).children.insert(i, child),
            None => d.get_mut(parent).children.push(child),
        }
        environment::elements::controls::inserted(&mut d, child);
        old_parent
    };
    environment::remote::exit_if_detached(scope, state);
    environment::ranges::live::inserted(scope, child);
    if state.observers_active.get() {
        if let Some(old) = old_parent {
            if old != parent {
                state.record_mutation(MutationRec {
                    kind: "childList",
                    target: old,
                    attr_name: None,
                    old_value: None,
                    added: Vec::new(),
                    removed: vec![child],
                });
            }
        }
        state.record_mutation(MutationRec {
            kind: "childList",
            target: parent,
            attr_name: None,
            old_value: None,
            added: vec![child],
            removed: Vec::new(),
        });
    }
}

/// `__removeChild(parentId, childId)`
pub(crate) fn prim_remove_child(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let parent = arg_node(scope, &args, 0);
    let child = arg_node(scope, &args, 1);
    if let (Some(parent), Some(child)) = (parent, child) {
        let state = host_state(scope);
        remove_child(scope, &state, parent, child);
    }
}

pub(super) fn remove_child(
    scope: &mut Ctx,
    state: &HostState,
    parent: dom::NodeId,
    child: dom::NodeId,
) {
    if state.doc.borrow().get(child).parent == Some(parent) {
        environment::ranges::live::removing(scope, child);
        crate::traversal::before_remove(scope, child);
        clear_removed_top_layer(state, child);
    }
    state.bump_dom_version(); // invalidate getComputedStyle cache
    state.note_document_names(child);
    let removed = {
        let mut d = state.doc.borrow_mut();
        let was_child = d.get(parent).children.contains(&child);
        d.get_mut(parent).children.retain(|&c| c != child);
        if d.get(child).parent == Some(parent) {
            d.get_mut(child).parent = None;
        }
        was_child
    };
    if removed {
        environment::remote::exit_if_detached(scope, state);
        let passive = mutations::passive_subtree(&state.doc.borrow(), child);
        if !passive {
            crate::iframe::detach_subtree(scope, child, true);
        }
        if state.observers_active.get() {
            state.record_mutation(MutationRec {
                kind: "childList",
                target: parent,
                attr_name: None,
                old_value: None,
                added: Vec::new(),
                removed: vec![child],
            });
        }
        if !passive {
            environment::custom::disconnect(scope, child);
        }
    }
}

/// `__children(id) -> [id...]` (all child nodes, in order)
pub(crate) fn prim_children(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let ids: Vec<dom::NodeId> = node
        .map(|n| state.doc.borrow().get(n).children.clone())
        .unwrap_or_default();
    let arr = js_id_array(scope, &ids);
    rv.set(arr);
}

/// `__parent(id) -> id | -1`
pub(crate) fn prim_parent(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let parent = node.and_then(|n| state.doc.borrow().get(n).parent);
    rv.set_double(parent.map(|p| p.0 as f64).unwrap_or(-1.0));
}

/// `__tag(id) -> string` (lowercased), or "" for non-elements.
pub(crate) fn prim_tag(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let tag = node
        .and_then(|n| match &state.doc.borrow().get(n).data {
            dom::NodeData::Element(e) => Some(e.tag.to_ascii_lowercase()),
            _ => None,
        })
        .unwrap_or_default();
    let s = js_str(scope, &tag);
    rv.set(s);
}

/// `__namespaceUri(id) -> string | null`
pub(crate) fn prim_namespace_uri(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let namespace = node.and_then(|n| match &state.doc.borrow().get(n).data {
        dom::NodeData::Element(element) => Some(
            element
                .namespace
                .as_deref()
                .unwrap_or("http://www.w3.org/1999/xhtml")
                .to_string(),
        ),
        _ => None,
    });
    match namespace {
        Some(namespace) => rv.set(js_str(scope, &namespace)),
        None => rv.set_null(),
    }
}

pub(crate) fn node_type(data: &dom::NodeData) -> i32 {
    match data {
        dom::NodeData::Element(_) => 1,
        dom::NodeData::Text(_) => 3,
        dom::NodeData::Cdata(_) => 4,
        dom::NodeData::Comment(_) => 8,
        dom::NodeData::Document => 9,
        dom::NodeData::DocumentFragment => 11,
        dom::NodeData::ProcessingInstruction(_) => 7,
        dom::NodeData::DocumentType(_) => 10,
    }
}

/// `__nodeType(id) -> 1 | 3 | 8 | 9`
pub(crate) fn prim_node_type(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let ty = node
        .map(|n| node_type(&state.doc.borrow().get(n).data))
        .unwrap_or(1);
    rv.set_int32(ty);
}

/// `__rect(id[, scrollX, scrollY]) -> { x, y, width, height, top, left, right, bottom } | null`
///
/// Looks `id` up in the engine-pushed `layout_rects`. The stored rect is document-absolute
/// (top-origin, CSS px). Optional ancestor scroll totals replace the translations in the
/// snapshot before converting to viewport coordinates. Returns `null` when the node has
/// no laid-out box (detached / display:none / before the first push), so the JS wrapper can fall
/// back to a zero-rect rather than throw.
pub(crate) fn prim_rect(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    // Reflect script DOM mutations the (blocked) engine hasn't rendered: re-lay-out in-Session if dirty.
    crate::forced_layout::ensure_layout_fresh(&state);
    let rect = node.and_then(|n| state.layout_rects.borrow().get(&n.0).copied());
    let (ax, ay, w, h) = match rect {
        Some(r) => r,
        None => {
            rv.set_null();
            return;
        }
    };
    let scroll_y = state.viewport_scroll_y.get();
    let mut left = ax - state.viewport_scroll_x.get();
    let mut top = ay - scroll_y;
    if args.length() >= 3 {
        left -= args.get(1).number_value(scope).unwrap_or_default() as f32;
        top -= args.get(2).number_value(scope).unwrap_or_default() as f32;
        // A forced layout clears applied_scroll, whereas a painted snapshot
        // already includes translations from each scrolled ancestor.
        let applied = state.applied_scroll.borrow();
        if !applied.is_empty() {
            let doc = state.doc.borrow();
            let mut parent = node.and_then(|n| doc.get(n).parent);
            while let Some(p) = parent {
                if let Some(&(x, y)) = applied.get(&p.0) {
                    left += x;
                    top += y;
                }
                parent = doc.get(p).parent;
            }
        }
        if let Some(id) = node {
            let sticky = crate::style_query::with_computed_style(&state, id, |s| {
                s.is_some_and(|s| s.position == style::Position::Sticky)
            });
            if sticky {
                crate::style_query::with_cascade_map(&state, |doc, styles| {
                    let Some(cs) = styles.get(&id) else { return };
                    let mut parent = doc.get(id).parent;
                    let rects = state.layout_rects.borrow();
                    while let Some(p) = parent {
                        if let Some(port) = styles.get(&p).filter(|s| s.overflow_scrollport) {
                            if let Some(&(x, y, pw, ph)) = rects.get(&p.0) {
                                if let Some(t) = cs.top {
                                    top = top.max(y - scroll_y + port.border.top + t);
                                } else if let Some(b) = cs.bottom {
                                    top = top.min(y - scroll_y + ph - port.border.bottom - b - h);
                                }
                                if let Some(l) = cs.left {
                                    left = left.max(
                                        x - state.viewport_scroll_x.get() + port.border.left + l,
                                    );
                                } else if let Some(r) = cs.right {
                                    left = left.min(
                                        x - state.viewport_scroll_x.get() + pw
                                            - port.border.right
                                            - r
                                            - w,
                                    );
                                }
                            }
                            break;
                        }
                        parent = doc.get(p).parent;
                    }
                });
            }
        }
    }
    let obj = Value::Obj(scope.new_object());
    let mut put = |k: &str, v: f32| {
        let key = k;
        let val = Value::Num(v as f64);
        let _ = scope.member_set(&obj, key, val);
    };
    put("x", left);
    put("y", top);
    put("left", left);
    put("top", top);
    put("right", left + w);
    put("bottom", top + h);
    put("width", w);
    put("height", h);
    rv.set(obj);
}

pub(crate) fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn prim_media_playing(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let Some(id) = arg_node(scope, &args, 0) else {
        return;
    };
    let playing = arg_str(scope, &args, 1) == "true";
    let state = host_state(scope);
    let mut doc = state.doc.borrow_mut();
    if matches!(&doc.get(id).data, dom::NodeData::Element(e) if matches!(e.tag.as_str(), "video" | "audio"))
        && doc.media_playing.get(&id) != Some(&playing)
    {
        Arc::make_mut(&mut doc.media_playing).insert(id, playing);
        state.bump_dom_version();
    }
}

/// Register a newly constructed image without exposing a synthetic attribute.
pub(crate) fn prim_register_image(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let Some(id) = arg_node(scope, &args, 0) else {
        return;
    };
    let state = host_state(scope);
    let mut doc = state.doc.borrow_mut();
    if matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "img") {
        Arc::make_mut(&mut doc.constructed_images)
            .entry(id)
            .or_insert(0);
    }
}

/// `__naturalSize(id) -> { w, h }`
///
/// The decoded intrinsic size of an `<img>` (CSS px), pushed by the engine alongside the layout
/// rects from its decoded-bitmap table. Backs `img.naturalWidth` / `img.naturalHeight`. A
/// missing/broken/not-yet-decoded image has no entry and reports `{ w: 0, h: 0 }`.
pub(crate) fn prim_natural_size(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let (w, h) = node
        .and_then(|n| state.image_natural.borrow().get(&n.0).copied())
        .unwrap_or((0.0, 0.0));
    let obj = Value::Obj(scope.new_object());
    let mut put = |k: &str, v: f32| {
        let key = k;
        let val = Value::Num(v as f64);
        let _ = scope.member_set(&obj, key, val);
    };
    put("w", w);
    put("h", h);
    if let Some(rev) = node.and_then(|id| state.doc.borrow().constructed_images.get(&id).copied()) {
        let _ = scope.member_set(&obj, "request", Value::Num(rev as f64));
    }
    rv.set(obj);
}

/// `__detachArrayBuffer(value) -> bool` — detach a Lumen ArrayBuffer after structured-clone copied it.
pub(crate) fn prim_detach_array_buffer(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let global = scope.global_this();
    let byte_length = scope
        .realm_value_for_host(&global, "browser.arrayBufferByteLength")
        .expect("ArrayBuffer getter");
    if scope.invoke(byte_length, args.get(0), &[]).is_err() {
        rv.set_bool(false);
        return;
    }
    let detach = scope
        .realm_value_for_host(&global, "browser.detach")
        .expect("detach intrinsic");
    let detached = scope
        .invoke(detach, Value::Undefined, &[args.get(0)])
        .is_ok();
    rv.set(Value::Bool(detached));
}

/// CSSOM View measures scrollable overflow from the start of each flow
/// axis. Flex reversals flip the main and cross axes independently.
pub(crate) fn reversed_scroll_axes(style: &style::ComputedStyle) -> ((bool, bool), (bool, bool)) {
    use style::{Display, EdgeSide, FlexDirection, FlexWrap, WritingMode};
    let (block, inline) = style.writing_mode.start_edges(style.direction);
    let mut leftward = matches!(block, EdgeSide::Right) || matches!(inline, EdgeSide::Right);
    let mut upward = matches!(block, EdgeSide::Bottom) || matches!(inline, EdgeSide::Bottom);
    // Grid placement already maps logical tracks to physical coordinates
    // on both axes, including overflow beyond a reversed start edge.
    let mut placed_from_end = if matches!(style.display, Display::Grid | Display::InlineGrid) {
        (leftward, upward)
    } else {
        (false, false)
    };
    if matches!(style.display, Display::Flex | Display::InlineFlex) {
        let row = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        let horizontal = row == (style.writing_mode == WritingMode::HorizontalTb);
        let main = matches!(
            style.flex_direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let cross = style.flex_wrap == FlexWrap::WrapReverse;
        // Layout already positions wrap-reverse lines from physical cross-end.
        // Reflecting their offsets again would double-count overflowing lines.
        placed_from_end = (cross && !horizontal, cross && horizontal);
        leftward ^= if horizontal { main } else { cross };
        upward ^= if horizontal { cross } else { main };
    }
    ((leftward, upward), placed_from_end)
}

/// `__elemMetrics(id, includeOverflow = true) -> { ow, oh, ot, ol, op, sw, sh } | null`
///
/// Box metrics for `offsetWidth/Height/Top/Left`, `clientWidth/Height`, `scrollWidth/Height`:
/// - `ow`/`oh` = border-box dimensions. Client dimensions exclude borders.
/// - `ot`/`ol` = layout offsets, `op` = offset parent node id or -1.
/// - `sw`/`sh` = the union of the element's client box and laid-out descendant border boxes.
///   The viewport owner uses the full document height. Omitted for non-scroll getters.
/// Returns `null` when the node has no laid-out box.
pub(crate) fn prim_elem_metrics(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    crate::forced_layout::ensure_layout_fresh(&state);
    let rect = node.and_then(|n| state.layout_rects.borrow().get(&n.0).copied());
    let overflow = !matches!(args.get(1), Value::Bool(false));
    let path = if overflow { None } else { node };
    // Client box uses the laid-out padding box, including automatic and flex sizes.
    // `clientWidth`/`clientHeight` exclude borders/scrollbars, so they cannot reuse the border-box
    // `ow`/`oh`.
    let client_box = node.and_then(|n| {
        rect.map(|(_, _, w, h)| {
            crate::style_query::with_metric_styles(&state, path, |doc, map| {
                map.get(&n).map_or((w, h, 0., 0.), |cs| {
                    let propagated = doc.get(n).parent == Some(doc.root()) ||
                        matches!(&doc.get(n).data,dom::NodeData::Element(el) if el.tag=="body" &&
                            doc.get(n).parent.and_then(|id|map.get(&id)).is_some_and(|s|s.propagates_body_overflow(cs)));
                    let gutter = if propagated {style::Edges::default()} else {cs.scrollbar_gutters(false,state.flow_ends.borrow().get(&n.0).map(|end|end.2).unwrap_or_default())};
                    (
                        (w - cs.border.left - cs.border.right-gutter.left-gutter.right).max(0.0).round(),
                        (h - cs.border.top - cs.border.bottom-gutter.top-gutter.bottom).max(0.0).round(),
                        cs.border.left + gutter.left,
                        cs.border.top + gutter.top,
                    )
                })
            })
        })
    });
    let (ax, ay, w, h) = match rect {
        Some(r) => r,
        None => {
            // No laid-out box yet (the engine hasn't re-laid-out since the style change). Synthesize
            // a border box from the cascade so reads like `clientHeight` reflect explicit sizes.
            match node.and_then(|n| {
                crate::style_query::with_metric_styles(&state, path, |_doc, map| {
                    // Hidden elements generate no boxes, regardless of padding and borders.
                    map.get(&n).filter(|cs| !cs.display_none).map(|cs| {
                        let bw = cs.width.unwrap_or(0.0)
                            + cs.padding.left
                            + cs.padding.right
                            + cs.border.left
                            + cs.border.right;
                        let bh = cs.height.unwrap_or(0.0)
                            + cs.padding.top
                            + cs.padding.bottom
                            + cs.border.top
                            + cs.border.bottom;
                        (bw, bh)
                    })
                })
            }) {
                Some((bw, bh)) if bw > 0.0 || bh > 0.0 => (0.0, 0.0, bw, bh),
                _ => {
                    rv.set_null();
                    return;
                }
            }
        }
    };
    // Both root elements have special offset-parent behavior. Only the
    // scrolling element inherits the dimensions of the viewport scroll area.
    let is_root = node
        .map(|n| {
            let doc = state.doc.borrow();
            match &doc.get(n).data {
                dom::NodeData::Document => true,
                dom::NodeData::Element(e) => {
                    e.tag.eq_ignore_ascii_case("html") || e.tag.eq_ignore_ascii_case("body")
                }
                _ => false,
            }
        })
        .unwrap_or(false);
    let (client_w, client_h, client_left, client_top) = client_box.unwrap_or((w, h, 0., 0.));
    let viewport = is_root
        && node.is_some_and(|id| {
            id == state.doc.borrow().root() || crate::environment::scroll::viewport_owner(scope, id)
        });
    // Offset and client getters never need a walk of the composed subtree.
    // Preserve the full result for callers that request all metrics.
    let revision = state.dom_version.get();
    let cached = node.and_then(|id| state.scroll_extents.borrow().get(&id).copied());
    let (sw, sh) = if !overflow {
        (0., 0.)
    } else if viewport {
        (state.doc_width.get().max(w), state.doc_height.get().max(h))
    } else if let Some((_, width, height)) = cached.filter(|(version, _, _)| *version == revision) {
        (width, height)
    } else {
        // Count a clipping box itself, then propagate only the axes on which
        // its descendants can still contribute to the owner's scrolling area.
        let rects = state.layout_rects.borrow();
        // The scrolling area starts at the padding edge, inside the owner's borders.
        let left = ax + client_left;
        let top = ay + client_top;
        let mut width = client_w;
        let mut height = client_h;
        if let Some(owner) = node {
            // Undo only this owner's visual translation. Pending JS writes have
            // not moved the rects yet, and outer offsets cancel against ax/ay.
            let (dx, dy) = state
                .applied_scroll
                .borrow()
                .get(&owner.0)
                .copied()
                .unwrap_or_default();
            if let Some(&(end_x, end_y, _)) = state.flow_ends.borrow().get(&owner.0) {
                // Column geometry is recorded before scrolling and uses
                // the full set of fragments, including empty trailing space.
                let multicol = crate::style_query::with_metric_styles(&state, path, |_, styles| {
                    styles
                        .get(&owner)
                        .is_some_and(|s| s.column_count.is_some() || s.column_width.is_some())
                });
                width = width.max(if multicol { end_x } else { end_x + dx });
                height = height.max(if multicol { end_y } else { end_y + dy });
            }
            crate::style_query::with_metric_styles(&state, path, |doc, map| {
                let container = map.get(&owner);
                // The grid itself contributes to scrollable overflow, even
                // when its items are smaller than their tracks.
                if let Some(axes) = state.grid_tracks.borrow().get(&owner.0) {
                    let vertical = container
                        .is_some_and(|s| s.writing_mode != style::WritingMode::HorizontalTb);
                    width = width.max(axes[usize::from(vertical)].scroll_extent);
                    height = height.max(axes[usize::from(!vertical)].scroll_extent);
                }
                let ((leftward, upward), (placed_right, placed_bottom)) =
                    container.map(reversed_scroll_axes).unwrap_or_default();
                // Block layout already positions children from the physical
                // start edge in RTL and vertical flows. Do not mirror them twice.
                let physical_blocks = container.is_some_and(|s| {
                    matches!(
                        s.display,
                        style::Display::Block | style::Display::InlineBlock
                    )
                });
                let padding = container.map(|s| s.padding).unwrap_or_default();
                if let (Some(cs), dom::NodeData::Element(el)) = (container, &doc.get(owner).data) {
                    if el.tag == "input" && dom::is_editable_text_field(doc, owner) {
                        let text = environment::input::value(el);
                        let advance = crate::forced_layout::editor_advance(cs, &text);
                        if cs.writing_mode == style::WritingMode::HorizontalTb {
                            width = width.max(advance + padding.left + padding.right);
                        } else {
                            height = height.max(advance + padding.top + padding.bottom);
                        }
                    }
                }
                // Walk the same composed children as layout. A slotted
                // card can extend its inner scroller but must not bypass
                // the clipping boundary on its way to the host.
                let mut slots = std::collections::HashMap::new();
                let mut roots = std::collections::HashSet::new();
                // A positioned descendant contributes only if its containing
                // block belongs to this subtree. Carry that fact down the
                // composed tree, including across shadow and slot boundaries.
                #[derive(Clone, Copy, Default)]
                struct ContainingBlocks {
                    absolute: bool,
                    fixed: bool,
                }
                let mut pending = vec![(
                    owner,
                    (true, true),
                    (left + client_w, top + client_h),
                    true,
                    ContainingBlocks::default(),
                    (f32::INFINITY, f32::INFINITY),
                )];
                while let Some((parent, (x, y), (origin_x, origin_y), direct, mut blocks, limits)) =
                    pending.pop()
                {
                    if let Some(cs) = map.get(&parent).filter(|_| rects.contains_key(&parent.0)) {
                        blocks.fixed |= cs.transform.is_some()
                            || cs.extra_properties.get("contain").is_some_and(|value| {
                                value.split_ascii_whitespace().any(|part| {
                                    matches!(part, "paint" | "layout" | "strict" | "content")
                                })
                            });
                        blocks.absolute |= blocks.fixed || cs.position != style::Position::Static;
                    }
                    let node = doc.get(parent);
                    let children = if let Some(&root) =
                        node.children.iter().find(|&&id| doc.get(id).is_shadow_root)
                    {
                        &doc.get(root).children
                    } else if matches!(&node.data, dom::NodeData::Element(el) if el.tag == "slot") {
                        if let Some(root) = doc.containing_shadow_root(parent) {
                            if roots.insert(root) {
                                doc.assign_slots(root, &mut slots);
                            }
                        }
                        slots.get(&parent).unwrap_or(&node.children)
                    } else {
                        &node.children
                    };
                    for &child in children {
                        match map.get(&child).map(|s| s.position) {
                            Some(style::Position::Absolute) if !blocks.absolute => continue,
                            Some(style::Position::Fixed) if !blocks.fixed => continue,
                            _ => {}
                        }
                        let mut axes = (x, y);
                        let mut clip = limits;
                        let (mut start_x, mut start_y) = (origin_x, origin_y);
                        if let Some(&(rx, ry, rw, rh)) = rects.get(&child.0) {
                            let (rx, ry) = (rx + dx, ry + dy);
                            // Flow layout places margin boxes from the physical
                            // left/top. For reversed axes, project that same
                            // flow offset from the opposite padding and margin
                            // edges. Keep the resulting origin for the subtree,
                            // so descendants contribute their actual near edge.
                            // Positioned boxes already have physical offsets.
                            if parent == owner && (leftward || upward) {
                                if let Some(child_style) = map.get(&child).filter(|s| {
                                    !(physical_blocks
                                        && matches!(
                                            s.display,
                                            style::Display::Block
                                                | style::Display::Flex
                                                | style::Display::Grid
                                        ))
                                        && !matches!(
                                            s.position,
                                            style::Position::Absolute | style::Position::Fixed
                                        )
                                }) {
                                    let m = child_style.margin;
                                    if leftward && !placed_right {
                                        let offset = rx - left - padding.left - m.left;
                                        start_x = rx + rw + offset + padding.right + m.right;
                                    }
                                    if upward && !placed_bottom {
                                        let offset = ry - top - padding.top - m.top;
                                        start_y = ry + rh + offset + padding.bottom + m.bottom;
                                    }
                                }
                            }
                            // Empty border boxes and boxes wholly beyond either
                            // scroll origin cannot enlarge the reachable region.
                            // Their visible descendants can still contribute.
                            let reachable = rw > 0.
                                && rh > 0.
                                && (if leftward {
                                    rx < start_x
                                } else {
                                    rx + rw > left
                                })
                                && (if upward { ry < start_y } else { ry + rh > top });
                            if x && reachable {
                                width = width.max(if leftward {
                                    start_x - rx
                                } else {
                                    let end = map
                                        .get(&child)
                                        .filter(|s| {
                                            direct
                                                && container.is_some_and(|s| s.overflow_scrollport)
                                                && s.display == style::Display::Block
                                                && !matches!(
                                                    s.position,
                                                    style::Position::Absolute
                                                        | style::Position::Fixed
                                                )
                                        })
                                        .map_or(0., |s| s.margin.right.max(0.));
                                    (rx + rw + end).min(limits.0) - left
                                });
                            }
                            if y && reachable {
                                height = height.max(if upward {
                                    start_y - ry
                                } else {
                                    (ry + rh).min(limits.1) - top
                                });
                            }
                            if let Some(style) = map.get(&child) {
                                if style.overflow_scrollport {
                                    axes = (false, false);
                                } else {
                                    let margin = style
                                        .extra_properties
                                        .get("overflow-clip-margin")
                                        .map_or("", String::as_str);
                                    let extra = margin
                                        .split_ascii_whitespace()
                                        .last()
                                        .and_then(|n| n.strip_suffix("px"))
                                        .and_then(|n| n.parse::<f32>().ok())
                                        .unwrap_or(0.);
                                    let inset = |border: f32, padding: f32| {
                                        if margin.starts_with("border-box") {
                                            0.
                                        } else if margin.starts_with("content-box") {
                                            border + padding
                                        } else {
                                            border
                                        }
                                    };
                                    if style
                                        .extra_properties
                                        .get("overflow-x")
                                        .is_some_and(|v| v == "clip")
                                    {
                                        clip.0 = clip.0.min(
                                            rx + rw + extra
                                                - inset(style.border.right, style.padding.right),
                                        );
                                        axes.0 &= clip.0 > rx + rw;
                                    }
                                    if style
                                        .extra_properties
                                        .get("overflow-y")
                                        .is_some_and(|v| v == "clip")
                                    {
                                        clip.1 = clip.1.min(
                                            ry + rh + extra
                                                - inset(style.border.bottom, style.padding.bottom),
                                        );
                                        axes.1 &= clip.1 > ry + rh;
                                    }
                                }
                            }
                        }
                        let node = doc.get(child);
                        if (axes.0 || axes.1)
                            && (!node.children.is_empty()
                                || matches!(&node.data, dom::NodeData::Element(el) if el.tag == "slot"))
                        {
                            // A boxless wrapper forwards the direct block's
                            // end margin to the same scrolling area.
                            let direct = direct && !rects.contains_key(&child.0);
                            pending.push((child, axes, (start_x, start_y), direct, blocks, clip));
                        }
                    }
                }
            });
            state
                .scroll_extents
                .borrow_mut()
                .insert(owner, (revision, width, height));
        }
        (width, height)
    };
    // `offsetTop`/`offsetLeft` are relative to the offsetParent — the nearest positioned ancestor
    // (per CSSOM-View): subtract its border-box origin and its top/left border widths
    // (clientTop/clientLeft). With no positioned ancestor we keep document-absolute coordinates
    // (offsetParent ≈ body at the origin), preserving prior behavior. `ax`/`ay` are the node's
    // document-absolute border-box origin (CSS px), the same space `layout_rects` stores.
    let mut offset_parent = None;
    let (ol, ot) = {
        let rects = state.layout_rects.borrow();
        crate::style_query::with_metric_styles(&state, path, |doc, map| {
            let position = node.and_then(|n| map.get(&n)).map(|cs| cs.position);
            let mut cur = node
                .filter(|_| rect.is_some() && !is_root)
                .and_then(|n| doc.get(n).parent);
            let fixed = position == Some(style::Position::Fixed);
            let mut positioned = None;
            // Client rects include visual scroll translations. Undo them through
            // the offset parent itself. Higher ancestors move both origins alike.
            let applied = state.applied_scroll.borrow();
            let (mut layout_x, mut layout_y) = (ax, ay);
            while let Some(p) = cur {
                if let Some(&(dx, dy)) = applied.get(&p.0) {
                    layout_x += dx;
                    layout_y += dy;
                }
                if matches!(doc.get(p).data, dom::NodeData::Element(_))
                    && map.get(&p).is_some_and(|cs| {
                        cs.transform.is_some()
                            || (!fixed && cs.position != style::Position::Static)
                            || (position == Some(style::Position::Static)
                                && matches!(&doc.get(p).data, dom::NodeData::Element(el)
                                    if matches!(el.tag.as_str(), "td" | "th" | "table")))
                    })
                    && rects.contains_key(&p.0)
                {
                    offset_parent = Some(p);
                    positioned = Some(p);
                    break;
                }
                // A static body is the fallback parent, but its margins
                // do not shift the document coordinate origin.
                if !fixed
                    && matches!(&doc.get(p).data, dom::NodeData::Element(el) if el.tag == "body")
                {
                    offset_parent = Some(p);
                    break;
                }
                cur = doc.get(p).parent;
            }
            match positioned.and_then(|p| rects.get(&p.0).map(|r| (p, *r))) {
                Some((p, (px, py, _, _))) => {
                    let (bl, bt) = map
                        .get(&p)
                        .map(|cs| (cs.border.left, cs.border.top))
                        .unwrap_or((0.0, 0.0));
                    (layout_x - px - bl, layout_y - py - bt)
                }
                None => (layout_x, layout_y),
            }
        })
    };
    let obj = Value::Obj(scope.new_object());
    let mut put = |k: &str, v: f32| {
        let key = k;
        let val = Value::Num(v as f64);
        let _ = scope.member_set(&obj, key, val);
    };
    // Viewport client sizes are handled by the native getters before layout.
    put("ow", w.round());
    put("oh", h.round());
    put("cw", client_w);
    put("ch", client_h);
    put("cl", client_left.round());
    put("ct", client_top.round());
    put("ot", ot.round());
    put("ol", ol.round());
    if overflow {
        put("sw", sw.round());
        put("sh", sh.round());
    }
    let _ = scope.member_set(
        &obj,
        "op",
        Value::Num(offset_parent.map_or(-1.0, |p| p.0 as f64)),
    );
    rv.set(obj);
}

/// `__textContent(id) -> string`
pub(crate) fn prim_text_content(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let s = node
        .map(|n| text_content(&state.doc.borrow(), n))
        .unwrap_or_default();
    let v = js_str(scope, &s);
    rv.set(v);
}

/// `__setTextContent(id, text)`
pub(crate) fn prim_set_text_content(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let text = arg_str(scope, &args, 1);
    let state = host_state(scope);
    if let Some(n) = node {
        state.bump_dom_version(); // invalidate getComputedStyle cache
                                  // For CharacterData nodes, setting textContent/data is a `characterData` mutation; capture
                                  // the old string value first (for `characterDataOldValue`). For elements it replaces the
                                  // subtree (we don't emit a childList record for that simplification).
        let char_old = if state.observers_active.get() {
            match &state.doc.borrow().get(n).data {
                dom::NodeData::Text(t) => Some(("characterData", t.clone())),
                dom::NodeData::Comment(c) => Some(("characterData", c.clone())),
                dom::NodeData::ProcessingInstruction(pi) => {
                    Some(("characterData", pi.data.clone()))
                }
                _ => None,
            }
        } else {
            None
        };
        crate::iframe::detach_subtree(scope, n, false);
        state.note_document_names(n);
        set_text_content(&mut state.doc.borrow_mut(), n, &text);
        environment::remote::exit_if_detached(scope, &state);
        if let Some((_, old)) = char_old {
            state.record_mutation(MutationRec {
                kind: "characterData",
                target: n,
                attr_name: None,
                old_value: Some(old),
                added: Vec::new(),
                removed: Vec::new(),
            });
        }
    }
}

/// `__innerHTML(id) -> string`
pub(crate) fn prim_inner_html(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let s = node
        .map(|n| inner_html(&state.doc.borrow(), n))
        .unwrap_or_default();
    let v = js_str(scope, &s);
    rv.set(v);
}

/// `__outerHTML(id) -> string`
pub(crate) fn prim_outer_html(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let s = node
        .map(|n| outer_html(&state.doc.borrow(), n))
        .unwrap_or_default();
    let v = js_str(scope, &s);
    rv.set(v);
}

/// `__setInnerHTML(id, html)`
pub(crate) fn prim_set_inner_html(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let html = arg_str(scope, &args, 1);
    let state = host_state(scope);
    if let Some(n) = node {
        crate::iframe::detach_subtree(scope, n, false);
        state.bump_dom_version(); // invalidate getComputedStyle cache (subtree replaced)
        state.note_document_names(n);
        let mut doc = state.doc.borrow_mut();
        set_inner_html(&mut doc, n, &html);
        // The last selected option in the entire inserted fragment wins.
        for child in doc.get(n).children.clone().into_iter().rev() {
            if environment::elements::controls::inserted(&mut doc, child) {
                break;
            }
        }
        drop(doc);
        state.note_document_names(n);
        environment::remote::exit_if_detached(scope, &state);
    }
}

/// `__parseHtmlSections(headId, bodyId, html)` — parse a full HTML document string and copy its
/// parsed <head>/<body> children under the given (fresh, detached) head/body nodes. Backs
/// DOMParser.parseFromString(…, "text/html"), which must return an independent document rather than
/// the live one.
pub(crate) fn prim_parse_html_sections(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let head = arg_node(scope, &args, 0);
    let body = arg_node(scope, &args, 1);
    let html = arg_str(scope, &args, 2);
    let state = host_state(scope);
    state.bump_dom_version();
    parse_html_into_sections(&mut state.doc.borrow_mut(), head, body, &html);
    for section in [head, body].into_iter().flatten() {
        state.note_document_names(section);
    }
}

/// `__innerText(id) -> string` — the `innerText`/`outerText` getter (rendered-text algorithm).
pub(crate) fn prim_inner_text(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    // innerText/outerText are HTMLElement-only; leave the return value `undefined` for SVG/MathML.
    let s = node.and_then(|n| crate::style_query::rendered_text(&state, n));
    if let Some(s) = s {
        let v = js_str(scope, &s);
        rv.set(v);
    }
}

/// `__setInnerText(id, text)` — the `innerText` setter (replace children with a rendered fragment).
pub(crate) fn prim_set_inner_text(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let text = arg_str(scope, &args, 1);
    let state = host_state(scope);
    if let Some(n) = node {
        // No-op on SVG/MathML elements (innerText is HTMLElement-only).
        if !inner_text::is_html_element(&state.doc.borrow(), n) {
            return;
        }
        state.bump_dom_version(); // invalidate getComputedStyle cache (subtree replaced)
        state.note_document_names(n);
        inner_text::set_inner_text(&mut state.doc.borrow_mut(), n, &text);
        environment::remote::exit_if_detached(scope, &state);
    }
}

/// `__setOuterText(id, text) -> bool` — the `outerText` setter. Returns `false` when the element has
/// no parent (the JS wrapper then throws `NoModificationAllowedError`).
pub(crate) fn prim_set_outer_text(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let text = arg_str(scope, &args, 1);
    let state = host_state(scope);
    let ok = match node {
        // No-op (but no error) on SVG/MathML elements (outerText is HTMLElement-only).
        Some(n) if !inner_text::is_html_element(&state.doc.borrow(), n) => true,
        Some(n) => {
            state.bump_dom_version();
            state.note_document_names(n);
            inner_text::set_outer_text(&mut state.doc.borrow_mut(), n, &text)
        }
        None => false,
    };
    environment::remote::exit_if_detached(scope, &state);
    rv.set_bool(ok);
}

/// `__getElementById(idStr) -> id | -1`
pub(crate) fn prim_get_element_by_id(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let id = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let found = {
        let d = state.doc.borrow();
        find_by_id(&d, d.root(), &id)
    };
    rv.set_double(found.map(|n| n.0 as f64).unwrap_or(-1.0));
}

fn prim_element_matches(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let selectors = arg_str(scope, &args, 1);
    let state = host_state(scope);
    let snapshot = selectors
        .contains(":target-")
        .then(|| {
            crate::style_query::with_metric_styles(&state, None, style::overflow::with_link_states)
        })
        .flatten();
    let doc = state.doc.borrow();
    match node
        .and_then(|id| style::element_matches(snapshot.as_ref().unwrap_or(&doc), id, &selectors))
    {
        Some(matched) => rv.set_bool(matched),
        None => rv.set_null(),
    }
}

/// `__querySelectorAll(sel) -> [id...]`
pub(crate) fn prim_query_selector_all(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let sel = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let ids = {
        let d = state.doc.borrow();
        query_selector_all(&d, &sel)
    };
    let arr = js_id_array(scope, &ids);
    rv.set(arr);
}

/// `__querySelectorAllWithin(rootId, sel) -> [id...]`
pub(crate) fn prim_query_selector_all_within(
    scope: &mut Ctx,
    args: NativeArgs,
    rv: &mut NativeReturn,
) {
    let root = arg_node(scope, &args, 0);
    let sel = arg_str(scope, &args, 1);
    let state = host_state(scope);
    let ids = match root {
        Some(root) => {
            let d = state.doc.borrow();
            query_within(&d, root, &sel)
        }
        None => Vec::new(),
    };
    let arr = js_id_array(scope, &ids);
    rv.set(arr);
}

/// `__getElementsByTagName(tag) -> [id...]` (whole document)
pub(crate) fn prim_get_elements_by_tag_name(
    scope: &mut Ctx,
    args: NativeArgs,
    rv: &mut NativeReturn,
) {
    let tag = arg_str(scope, &args, 0);
    let state = host_state(scope);
    let mut ids = Vec::new();
    {
        let d = state.doc.borrow();
        collect_by_tag(&d, d.root(), &tag, &mut ids);
    }
    let arr = js_id_array(scope, &ids);
    rv.set(arr);
}

/// `__getElementsByTagNameWithin(rootId, tag) -> [id...]` (excludes root itself)
pub(crate) fn prim_get_elements_by_tag_name_within(
    scope: &mut Ctx,
    args: NativeArgs,
    rv: &mut NativeReturn,
) {
    let root = arg_node(scope, &args, 0);
    let tag = arg_str(scope, &args, 1);
    let state = host_state(scope);
    let mut ids = Vec::new();
    if let Some(root) = root {
        let d = state.doc.borrow();
        for &child in &d.get(root).children {
            collect_by_tag(&d, child, &tag, &mut ids);
        }
    }
    let arr = js_id_array(scope, &ids);
    rv.set(arr);
}

/// `__getElementsByClassName(cls) -> [id...]` (space-separated = all required)
pub(crate) fn prim_get_elements_by_class_name(
    scope: &mut Ctx,
    args: NativeArgs,
    rv: &mut NativeReturn,
) {
    let raw = arg_str(scope, &args, 0);
    let wanted: Vec<String> = raw.split_whitespace().map(|s| s.to_string()).collect();
    let state = host_state(scope);
    let mut ids = Vec::new();
    {
        let d = state.doc.borrow();
        collect_by_class(&d, d.root(), &wanted, &mut ids);
    }
    let arr = js_id_array(scope, &ids);
    rv.set(arr);
}

/// `__documentElementId() -> id | -1` (the root element: `<html>` for HTML, `<svg>`/… for XML)
pub(crate) fn prim_document_element_id(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let state = host_state(scope);
    let found = {
        let d = state.doc.borrow();
        // The document element is the root element child of the Document node — `<html>` for an HTML
        // document, but `<svg>`/`<...>` for an XML document. Return the first Element child of root.
        d.get(d.root())
            .children
            .iter()
            .copied()
            .find(|&c| matches!(d.get(c).data, dom::NodeData::Element(_)))
    };
    rv.set_double(found.map(|n| n.0 as f64).unwrap_or(-1.0));
}

/// `__documentRootId() -> id` — the Document node itself (arena root). Always valid, even when the
/// root element has been replaced/removed, so JS can find the document's children directly.
pub(crate) fn prim_document_root_id(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let root = host_state(scope).doc.borrow().root();
    rv.set_double(root.0 as f64);
}

/// `__bodyId() -> id | -1`
pub(crate) fn prim_body_id(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let state = host_state(scope);
    let found = {
        let d = state.doc.borrow();
        find_by_tag(&d, d.root(), "body")
    };
    rv.set_double(found.map(|n| n.0 as f64).unwrap_or(-1.0));
}

/// `__headId() -> id | -1`
pub(crate) fn prim_head_id(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let state = host_state(scope);
    let found = {
        let d = state.doc.borrow();
        find_by_tag(&d, d.root(), "head")
    };
    rv.set_double(found.map(|n| n.0 as f64).unwrap_or(-1.0));
}

/// `__titleText() -> string`
pub(crate) fn prim_title_text(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let state = host_state(scope);
    let s = {
        let d = state.doc.borrow();
        d.title_element()
            .map(|n| text_content(&d, n))
            .unwrap_or_default()
    };
    let s = s.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let v = js_str(scope, &s);
    rv.set(v);
}

/// Append a JSON string literal (with surrounding quotes) for `s` to `out`.
pub(crate) fn json_escape_into(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `__fetch(url) -> string | null`
///
/// Synchronous network primitive backing JS `fetch()`. Resolves `url` against `globalThis.__pageURL`
/// (absolute URLs pass through unchanged; relative ones are joined onto the page URL), calls the host
/// fetcher, and returns the response body as a string. Returns `null` (JS) on any failure — bad URL,
/// no fetcher result, etc. Runs on the isolate's own worker thread, so the blocking host fetch is
/// fine. Never panics.
pub(crate) fn prim_fetch(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let raw = arg_str(scope, &args, 0);
    // Resolve against the page URL when present (so relative URLs work like other fetches).
    let resolved = {
        let base = host_state(scope).page_url.borrow().clone();
        if base.is_empty() {
            raw.clone()
        } else {
            wurl::resolve(&raw, &base).unwrap_or_else(|| raw.clone())
        }
    };
    if local_file_blocked(scope, &resolved) {
        rv.set_null();
        return;
    }
    let body = (host_state(scope).fetcher)(&resolved).map(|(b, _)| b);
    match body {
        Some(s) => {
            let v = js_str(scope, &s);
            rv.set(v);
        }
        None => rv.set_null(),
    }
}

/// `__request(method, url, body, headersJson) -> string | null`
///
/// Arbitrary-method network primitive backing the rewritten JS `fetch()`. Resolves `url` against
/// `globalThis.__pageURL` (relative URLs join onto the page URL; absolute ones pass through), then
/// calls the host `request_fetcher` with the (method, resolved-url, body, headers-JSON) and returns
/// the response *envelope* JSON string the host produced. Returns `null` (JS) on transport failure
/// or when no request fetcher is installed. Runs on the isolate's own worker thread, so the
/// blocking host request is fine. Never panics.
pub(crate) fn prim_request(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let method = arg_str(scope, &args, 0);
    let raw = arg_str(scope, &args, 1);
    let body = scope
        .typed_array_bytes(&args.get(2))
        .unwrap_or_else(|| arg_str(scope, &args, 2).into_bytes());
    let headers_json = arg_str(scope, &args, 3);
    // Resolve against the page URL when present (so relative URLs work like other fetches).
    let resolved = {
        let base = host_state(scope).page_url.borrow().clone();
        if base.is_empty() {
            raw.clone()
        } else {
            wurl::resolve(&raw, &base).unwrap_or_else(|| raw.clone())
        }
    };
    if local_file_blocked(scope, &resolved) {
        rv.set_null();
        return;
    }
    let envelope = (host_state(scope).request_fetcher)(&method, &resolved, &body, &headers_json);
    match envelope {
        Some(s) => {
            let v = js_str(scope, &s.into_json());
            rv.set(v);
        }
        None => rv.set_null(),
    }
}

/// `__startFetch(method, url, body, headersJson) -> id (number)`
///
/// Non-blocking sibling of `__request` backing the async JS `fetch()`. Resolves `url` against
/// `__pageURL` (on the worker thread, like `__request`), allocates a request id, then spawns a
/// **background thread** that runs the (`Send + Sync`) host `request_fetcher` and `send`s
/// `(id, envelope-or-None)` back over the worker's completion channel. Returns the id to JS
/// immediately so `fetch()` can store its promise resolvers under it. The background thread NEVER
/// touches Lumen; the promise is settled later on the worker thread inside [`drain_event_loop`] via
/// `__resolveFetch`/`__rejectFetch`. Increments the in-flight counter so the drain keeps looping
/// until this completion is pulled.
pub(crate) fn prim_start_fetch(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let method = arg_str(scope, &args, 0);
    let raw = arg_str(scope, &args, 1);
    let body = scope
        .typed_array_bytes(&args.get(2))
        .unwrap_or_else(|| arg_str(scope, &args, 2).into_bytes());
    let headers_json = arg_str(scope, &args, 3);
    // Resolve against the page URL when present (so relative URLs work like other fetches).
    let resolved = {
        let base = host_state(scope).page_url.borrow().clone();
        if base.is_empty() {
            raw.clone()
        } else {
            wurl::resolve(&raw, &base).unwrap_or_else(|| raw.clone())
        }
    };

    if local_file_blocked(scope, &resolved) {
        rv.set_null();
        return;
    }

    let state = host_state(scope);
    let id = state.next_fetch_id.fetch_add(1, Ordering::Relaxed);
    let request_fetcher = Arc::clone(&state.request_fetcher);
    let tx = state.fetch_tx.clone();
    state.in_flight.set(state.in_flight.get() + 1);

    // Thread-per-request: sites fire a bounded handful concurrently, so this is fine. The work is
    // pure host I/O; it never re-enters Lumen. On spawn failure we synchronously deliver `None` so the
    // promise still rejects and the in-flight count is reconciled by the drain.
    let spawned = std::thread::Builder::new()
        .name("js-fetch".to_string())
        .spawn(move || {
            let env = request_fetcher(&method, &resolved, &body, &headers_json);
            let _ = tx.send((id, env));
        });
    if spawned.is_err() {
        let _ = state.fetch_tx.send((id, None));
    }

    rv.set(Value::Num(id as f64));
}

/// `__wsConnect(url, protocols) -> id (number)`
///
/// Backs `new WebSocket(url)`. Allocates a socket id, then asks the host `ws_connector` to spawn a
/// background socket thread (which runs `net::ws_run`). On success the per-socket outgoing sender is
/// stored under the id so `__wsSend`/`__wsClose` can reach the socket; on failure we synthesize an
/// `error` (kind 4) + `close` (kind 3) event so the JS object still fires onerror/onclose. The id is
/// always returned so the JS object can register itself in `__wsRegistry` either way.
pub(crate) fn prim_ws_connect(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let raw = arg_str(scope, &args, 0);
    // Resolve against the page URL when present (so a relative ws path works), like fetch.
    let resolved = {
        let base = host_state(scope).page_url.borrow().clone();
        if base.is_empty() {
            raw.clone()
        } else {
            wurl::resolve(&raw, &base).unwrap_or_else(|| raw.clone())
        }
    };

    let state = host_state(scope);
    let id = state.next_ws_id.fetch_add(1, Ordering::Relaxed);
    let evt_tx = state.ws_evt_tx.clone();
    let protocols = arg_str(scope, &args, 1);
    state.ws_connecting.borrow_mut().insert(id);
    match (state.ws_connector)(resolved, protocols, id, evt_tx) {
        Ok(out_tx) => {
            state.ws_senders.borrow_mut().insert(id, out_tx);
        }
        Err(msg) => {
            // No socket thread: synthesize the error + close so onerror/onclose still fire.
            let _ = state.ws_evt_tx.send((id, 4, msg));
            let _ = state.ws_evt_tx.send((id, 3, "1006:".to_string()));
        }
    }
    rv.set(Value::Num(id as f64));
}

/// `__wsSend(id, kind, payload)` — enqueue an outgoing frame on socket `id`. kind 0 = text,
/// 1 = binary (payload is base64). No-op if the id is unknown (already closed).
pub(crate) fn prim_ws_send(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let id = arg_str(scope, &args, 0).parse::<u64>().unwrap_or(0);
    let kind = arg_str(scope, &args, 1).parse::<u8>().unwrap_or(0);
    let payload = arg_str(scope, &args, 2);
    let state = host_state(scope);
    // Clone the sender out (cheap; `Sender` is `Clone`) so the `RefCell` borrow ends before send.
    let tx = state.ws_senders.borrow().get(&id).cloned();
    if let Some(tx) = tx {
        let _ = tx.send((kind, payload));
    }
}

/// `__wsClose(id)` — ask socket `id` to close and forget its sender (the socket thread exits when
/// its receiver drops / it observes the close command). No-op if the id is unknown.
pub(crate) fn prim_ws_close(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let id = arg_str(scope, &args, 0).parse::<u64>().unwrap_or(0);
    let state = host_state(scope);
    let tx = state.ws_senders.borrow_mut().remove(&id);
    if let Some(tx) = tx {
        let _ = tx.send((2, String::new()));
    }
}

// ---------------------------------------------------------------------------------------------
// Installation: register native primitives on a fresh context.
// ---------------------------------------------------------------------------------------------

/// Define a native function on `target` under `name`.
pub(crate) fn set_fn(
    scope: &mut Ctx,
    target: &Value,
    name: &'static str,
    cb: fn(&mut Ctx, NativeArgs, &mut NativeReturn),
) {
    let global = scope.global_this();
    if scope
        .realm_resource_for_host::<HostContext>(&global)
        .is_none()
    {
        scope.set_realm_resource_for_host(&global, Rc::new(HostContext::current()));
    }
    let func = scope.new_native_fn(
        name,
        0,
        Rc::new(move |scope, _this, args| {
            let _host = scope
                .realm_resource_for_host::<HostContext>(&scope.global_this())
                .map(|host| host.enter());
            let mut rv = NativeReturn::default();
            cb(scope, NativeArgs::new(args), &mut rv);
            rv.finish()
        }),
    );
    if name.starts_with("__") {
        // Host primitives stay in host-only realm storage, out of the page global's reach.
        set_host_value(scope, name, func)
            .unwrap_or_else(|_| panic!("native function installation"));
    } else {
        scope
            .member_set(target, name, func)
            .unwrap_or_else(|_| panic!("native function installation"));
    }
}

/// Install the `__consoleLog` native sink. The native `console` object calls
/// it. On the no-DOM `Runtime::eval` path it is the only thing installed besides timers.
pub(crate) fn install_console_sink(scope: &mut Ctx, global: &Value) -> Result<(), Value> {
    set_fn(scope, global, "__consoleLog", prim_console_log);
    let console = Value::Obj(scope.new_object());
    let log = host_get(scope, "__consoleLog");
    for method in [
        "log",
        "info",
        "warn",
        "error",
        "debug",
        "trace",
        "dir",
        "table",
        "group",
        "groupCollapsed",
    ] {
        scope.member_set(&console, method, log.clone())?;
    }
    set_fn(scope, &console, "clear", |scope, _, _| {
        host_state(scope).console.borrow_mut().clear();
    });
    for method in ["groupEnd", "count", "time", "timeEnd"] {
        set_fn(scope, &console, method, |_, _, _| {});
    }
    let assert = scope.new_native_fn(
        "assert",
        1,
        Rc::new(|scope, _, args| {
            if !args
                .first()
                .is_some_and(|condition| condition.boolean_value(scope))
            {
                let mut rv = NativeReturn::default();
                prim_console_log(
                    scope,
                    NativeArgs::new(args.get(1..).unwrap_or_default()),
                    &mut rv,
                );
                return rv.finish();
            }
            Ok(Value::Undefined)
        }),
    );
    scope.member_set(&console, "assert", assert)?;
    scope.member_set(global, "console", console)
}

/// Canonicalize numeric tokens while retaining quoted text and identifier boundaries.
/// Work on bytes because the syntax being recognized is ASCII; non-ASCII bytes are copied verbatim.
pub(crate) fn normalize_css_numbers(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if matches!(ch, b'\"' | b'\'') {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != ch {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.extend_from_slice(&bytes[start..i]);
            continue;
        }
        let mut end = i;
        if matches!(bytes[end], b'+' | b'-') {
            end += 1;
        }
        let body_start = end;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let whole_digits = end - body_start;
        if end < bytes.len() && bytes[end] == b'.' {
            end += 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
        }
        let has_number = whole_digits > 0 || (end > body_start + 1 && bytes[body_start] == b'.');
        let follows_ident = i > 0 && (bytes[i - 1].is_ascii_alphabetic() || bytes[i - 1] == b'_');
        if has_number && !follows_ident {
            let mut body_end = end;
            if bytes[body_start..end].contains(&b'.') {
                while body_end > body_start && bytes[body_end - 1] == b'0' {
                    body_end -= 1;
                }
                if body_end > body_start && bytes[body_end - 1] == b'.' {
                    body_end -= 1;
                }
            }
            let body = &bytes[body_start..body_end];
            let bare_fraction = bytes[body_start] == b'.';
            if ch == b'-' && !(body == b"0" || (bare_fraction && body.is_empty())) {
                out.push(b'-');
            }
            if bare_fraction {
                out.push(b'0');
            }
            out.extend_from_slice(body);
            i = end;
        } else {
            out.push(ch);
            i += 1;
        }
    }
    // Only complete ASCII tokens changed, so the original UTF-8 boundaries remain intact.
    String::from_utf8(out).expect("CSS numeric normalization preserves UTF-8")
}

/// `__documentNamesVersion()` — see `HostState::document_names_version`.
fn prim_document_names_version(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    rv.set(Value::Num(
        host_state(scope).document_names_version.get() as f64
    ));
}

fn prim_dom_version(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    rv.set(Value::Num(host_state(scope).dom_version.get() as f64));
}

fn prim_cached_node(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    if let Some(node) = arg_node(scope, &args, 0) {
        if let Some(value) = host_state(scope)
            .node_wrappers
            .borrow()
            .get(&node)
            .and_then(|w| w.upgrade())
        {
            rv.set(value);
        }
    }
}

fn prim_cache_node(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    if let Some(node) = arg_node(scope, &args, 0) {
        if let Some(weak) = lumen::embed::WeakObject::new(&args.get(1)) {
            host_state(scope)
                .node_wrappers
                .borrow_mut()
                .insert(node, weak);
        }
    }
}

fn prim_cached_node_ids(scope: &mut Ctx, _args: NativeArgs, rv: &mut NativeReturn) {
    let ids: Vec<_> = host_state(scope)
        .node_wrappers
        .borrow()
        .keys()
        .copied()
        .collect();
    rv.set(js_id_array(scope, &ids));
}

/// Install the node-id DOM primitives onto `globalThis`.
pub(crate) fn install_wrapper_gc(scope: &mut Ctx, global: &Value) {
    let state = host_state(scope);
    scope.set_gc_groups_for_host(
        global,
        Rc::new(move || {
            let doc = state.doc.borrow();
            let mut groups: HashMap<dom::NodeId, Vec<Value>> = HashMap::new();
            state.node_wrappers.borrow_mut().retain(|node, weak| {
                let Some(value) = weak.upgrade() else {
                    return false;
                };
                let mut root = *node;
                while let Some(parent) = doc.get(root).parent {
                    root = parent;
                }
                groups.entry(root).or_default().push(value);
                true
            });
            groups.into_values().collect()
        }),
    );
}

pub(crate) fn install_dom_primitives(scope: &mut Ctx, global: &Value) {
    install_wrapper_gc(scope, global);
    set_fn(scope, global, "__cachedNode", prim_cached_node);
    set_fn(scope, global, "__cacheNode", prim_cache_node);
    set_fn(scope, global, "__cachedNodeIds", prim_cached_node_ids);
    set_fn(scope, global, "__domVersion", prim_dom_version);
    set_fn(
        scope,
        global,
        "__documentNamesVersion",
        prim_document_names_version,
    );
    set_fn(scope, global, "__inputValue", prim_input_value);
    set_fn(scope, global, "__setInputValue", prim_set_input_value);
    if scope
        .realm_value_for_host(global, "browser.detach")
        .is_none()
    {
        let harness = scope
            .member_get(global, "$262")
            .unwrap_or_else(|_| panic!("Lumen host intrinsic"));
        let detach = scope
            .member_get(&harness, "detachArrayBuffer")
            .unwrap_or_else(|_| panic!("detach intrinsic"));
        let object = scope
            .member_get(global, "Object")
            .unwrap_or_else(|_| panic!("Object intrinsic"));
        let descriptor = scope
            .member_get(&object, "getOwnPropertyDescriptor")
            .unwrap_or_else(|_| panic!("descriptor intrinsic"));
        let ab = scope
            .member_get(global, "ArrayBuffer")
            .unwrap_or_else(|_| panic!("ArrayBuffer intrinsic"));
        let proto = scope
            .member_get(&ab, "prototype")
            .unwrap_or_else(|_| panic!("ArrayBuffer prototype"));
        let desc = scope
            .invoke(descriptor, object, &[proto, Value::str("byteLength")])
            .unwrap_or_else(|_| panic!("ArrayBuffer descriptor"));
        let array_buffer_byte_length = scope
            .member_get(&desc, "get")
            .unwrap_or_else(|_| panic!("ArrayBuffer getter"));
        scope.set_realm_value_for_host(global, "browser.detach", detach);
        scope.set_realm_value_for_host(
            global,
            "browser.arrayBufferByteLength",
            array_buffer_byte_length,
        );
    }
    set_fn(scope, global, "__createElement", prim_create_element);
    set_fn(scope, global, "__createText", prim_create_text);
    set_fn(scope, global, "__createComment", prim_create_comment);
    set_fn(scope, global, "__createCData", prim_create_cdata);
    set_fn(
        scope,
        global,
        "__createDocumentNode",
        prim_create_document_node,
    );
    set_fn(
        scope,
        global,
        "__createDocumentFragment",
        prim_create_document_fragment,
    );
    set_fn(
        scope,
        global,
        "__createDocumentType",
        prim_create_document_type,
    );
    set_fn(
        scope,
        global,
        "__createProcessingInstruction",
        prim_create_processing_instruction,
    );
    set_fn(scope, global, "__doctypeInfo", prim_doctype_info);
    set_fn(scope, global, "__piTarget", prim_pi_target);
    set_fn(scope, global, "__cloneNode", prim_clone_node);
    set_fn(scope, global, "__getAttr", prim_get_attr);
    set_fn(scope, global, "__setAttr", prim_set_attr);
    set_fn(scope, global, "__removeAttr", prim_remove_attr);
    set_fn(scope, global, "__attrNames", prim_attr_names);
    set_fn(scope, global, "__cookie", prim_cookie);
    set_fn(scope, global, "__setCookie", prim_set_cookie);
    set_fn(scope, global, "__appendChild", prim_append_child);
    set_fn(scope, global, "__insertBefore", prim_insert_before);
    set_fn(scope, global, "__removeChild", prim_remove_child);
    set_fn(scope, global, "__children", prim_children);
    set_fn(scope, global, "__parent", prim_parent);
    set_fn(scope, global, "__tag", prim_tag);
    set_fn(scope, global, "__namespaceUri", prim_namespace_uri);
    set_fn(scope, global, "__nodeType", prim_node_type);
    set_fn(scope, global, "__rect", prim_rect);
    set_fn(scope, global, "__mediaPlaying", prim_media_playing);
    set_fn(scope, global, "__registerImage", prim_register_image);
    set_fn(scope, global, "__naturalSize", prim_natural_size);
    set_fn(
        scope,
        global,
        "__detachArrayBuffer",
        prim_detach_array_buffer,
    );
    set_fn(scope, global, "__elemMetrics", prim_elem_metrics);
    set_fn(scope, global, "__textContent", prim_text_content);
    set_fn(scope, global, "__setTextContent", prim_set_text_content);
    set_fn(scope, global, "__innerHTML", prim_inner_html);
    set_fn(scope, global, "__outerHTML", prim_outer_html);
    set_fn(scope, global, "__setInnerHTML", prim_set_inner_html);
    set_fn(
        scope,
        global,
        "__parseHtmlSections",
        prim_parse_html_sections,
    );
    set_fn(scope, global, "__innerText", prim_inner_text);
    set_fn(scope, global, "__setInnerText", prim_set_inner_text);
    set_fn(scope, global, "__setOuterText", prim_set_outer_text);
    set_fn(scope, global, "__getElementById", prim_get_element_by_id);
    set_fn(scope, global, "__elementMatches", prim_element_matches);
    set_fn(scope, global, "__querySelectorAll", prim_query_selector_all);
    set_fn(
        scope,
        global,
        "__querySelectorAllWithin",
        prim_query_selector_all_within,
    );
    set_fn(
        scope,
        global,
        "__getElementsByTagName",
        prim_get_elements_by_tag_name,
    );
    set_fn(
        scope,
        global,
        "__getElementsByTagNameWithin",
        prim_get_elements_by_tag_name_within,
    );
    set_fn(
        scope,
        global,
        "__getElementsByClassName",
        prim_get_elements_by_class_name,
    );
    set_fn(
        scope,
        global,
        "__documentElementId",
        prim_document_element_id,
    );
    set_fn(scope, global, "__documentRootId", prim_document_root_id);
    set_fn(scope, global, "__bodyId", prim_body_id);
    set_fn(scope, global, "__headId", prim_head_id);
    set_fn(scope, global, "__titleText", prim_title_text);
    set_fn(scope, global, "__fetch", prim_fetch);
    set_fn(scope, global, "__request", prim_request);
    set_fn(scope, global, "__startFetch", prim_start_fetch);
    set_fn(scope, global, "__wsConnect", prim_ws_connect);
    set_fn(scope, global, "__wsSend", prim_ws_send);
    set_fn(scope, global, "__wsClose", prim_ws_close);
    set_fn(
        scope,
        global,
        "__computedStyleProp",
        prim_computed_style_prop,
    );
    set_fn(
        scope,
        global,
        "__computedStyleNames",
        prim_computed_style_names,
    );
    // Dedicated-worker bridge natives (create a worker context, post across the page<->worker
    // boundary, run worker scripts at top level). Installed on every context so workers can spawn
    // sub-workers.
    crate::worker::register_worker_natives(scope, global);
    // Iframe browsing-context bridge natives (load a frame document into its own context, post
    // across the frame<->parent boundary). Installed on every context so nested iframes work.
    crate::register_iframe_natives(scope, global);
}

pub(super) fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in input.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        let v = val(c)?;
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

pub(super) fn install_base64(ctx: &mut Ctx) -> Result<(), Value> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, encode) in [("btoa", true), ("atob", false)] {
        let f = ctx.new_native_fn(
            name,
            1,
            Rc::new(move |ctx, _, args| {
                let Some(arg) = args.first() else {
                    return Err(ctx.make_error("TypeError", "Expected a string"));
                };
                let text = ctx.coerce_string(arg)?;
                let result = if encode {
                    text.chars()
                        .map(|c| u8::try_from(c).ok())
                        .collect::<Option<Vec<_>>>()
                        .map(|data| base64_encode(&data))
                } else {
                    // HTML forgiving-base64 removes only ASCII whitespace and permits omitted padding.
                    let cleaned: String =
                        text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                    let payload = if cleaned.len().is_multiple_of(4) {
                        cleaned
                            .strip_suffix("==")
                            .or_else(|| cleaned.strip_suffix('='))
                            .unwrap_or(&cleaned)
                    } else {
                        &cleaned
                    };
                    if payload.len() % 4 == 1 || payload.contains('=') {
                        None
                    } else {
                        base64_decode(payload)
                            .map(|bytes| bytes.into_iter().map(char::from).collect())
                    }
                };
                if let Some(s) = result {
                    return Ok(Value::str(s));
                }
                let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
                Err(ctx.construct_value(
                    ctor,
                    &[
                        Value::str("Invalid character"),
                        Value::str("InvalidCharacterError"),
                    ],
                )?)
            }),
        );
        api.builtin(ctx, &g, name, f)?;
    }
    Ok(())
}

#[cfg(test)]
mod lumen_tests {
    use super::normalize_css_numbers;
    use crate::*;

    #[test]
    fn parser_preserves_non_utf8_data_stylesheet_bytes() {
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(|_| None);
        assert_eq!(
            super::fetch_link_css("data:text/css;charset=windows-1252,.caf%E9%7B%7D", &fetcher)
                .as_deref(),
            Some(".café{}")
        );
    }

    #[test]
    fn css_numeric_normalization_preserves_strings_and_units() {
        assert_eq!(
            normalize_css_numbers("+.50px -0.00 2.0 0001 a01 url(\"002.50\") '1.00' 中文.5"),
            "0.5px 0 2 0001 a01 url(\"002.50\") '1.00' 中文0.5"
        );
        assert_eq!(
            normalize_css_numbers("-.0 -.50 +.00 -00.00 1. +. -"),
            "0 -0.5 0 -00 1 +. -"
        );
    }

    #[test]
    fn rust_string_boundary_preserves_astral_private_use_characters() {
        let (_, output) = run_with_dom(
            html::parse("<body></body>"),
            vec![r#"
                document.body.textContent = String.fromCodePoint(0x10f800, 0x10ffff, 0x1f600);
                console.log(document.body.textContent);
                location.hash = String.fromCodePoint(0x10ffff);
                console.log(location.hash);
            "#
            .to_string()],
            "https://example.test/",
        );
        assert!(output[0].error.is_none(), "{:?}", output[0].error);
        assert_eq!(
            output[0].console,
            ["\u{10f800}\u{10ffff}\u{1f600}", "#%F4%8F%BF%BF"]
        );
    }

    #[test]
    fn dom_array_allocation_preserves_constructor_interruption() {
        let control = ExecutionControl::default();
        let mut engine = controlled_engine(&control);
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        let ctor = ctx.member_get(&ctx.global_this(), "Array").ok().unwrap();
        let output = run_operation(ctx, |ctx| {
            control.cancel();
            // The old host path called this constructor and panicked on interruption.
            assert!(ctx.construct_value(ctor, &[Value::Num(1.0)]).is_err());
            Ok(js_id_array(ctx, &[dom::NodeId(0)]))
        });
        assert_eq!(output.error.as_deref(), Some(EXECUTION_STOPPED));
        assert!(output.value.is_none());
    }

    #[test]
    fn dom_arrays_use_the_realms_original_constructor() {
        let (_, output) = run_with_dom(
            html::parse("<body><p>one</p><p>two</p></body>"),
            vec![r#"
                var OriginalArray = Array;
                var bodyId = document.body.__node;
                globalThis.Array = function () { throw new Error('replaced Array'); };
                var children = hostTestBridge.__children(bodyId);
                globalThis.Array = OriginalArray;
                console.log(OriginalArray.isArray(children), children.length);
            "#
            .to_string()],
            "https://example.test/",
        );
        assert!(output[0].error.is_none(), "{:?}", output[0].error);
        assert_eq!(output[0].console, ["true 2"]);
    }

    #[test]
    fn detach_requires_a_real_array_buffer_and_detaches_views() {
        let (_, output) = run_with_dom(
            html::parse("<body></body>"),
            vec![r#"
                var buffer = new ArrayBuffer(4);
                var view = new Uint8Array(buffer);
                console.log(hostTestBridge.__detachArrayBuffer({byteLength: 4}));
                console.log(hostTestBridge.__detachArrayBuffer(buffer), buffer.byteLength, view.length);
            "#
            .to_string()],
            "https://example.test/",
        );
        assert!(output[0].error.is_none(), "{:?}", output[0].error);
        assert_eq!(output[0].console, ["false", "true 0 0"]);
    }
}
