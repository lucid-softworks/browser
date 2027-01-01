//! Document and subtree queries. Keep snapshot results alive independently
//! of later DOM mutations. Live queries capture only arena IDs and strings.
use super::*;
use creation::document::wrap;
use dom::{NodeData, NodeId};
use lumen::embed::WeakObject;

pub(crate) fn scoped(ctx: &mut Ctx, root: NodeId, ids: Vec<NodeId>) -> Js<Vec<NodeId>> {
    let shadows = host_get(ctx, "__shadowRootIds");
    if matches!(shadows, Undefined | Null) {
        return Ok(ids);
    }
    let state = host_state(ctx);
    let mut out = Vec::new();
    'nodes: for id in ids {
        let mut current = Some(id);
        while let Some(n) = current {
            if n == root {
                break;
            }
            if ctx
                .member_get(&shadows, &n.0.to_string())?
                .boolean_value(ctx)
            {
                continue 'nodes;
            }
            current = state.doc.borrow().get(n).parent;
        }
        out.push(id)
    }
    Ok(out)
}
// All query methods in one realm share a single entry. The realm roots
// the current handler separately, so native callbacks never retain JS objects.
struct QueryCache {
    entry: RefCell<Option<Rc<SnapshotKey>>>,
    snapshots: RefCell<Vec<Snapshot>>,
    cursor: Cell<usize>,
}

impl QueryCache {
    fn for_realm(ctx: &mut Ctx) -> Rc<Self> {
        let global = ctx.global_this();
        if let Some(cache) = ctx.realm_resource_for_host::<Self>(&global) {
            return cache;
        }
        let cache = Rc::new(Self {
            entry: RefCell::default(),
            snapshots: RefCell::default(),
            cursor: Cell::new(0),
        });
        ctx.set_realm_resource_for_host(&global, cache.clone());
        cache
    }
}

struct SnapshotKey {
    owner: std::rc::Weak<HostState>,
    version: u64,
    root: NodeId,
    selector: String,
    list: SnapshotList,
}

// Each proxy keeps its handler alive. A slot can be reused only after
// every list exposing these IDs (and the realm cache) has released it.
struct Snapshot {
    handler: WeakObject,
    ids: Vec<NodeId>,
}

impl QueryCache {
    fn register(&self, handler: WeakObject, ids: Vec<NodeId>) -> Option<u32> {
        let mut entries = self.snapshots.borrow_mut();
        // Incrementally sweep instead of walking every retained list when
        // a document keeps many old query results alive.
        for _ in 0..entries.len().min(4) {
            let slot = self.cursor.get();
            self.cursor.set((slot + 1) % entries.len());
            if entries[slot].handler.upgrade().is_none() {
                entries[slot] = Snapshot { handler, ids };
                return u32::try_from(slot).ok();
            }
        }
        let slot = u32::try_from(entries.len()).ok()?;
        entries.push(Snapshot { handler, ids });
        Some(slot)
    }
}

pub(super) fn snapshot_len(ctx: &Ctx, slot: u32) -> Option<usize> {
    let cache = ctx.realm_resource_for_host::<QueryCache>(&ctx.global_this())?;
    let entries = cache.snapshots.borrow();
    Some(entries.get(slot as usize)?.ids.len())
}

pub(super) fn snapshot_record(ctx: &mut Ctx, slot: u32) -> Js {
    let cache = QueryCache::for_realm(ctx);
    let entries = cache.snapshots.borrow();
    let entry = entries
        .get(slot as usize)
        .ok_or_else(|| ctx.make_error("TypeError", "Invalid NodeList"))?;
    let handler = entry
        .handler
        .upgrade()
        .ok_or_else(|| ctx.make_error("TypeError", "Detached NodeList"))?;
    // The handler is private and has a null-terminated intrinsic prototype
    // chain. No author code can run while materializing this array.
    if matches!(ctx.member_get(&handler, "items")?, Undefined) {
        let array = primitives::js_id_array(ctx, &entry.ids);
        ctx.member_set(&handler, "items", array)?;
    }
    Ok(handler)
}

