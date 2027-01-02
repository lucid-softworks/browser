//! A minimal, arena-allocated DOM. Nodes are referenced by [`NodeId`] (an index into the
//! arena) rather than by pointer, which keeps the tree `Clone`/`Send` and sidesteps the
//! ownership headaches of a pointer-linked tree in Rust.
//!
//! Phase 0: just the data model. The HTML tree builder (in the `html` crate) populates it.

use indexmap::IndexMap;
use std::sync::Arc;

/// Element attributes, preserving insertion order (the DOM exposes attributes in source / set
/// order via `element.attributes`, `getAttributeNames()`, etc.).
pub type AttrMap = IndexMap<String, String>;

/// Index of a node within a [`Document`]'s arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(pub usize);

#[derive(Debug, Clone, PartialEq)]
pub enum NodeData {
    /// The root document node.
    Document,
    /// An element, e.g. `<div class="x">`.
    Element(ElementData),
    /// A run of text.
    Text(String),
    /// A comment `<!-- ... -->`.
    Comment(String),
    /// A CDATA section `<![CDATA[ ... ]]>` (nodeType 4). Like `Text`, it is `CharacterData`; only
    /// produced via `document.createCDATASection` on an XML document (the HTML parser never emits
    /// one). Its data renders/serializes as text.
    Cdata(String),
    /// A `DocumentFragment` — a parentless container whose children move on insertion.
    DocumentFragment,
    /// A `<!DOCTYPE ...>` node (nodeType 10). Carries the name and the (usually empty) public/system
    /// identifiers. Not rendered; present so `document.doctype` and the ChildNode mixin work.
    DocumentType(DoctypeData),
    /// A processing instruction `<?target data?>` (nodeType 7).
    ProcessingInstruction(ProcessingInstructionData),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DoctypeData {
    pub name: String,
    pub public_id: String,
    pub system_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessingInstructionData {
    pub target: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ElementData {
    /// Dirty input value, separate from the `value` content attribute (the default value).
    pub value: Option<String>,
    pub tag: String,
    pub attrs: AttrMap,
    /// The element's namespace URI. `None` = the HTML namespace (the common case; kept `None` so
    /// existing code and constructors need no change). `Some(uri)` for foreign content (SVG / MathML
    /// elements, or elements created via `createElementNS`), used by namespaced selector matching
    /// (`@namespace` + `ns|tag` / `*|tag` / `|tag`).
    pub namespace: Option<String>,
}

/// True if `id` is an editable text field: a text-like `<input>` (type text/search/email/url/tel/
/// password/number/none) or a `<textarea>`, and not `disabled`/`readonly`. These are the controls
/// that accept typed character input.
pub fn is_editable_text_field(doc: &Document, id: NodeId) -> bool {
    let el = match &doc.get(id).data {
        NodeData::Element(e) => e,
        _ => return false,
    };
    if el.attrs.contains_key("disabled") || el.attrs.contains_key("readonly") {
        return false;
    }
    if el.tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if !el.tag.eq_ignore_ascii_case("input") {
        return el.attrs.get("contenteditable").is_some_and(|value| {
            value.is_empty()
                || value.eq_ignore_ascii_case("true")
                || value.eq_ignore_ascii_case("plaintext-only")
        });
    }
    let ty = el
        .attrs
        .get("type")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ty.as_str(),
        "" | "text" | "search" | "email" | "url" | "tel" | "password" | "number"
    )
}

/// Script preparation uses the same classification for parser-inserted
/// elements, dynamically inserted elements and child documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptType {
    Classic,
    Module,
    ImportMap,
    Data,
}

impl ScriptType {
    /// Classify an ASCII-lowercased script type or MIME essence.
    pub fn from_label(kind: &str) -> Self {
        match kind {
            "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript" => ScriptType::Classic,
            "module" => ScriptType::Module,
            "importmap" => ScriptType::ImportMap,
            _ => ScriptType::Data,
        }
    }
}

impl ElementData {
    pub fn is_image_input(&self) -> bool {
        self.tag.eq_ignore_ascii_case("input")
            && self
                .attrs
                .get("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("image"))
    }

    pub fn script_type(&self) -> ScriptType {
        // Only a literally empty type gets the classic default. An explicit
        // type, even whitespace, takes precedence over the legacy language.
        let kind = match self.attrs.get("type") {
            Some(raw) if raw.is_empty() => return ScriptType::Classic,
            Some(raw) => raw.trim_ascii().to_ascii_lowercase(),
            None => {
                if self.namespace.as_deref() == Some("http://www.w3.org/2000/svg") {
                    return ScriptType::Classic;
                }
                let Some(language) = self.attrs.get("language").filter(|s| !s.is_empty()) else {
                    return ScriptType::Classic;
                };
                // The language token is prefixed as-is, without trimming.
                format!("text/{}", language.to_ascii_lowercase())
            }
        };
        ScriptType::from_label(&kind)
    }

    pub fn current_value(&self) -> Option<&str> {
        self.value
            .as_deref()
            .or_else(|| self.attrs.get("value").map(String::as_str))
    }
    pub fn id(&self) -> Option<&str> {
        self.attrs.get("id").map(String::as_str)
    }
    /// Return the stylesheet URL and whether it belongs to an alternate style set.
    /// An alternate sheet without a title does not define a selectable set.
    pub fn stylesheet_link(&self) -> Option<(&str, bool)> {
        if !self.tag.eq_ignore_ascii_case("link") || self.attrs.contains_key("disabled") {
            return None;
        }
        let mut rel = self.attrs.get("rel")?.split_ascii_whitespace();
        let alternate = rel.clone().any(|r| r.eq_ignore_ascii_case("alternate"));
        if !rel.any(|r| r.eq_ignore_ascii_case("stylesheet"))
            || alternate && self.attrs.get("title").is_none_or(String::is_empty)
            || self
                .attrs
                .get("type")
                .is_some_and(|t| !t.is_empty() && !t.eq_ignore_ascii_case("text/css"))
        {
            return None;
        }
        self.attrs
            .get("href")
            .map(String::as_str)
            .filter(|href| !href.trim().is_empty())
            .map(|href| (href, alternate))
    }
    /// HTML class tokens are separated only by ASCII whitespace.
    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attrs
            .get("class")
            .map(String::as_str)
            .unwrap_or("")
            .split_ascii_whitespace()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub data: NodeData,
    /// HTML custom element identity is fixed on creation. Mutating the
    /// content attribute afterwards must not change upgrade or clone behavior.
    pub is_value: Option<Box<str>>,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    /// Rendered under its host, but excluded from the host's light DOM.
    pub is_shadow_root: bool,
    /// None follows the checked attribute. Some records dirty checkedness,
    /// including an explicit false on an initially unchecked control.
    pub checkedness: Option<bool>,
    pub indeterminate: bool,
    /// Current option selectedness, independent of its default attribute.
    pub selectedness: Option<bool>,
    pub option_dirty: bool,
    /// Length constraints apply only after a user edit, not a value setter.
    pub value_user_edited: bool,
}

// Structural sharing keeps a render snapshot proportional to the number of pages,
// even when a long-lived script has detached many subtrees. Node IDs never move.
const PAGE_SIZE: usize = 128;
mod select;
pub mod stream;

/// A generated scroll control has an originating element but no DOM node
/// of its own. Marker groups and their children share a scroll container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollControl {
    Group(NodeId),
    Marker { owner: NodeId, target: NodeId },
    Button { owner: NodeId, index: usize },
}

/// Live Web Animations endpoints. A missing endpoint uses the
/// underlying cascaded value, which can change even while paused.
#[derive(Debug, Clone)]
pub struct KeyframeSample {
    pub endpoints: [Option<String>; 2],
    pub additive: [bool; 2],
    pub progress: f32,
}

/// An arena of nodes. Node 0 is always the [`NodeData::Document`] root.
#[derive(Debug, Clone, Default)]
pub struct Document {
    /// Relative positions of links in scroll-target groups during selector matching.
    pub scroll_link_states: Arc<IndexMap<NodeId, std::cmp::Ordering>>,
    /// Logical block-start, inline-start, inline-end and block-end availability.
    pub scroll_column_target: Arc<IndexMap<NodeId, usize>>,
    pub scroll_button_enabled: Arc<IndexMap<NodeId, [bool; 4]>>,
    pub focused_scroll_control: Option<ScrollControl>,
    pub hovered_scroll_control: Option<ScrollControl>,
    /// The selected originating element of each scroller's marker group.
    pub scroll_marker_targets: Arc<IndexMap<NodeId, NodeId>>,
    pub keyframe_samples: Arc<IndexMap<NodeId, IndexMap<String, KeyframeSample>>>,
    /// Current CSS transition samples, separate from author declarations.
    pub transition_samples: Arc<IndexMap<NodeId, IndexMap<String, String>>>,
    /// CSSOM disabled flags on owner-backed stylesheets. Disabling a
    /// sheet changes neither the owner's attributes nor its source text.
    pub disabled_stylesheets: Arc<indexmap::IndexSet<NodeId>>,
    /// Script registrations take precedence over author @property rules.
    pub registered_properties: Arc<Vec<css::PropertyRule>>,
    /// Set by the HTML parser. Editing the doctype later cannot change the mode.
    pub quirks_mode: bool,
    /// XML parsing preserves the case of element names, including in XHTML.
    pub is_xml: bool,
    /// Encoding selected when parsing a byte stream, independent of later meta edits.
    pub source_encoding: Option<&'static str>,
    /// A single language tag supplied by the HTTP Content-Language header.
    pub content_language: Option<Arc<str>>,
    /// Referrer policy supplied by the navigation response.
    pub referrer_policy: Option<Arc<str>>,
    /// Image constructor nodes can request a resource before insertion. The
    /// revision distinguishes consecutive assignments, even to the same URL.
    pub constructed_images: Arc<IndexMap<NodeId, u64>>,
    /// Constructed sheets are mirrored in the document head, but their
    /// rules belong to the adopting shadow root.
    pub adopted_sheet_roots: Arc<IndexMap<NodeId, NodeId>>,
    /// Embedding elements with a live document, keyed by the declared
    /// source. Failed objects and raster images use normal fallback/image layout.
    pub embedded_documents: Arc<IndexMap<NodeId, String>>,
    /// Element designated by the most recent fragment navigation.
    fragment_target: Option<std::num::NonZeroU32>,
    /// Elements currently in the popover showing state.
    pub open_popovers: Arc<indexmap::IndexSet<NodeId>>,
    /// Element occupying the document's fullscreen top layer.
    pub fullscreen_element: Option<NodeId>,
    /// Dialogs currently shown with showModal(), excluding modeless open dialogs.
    pub modal_dialogs: Arc<indexmap::IndexSet<NodeId>>,
    /// Explicit video play/pause requests, separate from content attributes.
    pub media_playing: Arc<IndexMap<NodeId, bool>>,
    pub media_streams: Arc<IndexMap<NodeId, Arc<std::sync::Mutex<stream::Stream>>>>,
    /// Native window support and the selected video for this document.
    pub picture_in_picture_enabled: bool,
    pub picture_in_picture: Option<(NodeId, u64)>,
    // The first href and target can come from different base elements.
    // Store node IDs, not resolved URLs: history can change the document URL.
    base_nodes: std::sync::OnceLock<[Option<NodeId>; 2]>,
    pages: Vec<Arc<Vec<Node>>>,
    len: usize,
}

impl Document {
    pub fn new() -> Self {
        let mut doc = Self::default();
        doc.alloc(NodeData::Document, None);
        doc
    }