struct SnapshotList {
    realm: HandleRealm,
    prototype: WeakObject,
    constructor: WeakObject,
    handler: WeakObject,
    kind: u8,
    index: u32,
}

impl SnapshotList {
    fn create(&self, ctx: &mut Ctx) -> Js {
        let proto = self.prototype.upgrade().expect("NodeList prototype");
        let target = self.realm.target(&proto, self.kind, self.index);
        ctx.construct_value(
            self.constructor.upgrade().expect("Proxy constructor"),
            &[target, self.handler.upgrade().expect("NodeList handler")],
        )
    }
}

fn select(ctx: &mut Ctx, cache: &QueryCache, id: NodeId, selector: &str, all: bool) -> Js {
    // A prewarmed realm installs these methods before it binds the real
    // page. Always consult the current host state, even on a cache hit.
    let state = host_state(ctx);
    let version = state.dom_version.get();
    // Keep a single immutable snapshot per realm. Each call still returns
    // a fresh NodeList, with independent own properties and prototype.
    // Attaching a shadow tree bumps the DOM version. Only store snapshots
    // from unshadowed documents, and check the generation before reusing one.
    if all {
        let entry = cache.entry.borrow().clone();
        if let Some(k) = entry.filter(|k| {
            k.version == version
                && std::ptr::eq(k.owner.as_ptr(), Rc::as_ptr(&state))
                && k.root == id
                && (k.selector == selector
                    || (!selector.contains('\\') && k.selector == selector.trim()))
        }) {
            return k.list.create(ctx);
        }
    }
    let unshadowed = matches!(host_get(ctx, "__shadowRootIds"), Undefined | Null);
    let reusable = all && unshadowed;
    let snapshot = {
        let links = selector
            .contains(":target-")
            .then(|| {
                crate::style_query::with_metric_styles(
                    &state,
                    None,
                    style::overflow::with_link_states,
                )
            })
            .flatten();
        let borrowed = state.doc.borrow();
        let doc = links.as_ref().unwrap_or(&borrowed);
        let target = doc.fragment_target();
        if !all && unshadowed {
            style::query_first(&doc, id, selector, target)
        } else if reusable && id == doc.root() {
            state
                .query_index
                .borrow_mut()
                .query(&doc, version, selector, target)
        } else {
            style::query_snapshot(&doc, id, selector, target)
        }
    }
    .ok_or_else(|| environment::exception(ctx, "SyntaxError", "Invalid selector"))?;
    let ids = scoped(ctx, id, snapshot.nodes)?;
    if !all {
        return if let Some(n) = ids.first() {
            wrap(ctx, *n)
        } else {
            Ok(Null)
        };
    }
    // Store arena IDs just like live HTML collections. Materialize element
    // wrappers only on indexed access, enumeration or iteration.
    // Zero means empty. A single ID fits in the target's native slot.
    let inline = match ids.as_slice() {
        [] => Some(0),
        [id] => u32::try_from(id.0).ok().and_then(|n| n.checked_add(1)),
        _ => None,
    };
    let (kind, index, handler) = if let Some(index) = inline {
        let key = if index == 0 {
            "collections.compact"
        } else {
            "collections.indexed"
        };
        (NODE_LIST_HANDLE, index, root(ctx, key))
    } else {
        let handler = ctx.new_object_with_proto(&root(ctx, "collections.indexed"));
        let slot = cache
            .register(WeakObject::new(&handler).unwrap(), ids)
            .ok_or_else(|| ctx.make_error("RangeError", "Too many live NodeLists"))?;
        (SNAPSHOT_HANDLE, slot, handler)
    };
    let list = SnapshotList {
        realm: HandleRealm::current(ctx),
        prototype: WeakObject::new(&root(ctx, "NodeList")).unwrap(),
        constructor: WeakObject::new(&root(ctx, "collections.proxy")).unwrap(),
        handler: WeakObject::new(&handler).unwrap(),
        kind,
        index,
    };
    let result = list.create(ctx)?;
    if reusable && snapshot.tree_only {
        let key = if selector.contains('\\') {
            selector
        } else {
            selector.trim()
        };
        *cache.entry.borrow_mut() = Some(Rc::new(SnapshotKey {
            owner: Rc::downgrade(&state),
            version,
            root: id,
            selector: key.to_owned(),
            list,
        }));
        ctx.set_realm_value_for_host(&ctx.global_this(), "collections.snapshot", handler);
    }
    Ok(result)
}
fn live(ctx: &mut Ctx, id: NodeId, op: &'static str, args: &[Value]) -> Js {
    let arg = args.first().unwrap_or(&Undefined);
    let first = if op == "getElementsByTagNameNS" && matches!(arg, Null | Undefined) {
        String::new()
    } else {
        ctx.coerce_string(arg)?.to_string()
    };
    let second = if op == "getElementsByTagNameNS" {
        match args.get(1) {
            None | Some(Null | Undefined) => "*".into(),
            Some(v) => ctx.coerce_string(v)?.to_string(),
        }
    } else {
        String::new()
    };
    let resolver = ctx.new_native_fn(
        "resolveElements",
        0,
        Rc::new(move |ctx, _, _| {
            if op == "getElementsByClassName" {
                let wanted = first
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let mut ids = vec![];
                {
                    let state = host_state(ctx);
                    let doc = state.doc.borrow();
                    for child in &doc.get(id).children {
                        collect_by_class(&doc, *child, &wanted, &mut ids);
                    }
                }
                let ids = scoped(ctx, id, ids)?;
                return Ok(primitives::js_id_array(ctx, &ids));
            }
            let key = if op == "getElementsByTagName" {
                "__tagIds"
            } else {
                "__tagIdsNS"
            };
            tree::descendants(
                ctx,
                key,
                &[Num(id.0 as f64), Value::str(&first), Value::str(&second)],
            )
        }),
    );
    make(ctx, "HTMLCollection", true, &[resolver])
}
pub(crate) fn install_methods(ctx: &mut Ctx, target: &Value, kind: i32) -> Js<()> {
    for (op, n) in [
        ("querySelector", 1),
        ("querySelectorAll", 1),
        ("getElementsByClassName", 1),
        ("getElementsByTagName", 1),
        ("getElementsByTagNameNS", 2),
    ] {
        if kind == 11 && !op.starts_with("query") {
            continue;
        }
        let cache = QueryCache::for_realm(ctx);
        let document =
            (kind == 9).then(|| WeakObject::new(&root(ctx, "collections.document")).unwrap());
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, obj, args| {
                // A method borrowed from another document (including a
                // template's inert owner) operates on the receiver's tree.
                let mut id = if document
                    .as_ref()
                    .and_then(WeakObject::upgrade)
                    .is_some_and(|doc| ctx.values_strict_equal(&obj, &doc))
                {
                    NodeId(0)
                } else {
                    let number = ctx.member_get(&obj, "__node")?;
                    wrappers::node_id(ctx, &number)
                        .filter(|id| {
                            primitives::node_type(&host_state(ctx).doc.borrow().get(*id).data)
                                == kind
                        })
                        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?
                };
                if !op.starts_with("query") && args.is_empty() {
                    return Err(ctx.make_error("TypeError", "Missing required argument"));
                }
                if kind == 11 {
                    let source = ctx.member_get(&obj, "__templateSource")?;
                    id = wrappers::node_id(ctx, &source).unwrap_or(id);
                }
                if op.starts_with("query") {
                    let arg = args
                        .first()
                        .ok_or_else(|| ctx.make_error("TypeError", "A selector is required"))?;
                    let coerced;
                    let selector: &str = match arg {
                        Value::Str(text) => text,
                        _ => {
                            coerced = ctx.coerce_string(arg)?;
                            &coerced
                        }
                    };
                    let decoded;
                    let text = if selector.is_ascii() {
                        selector
                    } else {
                        decoded = primitives::decode_lumen_string(selector);
                        &decoded
                    };
                    select(ctx, &cache, id, text, op == "querySelectorAll")
                } else {
                    live(ctx, id, op, args)
                }
            }),
        );
        wrappers::hidden(ctx, target, op, f)?;
    }
    Ok(())
}
pub(crate) fn shadow_sheets(ctx: &mut Ctx, id: NodeId) -> Js {
    let resolver = ctx.new_native_fn(
        "styleSheets",
        0,
        Rc::new(move |ctx, _, _| legacy(ctx, "styleSheets", id)),
    );
    make(ctx, "StyleSheetList", false, &[resolver, Bool(true)])
}
fn legacy(ctx: &mut Ctx, key: &str, root: NodeId) -> Js {
    let state = host_state(ctx);
    let mut ids = vec![];
    {
        let doc = state.doc.borrow();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let node = doc.get(id);
            stack.extend(node.children.iter().rev().copied());
            let NodeData::Element(e) = &node.data else {
                continue;
            };
            let matched = match key {
                "images" => e.tag == "img",
                "embeds" => e.tag == "embed",
                "links" => matches!(e.tag.as_str(), "a" | "area") && e.attrs.contains_key("href"),
                "forms" => e.tag == "form",
                "scripts" => e.tag == "script",
                "anchors" => e.tag == "a" && e.attrs.contains_key("name"),
                "applets" => e.tag == "applet",
                "styleSheets" => {
                    !e.attrs.contains_key("data-adopted-stylesheets")
                        && (e.tag == "style"
                            || e.tag == "link"
                                && !e.attrs.contains_key("disabled")
                                && e.attrs.get("rel").is_some_and(|v| {
                                    v.split_whitespace()
                                        .any(|s| s.eq_ignore_ascii_case("stylesheet"))
                                }))
                }
                _ => false,
            };
            if matched {
                ids.push(id)
            }
        }
    }
    let ids = scoped(ctx, root, ids)?;
    if key != "styleSheets" {
        return Ok(primitives::js_id_array(ctx, &ids));
    }
    let mut sheets = vec![];
    for id in ids {
        let el = wrap(ctx, id)?;
        if ctx.member_get(&el, "__sheetDisabled")?.boolean_value(ctx) {
            continue;
        }
        if let Ok(sheet) = ctx.member_get(&el, "sheet") {
            if sheet.boolean_value(ctx) {
                sheets.push(sheet);
            }
        }
    }
    Ok(ctx.make_array(sheets))
}
#[derive(Default)]
struct Named {
    version: Cell<Option<u64>>,
    names: RefCell<IndexMap<String, Vec<NodeId>>>,
    installed: RefCell<Vec<String>>,
}
fn named_value(ctx: &mut Ctx, key: &str) -> Js {
    let named = ctx
        .realm_resource_for_host::<Named>(&ctx.global_this())
        .unwrap();
    let items = named.names.borrow().get(key).cloned().unwrap_or_default();
    match items.as_slice() {
        [] => Ok(Undefined),
        [id] => {
            let el = wrap(ctx, *id)?;
            if matches!(ctx.member_get(&el,"tagName")?,Value::Str(s) if s.eq_ignore_ascii_case("iframe"))
            {
                ctx.member_get(&el, "contentWindow")
            } else {
                Ok(el)
            }
        }
        _ => {
            let key = key.to_owned();
            let resolve = ctx.new_native_fn(
                "namedItems",
                0,
                Rc::new(move |ctx, _, _| {
                    let named = ctx
                        .realm_resource_for_host::<Named>(&ctx.global_this())
                        .unwrap();
                    let ids = named.names.borrow().get(&key).cloned().unwrap_or_default();
                    Ok(primitives::js_id_array(ctx, &ids))
                }),
            );
            make(ctx, "HTMLCollection", true, &[resolve])
        }
    }
}
pub(crate) fn invalidate_names(ctx: &mut Ctx) -> Js<()> {
    let state = host_state(ctx);
    invalidate_names_in(ctx, &state)
}
pub(crate) fn invalidate_names_in(ctx: &mut Ctx, state: &HostState) -> Js<()> {
    let g = ctx.global_this();
    let Some(named) = ctx.realm_resource_for_host::<Named>(&g) else {
        // The document may still be under construction.
        return Ok(());
    };
    let version = state.document_names_version.get();
    if named.version.replace(Some(version)) == Some(version) {
        return Ok(());
    }
    let doc = root(ctx, "collections.document");
    let previous = named.installed.take();
    for name in previous {
        let args = [doc.clone(), Value::str(name)];
        let desc = reflect(ctx, "getOwnPropertyDescriptor", &args)?;
        if !matches!(desc, Undefined) {
            let get = ctx.member_get(&desc, "get")?;
            if get.is_callable()
                && ctx
                    .member_get(&get, "__documentNamedGetter")?
                    .boolean_value(ctx)
            {
                reflect(ctx, "deleteProperty", &args)?;
            }
        }
    }
    let mut names: IndexMap<String, Vec<NodeId>> = IndexMap::new();
    {
        let d = state.doc.borrow();
        let mut stack = vec![d.root()];
        while let Some(id) = stack.pop() {
            let n = d.get(id);
            stack.extend(n.children.iter().rev().copied());
            let NodeData::Element(e) = &n.data else {
                continue;
            };
            if !matches!(
                e.tag.as_str(),
                "iframe" | "form" | "embed" | "object" | "img"
            ) {
                continue;
            }
            for key in ["name", "id"] {
                if e.tag == "iframe" && key == "id" {
                    continue;
                }
                if let Some(name) = e
                    .attrs
                    .get(key)
                    .filter(|v| !v.is_empty() && !v.starts_with("__"))
                {
                    let ids = names.entry(name.clone()).or_default();
                    if ids.last() != Some(&id) {
                        ids.push(id)
                    }
                }
            }
        }
    }
    for name in names.keys() {
        if reflect(ctx, "has", &[doc.clone(), Value::str(name)])?.boolean_value(ctx) {
            continue;
        }
        let key = name.clone();
        let get = ctx.new_native_fn("get", 0, Rc::new(move |ctx, _, _| named_value(ctx, &key)));
        ctx.member_set(&get, "__documentNamedGetter", Bool(true))?;
        ctx.define_accessor_value(&doc, name, Some(get), None, false);
        named.installed.borrow_mut().push(name.clone());
    }
    named.names.replace(names);
    Ok(())
}
/// Cache live lists per document, including DOMParser results. Only the
/// document root ID is captured by the resolver, so moving a subtree
/// between documents updates both collections without retaining the tree.
pub(crate) fn install_document_lists(ctx: &mut Ctx, doc: &Value, id: NodeId) -> Js<()> {
    let bag = ctx.new_object_with_proto(&Null);
    ctx.member_set(&bag, "root", Num(id.0 as f64))?;
    remember(ctx, "collections.documents", doc, &bag)?;
    for name in [
        "images",
        "embeds",
        "plugins",
        "links",
        "forms",
        "scripts",
        "anchors",
        "applets",
        "styleSheets",
    ] {
        let key = if name == "plugins" { "embeds" } else { name };
        let getter = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, doc, _| {
                let bag = record(ctx, "collections.documents", &doc)?;
                let current = ctx.member_get(&bag, key)?;
                if !matches!(current, Undefined) {
                    return Ok(current);
                }
                let raw = ctx.member_get(&bag, "root")?;
                let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
                let resolver =
                    ctx.new_native_fn(key, 0, Rc::new(move |ctx, _, _| legacy(ctx, key, id)));
                let list = if key == "styleSheets" {
                    make(ctx, "StyleSheetList", false, &[resolver, Bool(true)])?
                } else {
                    make(ctx, "HTMLCollection", true, &[resolver])?
                };
                ctx.member_set(&bag, key, list.clone())?;
                Ok(list)
            }),
        );
        ctx.define_accessor_value(doc, name, Some(getter), None, true);
    }
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let f = ctx.new_native_fn(
        "__installNamedGlobals",
        0,
        Rc::new(|ctx, _, _| window_names(ctx)),
    );
    set_host_value(ctx, "__installNamedGlobals", f)?;
    let g = ctx.global_this();
    let doc = ctx.member_get(&g, "document")?;
    ctx.set_realm_value_for_host(&g, "collections.document", doc.clone());
    let get = ctx.new_native_fn(
        "getElementById",
        1,
        Rc::new(|ctx, _, args| {
            let name = ctx.coerce_string(args.first().unwrap_or(&Undefined))?;
            let state = host_state(ctx);
            let decoded;
            let name = if name.is_ascii() {
                &*name
            } else {
                decoded = primitives::decode_lumen_string(&name);
                &decoded[..]
            };
            let id = tree::element_by_id(&state.doc.borrow(), NodeId(0), name);
            if let Some(id) = id {
                creation::document::wrap_in(ctx, &state, id)
            } else {
                Ok(Null)
            }
        }),
    );
    wrappers::hidden(ctx, &doc, "getElementById", get)?;
    install_document_lists(ctx, &doc, NodeId(0))?;
    ctx.set_realm_resource_for_host(&g, Rc::new(Named::default()));
    let f = ctx.new_native_fn(
        "__documentNamedInvalidate",
        0,
        Rc::new(|ctx, _, _| invalidate_names(ctx).map(|_| Undefined)),
    );
    set_host_value(ctx, "__documentNamedInvalidate", f)?;
    invalidate_names(ctx)?;
    Ok(())
}