    /// The document root, always [`NodeId`]`(0)`.
    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    /// HTML base elements affect only their own document tree. Reflected
    /// link and image URLs often ask for this many times between mutations.
    fn base_nodes(&self) -> &[Option<NodeId>; 2] {
        self.base_nodes.get_or_init(|| {
            let mut found = [None; 2];
            let mut pending = vec![self.root()];
            while let Some(id) = pending.pop() {
                let node = self.get(id);
                if node.is_shadow_root {
                    continue;
                }
                if let NodeData::Element(el) = &node.data {
                    if el
                        .namespace
                        .as_deref()
                        .is_none_or(|ns| ns == "http://www.w3.org/1999/xhtml")
                    {
                        if el.tag == "template" {
                            continue;
                        }
                        if el.tag == "base" {
                            for (slot, name) in found.iter_mut().zip(["href", "target"]) {
                                if slot.is_none() && el.attrs.contains_key(name) {
                                    *slot = Some(id);
                                }
                            }
                            if found.iter().all(Option::is_some) {
                                break;
                            }
                        }
                    }
                }
                pending.extend(node.children.iter().rev().copied());
            }
            found
        })
    }

    pub fn base_href(&self) -> Option<&str> {
        self.base_value(self.base_nodes()[0]?, "href")
    }