/// Initial Window named properties resolve live in tree order. Assignment
/// replaces the accessor, so even a strict global assignment can shadow it.
pub(crate) fn window_names(ctx: &mut Ctx) -> Js {
    let names = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let mut stack = vec![doc.root()];
        let mut names = vec![];
        while let Some(id) = stack.pop() {
            let n = doc.get(id);
            stack.extend(n.children.iter().rev().copied());
            if let NodeData::Element(e) = &n.data {
                if let Some(name) = e.attrs.get("id").filter(|v| !v.is_empty()) {
                    names.push(name.clone());
                }
            }
        }
        names
    };
    let g = ctx.global_this();
    for name in names {
        let key = js_str(ctx, &name);
        if ctx.has_own_value(&g, &key)? {
            continue;
        }
        let k = ctx.coerce_string(&key)?;
        let id = k.clone();
        let get = ctx.new_native_fn(
            "get",
            0,
            Rc::new(move |ctx, _, _| {
                let doc = root(ctx, "collections.document");
                environment::invoke(ctx, &doc, "getElementById", &[Value::str(&*id)])
            }),
        );
        let id = k.clone();
        let set = ctx.new_native_fn(
            "set",
            1,
            Rc::new(move |ctx, _, args| {
                let desc = ctx.new_object_with_proto(&Null);
                for key in ["writable", "configurable", "enumerable"] {
                    ctx.member_set(&desc, key, Bool(true))?;
                }
                ctx.member_set(&desc, "value", args.first().unwrap_or(&Undefined).clone())?;
                reflect(
                    ctx,
                    "defineProperty",
                    &[ctx.global_this(), Value::str(&*id), desc],
                )?;
                Ok(Undefined)
            }),
        );
        ctx.define_accessor_value(&g, &k, Some(get), Some(set), false);
    }
    Ok(Undefined)
}