    pub fn base_target(&self) -> Option<&str> {
        self.base_value(self.base_nodes()[1]?, "target")
    }

    fn base_value(&self, id: NodeId, name: &str) -> Option<&str> {
        let NodeData::Element(el) = &self.get(id).data else {
            return None;
        };
        el.attrs.get(name).map(String::as_str)
    }

    /// A matching ID anywhere in the document wins over the first
    /// legacy HTML anchor with the same name, regardless of tree order.
    pub fn find_fragment(&self, fragment: &str) -> Option<NodeId> {
        if fragment.is_empty() {
            return None;
        }
        let mut anchor = None;
        let mut pending = vec![self.root()];
        while let Some(id) = pending.pop() {
            let node = self.get(id);
            if let NodeData::Element(el) = &node.data {
                if el.id() == Some(fragment) {
                    return Some(id);
                }
                if anchor.is_none()
                    && el.tag == "a"
                    && el
                        .namespace
                        .as_deref()
                        .is_none_or(|ns| ns == "http://www.w3.org/1999/xhtml")
                    && el.attrs.get("name").is_some_and(|name| name == fragment)
                {
                    anchor = Some(id);
                }
            }
            pending.extend(node.children.iter().rev().copied());
        }
        anchor
    }

    // Node zero is the document, so it can never be a fragment target.
    // Keep this optional index in the document header's existing padding.
    pub fn fragment_target(&self) -> Option<NodeId> {
        self.fragment_target.map(|id| NodeId(id.get() as usize))
    }

    pub fn set_fragment_target(&mut self, target: Option<NodeId>) {
        self.fragment_target =
            target.and_then(|id| u32::try_from(id.0).ok().and_then(std::num::NonZeroU32::new));
    }

    pub fn stylesheet_root(&self, id: NodeId) -> Option<NodeId> {
        self.adopted_sheet_roots
            .get(&id)
            .copied()
            .or_else(|| self.containing_shadow_root(id))
    }

    /// Assign light children in source order to the first slot of each name.
    /// A nested shadow tree owns its own slots. Its host's light children may
    /// themselves be slots that forward content from the current tree.
    pub fn assign_slots(
        &self,
        root: NodeId,
        slots: &mut std::collections::HashMap<NodeId, Vec<NodeId>>,
    ) {
        let Some(host) = self.get(root).parent else {
            return;
        };
        let children = &self.get(host).children;
        let mut first = std::collections::HashMap::new();
        let mut pending: Vec<_> = self.get(root).children.iter().rev().copied().collect();
        while let Some(id) = pending.pop() {
            if id.0 >= self.len() {
                continue;
            }
            let node = self.get(id);
            if node.is_shadow_root {
                continue;
            }
            if let NodeData::Element(el) = &node.data {
                if el.tag == "template" {
                    continue;
                }
                if el.tag == "slot" && el.namespace.is_none() {
                    first
                        .entry(el.attrs.get("name").map_or("", String::as_str))
                        .or_insert(id);
                }
            }
            pending.extend(node.children.iter().rev().copied());
        }
        if first.is_empty() {
            return;
        }
        for &id in children {
            if id.0 >= self.len() || self.get(id).is_shadow_root {
                continue;
            }
            let name = match &self.get(id).data {
                NodeData::Element(el) => el.attrs.get("slot").map_or("", String::as_str),
                NodeData::Text(_) | NodeData::Cdata(_) => "",
                _ => continue,
            };
            if let Some(&slot) = first.get(name) {
                slots.entry(slot).or_default().push(id);
            }
        }
    }

    /// Return a snapshot in tree order. Flattening follows forwarded slots
    /// and substitutes fallback slottables only inside a shadow tree.
    pub fn assigned_nodes(&self, slot: NodeId, flatten: bool) -> Vec<NodeId> {
        let Some(root) = self.containing_shadow_root(slot) else {
            return vec![];
        };
        let mut slots = std::collections::HashMap::new();
        self.assign_slots(root, &mut slots);
        if !flatten {
            return slots.remove(&slot).unwrap_or_default();
        }
        let mut roots = std::collections::HashSet::from([root]);
        let mut pending = vec![slot];
        let mut result = vec![];
        while let Some(id) = pending.pop() {
            let node = self.get(id);
            if node.is_shadow_root {
                continue;
            }
            if matches!(&node.data,NodeData::Element(el) if el.tag=="slot" && el.namespace.is_none())
            {
                if let Some(root) = self.containing_shadow_root(id) {
                    if roots.insert(root) {
                        self.assign_slots(root, &mut slots);
                    }
                    let children = slots.get(&id).unwrap_or(&node.children);
                    pending.extend(children.iter().rev().copied());
                    continue;
                }
            }
            if matches!(
                node.data,
                NodeData::Element(_) | NodeData::Text(_) | NodeData::Cdata(_)
            ) {
                result.push(id);
            }
        }
        result
    }

    pub fn containing_shadow_root(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.get(id);
            if node.is_shadow_root {
                return Some(id);
            }
            id = node.parent?;
        }
    }

    pub fn get(&self, id: NodeId) -> &Node {
        &self.pages[id.0 / PAGE_SIZE][id.0 % PAGE_SIZE]
    }

    pub fn get_mut(&mut self, id: NodeId) -> &mut Node {
        self.base_nodes.take();
        &mut Arc::make_mut(&mut self.pages[id.0 / PAGE_SIZE])[id.0 % PAGE_SIZE]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// A cheap sufficient check for unchanged snapshots. All node writes
    /// go through copy-on-write pages, including writes to detached nodes.
    pub fn shares_snapshot(&self, other: &Self) -> bool {
        self.len == other.len
            && self.same_document_state(other)
            && self
                .pages
                .iter()
                .zip(&other.pages)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }

    fn same_document_state(&self, other: &Self) -> bool {
        self.fragment_target == other.fragment_target
            && self.hovered_scroll_control == other.hovered_scroll_control
            && Arc::ptr_eq(&self.scroll_column_target, &other.scroll_column_target)
            && Arc::ptr_eq(&self.scroll_button_enabled, &other.scroll_button_enabled)
            && self.focused_scroll_control == other.focused_scroll_control
            && Arc::ptr_eq(&self.scroll_marker_targets, &other.scroll_marker_targets)
            && Arc::ptr_eq(&self.registered_properties, &other.registered_properties)
            && Arc::ptr_eq(&self.disabled_stylesheets, &other.disabled_stylesheets)
            && Arc::ptr_eq(&self.open_popovers, &other.open_popovers)
            && self.fullscreen_element == other.fullscreen_element
            && Arc::ptr_eq(&self.modal_dialogs, &other.modal_dialogs)
            && self.quirks_mode == other.quirks_mode
            && self.is_xml == other.is_xml
            && self.source_encoding == other.source_encoding
            && self.content_language == other.content_language
            && self.referrer_policy == other.referrer_policy
            && self.picture_in_picture == other.picture_in_picture
            && self.picture_in_picture_enabled == other.picture_in_picture_enabled
            && Arc::ptr_eq(&self.constructed_images, &other.constructed_images)
            && Arc::ptr_eq(&self.embedded_documents, &other.embedded_documents)
            && Arc::ptr_eq(&self.media_playing, &other.media_playing)
            && Arc::ptr_eq(&self.media_streams, &other.media_streams)
    }

    /// Compare snapshots of one arena, skipping untouched copy-on-write pages.
    /// An insertion or removal always changes an existing connected parent's
    /// child list. Detached allocations alone cannot change the rendered tree.
    /// Return None when document state changes or the edit exceeds the budget.
    pub fn connected_changes(&self, old: &Self, limit: usize) -> Option<Vec<NodeId>> {
        if self.len < old.len || !self.same_document_state(old) {
            return None;
        }
        let mut changed = Vec::new();
        for (page, (a, b)) in old.pages.iter().zip(&self.pages).enumerate() {
            if Arc::ptr_eq(a, b) {
                continue;
            }
            for (slot, (before, after)) in a.iter().zip(b.iter()).enumerate() {
                if before == after {
                    continue;
                }
                let id = NodeId(page * PAGE_SIZE + slot);
                if !old.in_document(id) && !self.in_document(id) {
                    continue;
                }
                if changed.len() == limit {
                    return None;
                }
                changed.push(id);
            }
        }
        Some(changed)
    }

    /// Whether this node's parent chain reaches the document root.
    pub fn in_document(&self, mut id: NodeId) -> bool {
        for _ in 0..self.len {
            if id == self.root() {
                return true;
            }
            if id.0 >= self.len {
                return true;
            }
            let Some(parent) = self.get(id).parent else {
                return false;
            };
            id = parent;
        }
        // Treat invalid parent cycles as connected so they cannot hide edits.
        true
    }

    /// Drop any child/parent references that point outside the arena. Page JS (via the engine's
    /// DOM bindings) can, in pathological cases, leave a stale or garbage node id in a `children`
    /// list; walking it later would panic with an out-of-bounds index. Call this once after
    /// scripts run, before layout/paint, so the renderer only ever sees valid ids. O(nodes).
    pub fn prune_invalid(&mut self) {
        let len = self.len;
        for page in &mut self.pages {
            // Scanning a valid shared page must not trigger a copy.
            if page.iter().any(|node| {
                node.parent.is_some_and(|p| p.0 >= len) || node.children.iter().any(|c| c.0 >= len)
            }) {
                for node in Arc::make_mut(page) {
                    node.children.retain(|c| c.0 < len);
                    node.parent = node.parent.filter(|p| p.0 < len);
                }
            }
        }
    }

    pub fn input_checked(&self, id: NodeId) -> bool {
        let node = self.get(id);
        node.checkedness.unwrap_or_else(
            || matches!(&node.data, NodeData::Element(e) if e.attrs.contains_key("checked")),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Allocate a node (without linking it as anyone's child) and return its id.
    pub fn alloc(&mut self, data: NodeData, parent: Option<NodeId>) -> NodeId {
        let id = NodeId(self.len);
        if self.len.is_multiple_of(PAGE_SIZE) {
            self.pages.push(Arc::new(Vec::new()));
        }
        Arc::make_mut(self.pages.last_mut().unwrap()).push(Node {
            is_value: match &data {
                NodeData::Element(e) if e.namespace.is_none() => {
                    e.attrs.get("is").map(|v| v.as_str().into())
                }
                _ => None,
            },
            data,
            parent,
            children: Vec::new(),
            is_shadow_root: false,
            checkedness: None,
            indeterminate: false,
            selectedness: None,
            option_dirty: false,
            value_user_edited: false,
        });
        self.len += 1;
        id
    }

    /// The first HTML title in tree order. A standalone SVG document
    /// takes its title from a direct child of the root SVG instead.
    pub fn title_element(&self) -> Option<NodeId> {
        const SVG: &str = "http://www.w3.org/2000/svg";
        let root = self
            .get(self.root())
            .children
            .iter()
            .copied()
            .find(|&id| matches!(self.get(id).data, NodeData::Element(_)))?;
        if matches!(&self.get(root).data, NodeData::Element(e) if e.tag == "svg" && e.namespace.as_deref() == Some(SVG))
        {
            return self.get(root).children.iter().copied().find(|&id| matches!(&self.get(id).data, NodeData::Element(e) if e.tag == "title" && e.namespace.as_deref() == Some(SVG)));
        }
        let mut pending = vec![self.root()];
        while let Some(id) = pending.pop() {
            let node = self.get(id);
            if matches!(&node.data, NodeData::Element(e) if e.tag == "title" && e.namespace.as_deref().is_none_or(|ns| ns == "http://www.w3.org/1999/xhtml"))
            {
                return Some(id);
            }
            pending.extend(node.children.iter().rev().copied());
        }
        None
    }

    /// Allocate `data` as a child of `parent`, linking both directions.
    pub fn append_child(&mut self, parent: NodeId, data: NodeData) -> NodeId {
        let id = self.alloc(data, Some(parent));
        self.get_mut(parent).children.push(id);
        id
    }

    /// Convenience: create an element child.
    pub fn append_element(&mut self, parent: NodeId, tag: &str) -> NodeId {
        self.append_child(
            parent,
            NodeData::Element(ElementData {
                value: None,
                tag: tag.to_string(),
                attrs: Default::default(),
                namespace: None,
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_tokens_preserve_non_breaking_spaces() {
        let mut doc = Document::new();
        let id = doc.append_element(doc.root(), "div");
        let NodeData::Element(el) = &mut doc.get_mut(id).data else {
            unreachable!()
        };
        el.attrs.insert("class".into(), " a\u{a0}b\x0cc\td ".into());
        assert_eq!(el.classes().collect::<Vec<_>>(), ["a\u{a0}b", "c", "d"]);
    }

    #[test]
    fn disabling_a_sheet_invalidates_layout_without_changing_node_pages() {
        let mut doc = Document::new();
        let sheet = doc.append_element(doc.root(), "style");
        let enabled = doc.clone();
        Arc::make_mut(&mut doc.disabled_stylesheets).insert(sheet);
        assert!(Arc::ptr_eq(&doc.pages[0], &enabled.pages[0]));
        assert!(!doc.shares_snapshot(&enabled));
        assert!(doc.connected_changes(&enabled, 10).is_none());
    }

    #[test]
    fn snapshots_share_unchanged_pages_and_isolate_mutations() {
        let mut doc = Document::new();
        for _ in 0..PAGE_SIZE * 2 {
            doc.append_element(doc.root(), "div");
        }
        let mut snapshot = doc.clone();
        snapshot.prune_invalid();
        assert!(snapshot.shares_snapshot(&doc));
        let mut edited = snapshot.clone();
        edited.get_mut(NodeId(PAGE_SIZE)).parent = None;
        assert!(!edited.shares_snapshot(&doc));
        let mut requested = doc.clone();
        Arc::make_mut(&mut requested.constructed_images).insert(NodeId(1), 1);
        assert!(!requested.shares_snapshot(&doc));
        assert!(Arc::ptr_eq(&snapshot.pages[0], &doc.pages[0]));
        let appended = doc.append_element(doc.root(), "p");
        assert_eq!(snapshot.len(), appended.0);
        assert_eq!(snapshot.get(snapshot.root()).children.len(), PAGE_SIZE * 2);
        assert!(Arc::ptr_eq(&snapshot.pages[1], &doc.pages[1]));
        snapshot.get_mut(NodeId(PAGE_SIZE)).parent = Some(appended);
        snapshot.prune_invalid();
        assert_eq!(snapshot.get(NodeId(PAGE_SIZE)).parent, None);
        assert_eq!(doc.get(NodeId(PAGE_SIZE)).parent, Some(doc.root()));
    }

    #[test]
    fn connected_changes_skip_detached_nodes_and_track_attachments() {
        let mut doc = Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let old = doc.clone();
        let text = doc.alloc(NodeData::Text("pending".into()), None);
        assert_eq!(doc.connected_changes(&old, 0), Some(vec![]));
        doc.get_mut(text).parent = Some(parent);
        doc.get_mut(parent).children.push(text);
        assert_eq!(doc.connected_changes(&old, 0), None);
        assert_eq!(doc.connected_changes(&old, 1), Some(vec![parent]));
        let old = doc.clone();
        doc.get_mut(text).data = NodeData::Text("edited".into());
        assert_eq!(doc.connected_changes(&old, 1), Some(vec![text]));
        Arc::make_mut(&mut doc.modal_dialogs).insert(parent);
        assert_eq!(doc.connected_changes(&old, 1), None);
    }

    #[test]
    fn builds_a_small_tree() {
        let mut doc = Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        doc.append_child(body, NodeData::Text("hi".into()));

        assert_eq!(doc.get(root).children, vec![html]);
        assert_eq!(doc.get(html).children, vec![body]);
        assert_eq!(doc.get(body).children.len(), 1);
        assert_eq!(doc.get(body).parent, Some(html));
    }
}
