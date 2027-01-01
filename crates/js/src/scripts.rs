//! Parser script visibility, currentScript, and dynamically inserted scripts.
use super::*;
use dom::NodeId;
use std::collections::{HashMap, HashSet, VecDeque};

struct Pending {
    id: NodeId,
    parent: NodeId,
    following: Vec<NodeId>,
}

#[derive(Default, Clone, Copy)]
struct Position {
    current: Option<NodeId>,
    insertion: Option<(NodeId, Option<NodeId>)>,
}

#[derive(Default)]
struct Scripts {
    current: Cell<Position>,
    pending: RefCell<VecDeque<Pending>>,
    started: RefCell<HashSet<NodeId>>,
    // Queued scripts are prepared by this realm's active document. Track subsequent
    // adoptions until execution, including moves of an ancestor subtree.
    queued_documents: RefCell<HashMap<NodeId, NodeId>>,
    written: RefCell<HashSet<NodeId>>,
}

fn scripts(ctx: &Ctx) -> Rc<Scripts> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("installed script state")
}

pub(crate) fn pending_loads(ctx: &Ctx) -> bool {
    ctx.realm_resource_for_host::<Scripts>(&ctx.global_this())
        .is_some_and(|scripts| !scripts.queued_documents.borrow().is_empty())
}

fn number(id: NodeId) -> Value {
    Value::Num(id.0 as f64)
}
fn wrapper(ctx: &mut Ctx, id: Option<NodeId>) -> Result<Value, Value> {
    let Some(id) = id else { return Ok(Value::Null) };
    let wrap = host_get(ctx, "__wrapNode");
    ctx.invoke(wrap, Value::Undefined, &[number(id)])
}

fn position(ctx: &mut Ctx, id: NodeId) -> Position {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let insertion = doc.get(id).parent.map(|parent| {
        let children = &doc.get(parent).children;
        let next = children
            .iter()
            .position(|&n| n == id)
            .and_then(|i| children.get(i + 1).copied());
        (parent, next)
    });
    Position {
        current: Some(id),
        insertion,
    }
}

pub(super) fn prepare(ctx: &mut Ctx, first: NodeId) {
    let state = host_state(ctx);
    let scripts = scripts(ctx);
    let mut ids = Vec::new();
    let pending = {
        let doc = state.doc.borrow();
        collect_by_tag(&doc, doc.root(), "script", &mut ids);
        // When the parser pauses in the head, later head nodes are not
        // visible yet. Append them as parsing advances, after any nodes
        // inserted by the current script, preserving stylesheet order.
        let head = doc.get(first).parent.filter(|&parent| {
            matches!(&doc.get(parent).data, dom::NodeData::Element(el) if el.tag == "head")
        });
        let mut pending = VecDeque::new();
        if let Some(parent) = head {
            pending.extend(
                doc.get(parent)
                    .children
                    .iter()
                    .copied()
                    .skip_while(|&id| id != first)
                    .skip(1)
                    .map(|id| Pending {
                        id,
                        parent,
                        following: Vec::new(),
                    }),
            );
        }
        // Outside the head, retain the original script insertion anchors.
        pending.extend(
            ids.into_iter()
                .skip_while(|&id| id != first)
                .skip(1)
                .filter_map(|id| {
                    let parent = doc.get(id).parent?;
                    if Some(parent) == head {
                        return None;
                    }
                    let children = &doc.get(parent).children;
                    let i = children.iter().position(|&n| n == id)?;
                    Some(Pending {
                        id,
                        parent,
                        following: children[i + 1..].to_vec(),
                    })
                }),
        );
        pending
    };
    for entry in &pending {
        prim_remove_child(
            ctx,
            NativeArgs::new(&[number(entry.parent), number(entry.id)]),
            &mut NativeReturn::default(),
        );
    }
    *scripts.pending.borrow_mut() = pending;
}

pub(super) fn advance(ctx: &mut Ctx, current: Option<NodeId>) {
    let scripts = scripts(ctx);
    let state = host_state(ctx);
    let mut pending = scripts.pending.borrow_mut();
    let count = match current {
        Some(id) => pending.iter().position(|s| s.id == id).map_or(0, |i| i + 1),
        None => pending.len(),
    };
    for entry in pending.drain(..count) {
        let before = entry
            .following
            .into_iter()
            .find(|&n| state.doc.borrow().get(n).parent == Some(entry.parent));
        let args = [
            number(entry.parent),
            number(entry.id),
            before.map_or(Value::Num(-1.), number),
        ];
        prim_insert_before(ctx, NativeArgs::new(&args), &mut NativeReturn::default());
    }
    scripts
        .current
        .set(current.map_or_else(Position::default, |id| position(ctx, id)));
}

pub(super) fn clear(ctx: &Ctx) {
    if let Some(s) = ctx.realm_resource_for_host::<Scripts>(&ctx.global_this()) {
        s.current.set(Position::default());
    }
}

// Cross-origin script and iframe requests use the document origin by default. Never
// derive it from <base>, which may point at a different site.
pub(super) fn element_referrer(
    doc: &dom::Document,
    id: NodeId,
    page: &str,
    dest: &str,
) -> Option<String> {
    let dom::NodeData::Element(element) = &doc.get(id).data else {
        return None;
    };
    let mut policy = doc
        .referrer_policy
        .as_deref()
        .unwrap_or("strict-origin-when-cross-origin");
    let mut metas = Vec::new();
    collect_by_tag(doc, doc.root(), "meta", &mut metas);
    for meta in metas {
        if let dom::NodeData::Element(e) = &doc.get(meta).data {
            if e.attrs
                .get("name")
                .is_some_and(|name| name.eq_ignore_ascii_case("referrer"))
            {
                if let Some(value) = e.attrs.get("content") {
                    policy = value;
                }
            }
        }
    }
    if let Some(value) = element
        .attrs
        .get("referrerpolicy")
        .filter(|v| !v.trim().is_empty())
    {
        policy = value;
    }
    crate::iframe::origin_referrer(page, dest, policy)
}

fn run_dynamic(
    ctx: &mut Ctx,
    args: &[Value],
    request: Option<&(String, String)>,
) -> Result<Value, Value> {
    let [id, el, url, prepared, module] = args else {
        return Ok(Value::Undefined);
    };
    let Some(id) = wrappers::node_id(ctx, id) else {
        return Ok(Value::Undefined);
    };
    let owner = scripts(ctx).queued_documents.borrow_mut().remove(&id);
    if owner.is_some_and(|doc| doc != host_state(ctx).doc.borrow().root()) {
        // A script adopted away from its preparation document neither runs nor
        // dispatches load/error. Returning before this task runs is allowed.
        return Ok(Value::Undefined);
    }
    let external = matches!(url, Value::Str(_));
    let global = ctx.global_this();
    let source = if !matches!(prepared, Value::Undefined) {
        prepared.clone()
    } else if let Some((dest, referrer)) = request {
        let mut headers = String::from(r#"{"Referer":"#);
        crate::primitives::json_escape_into(referrer, &mut headers);
        headers.push('}');
        match (host_state(ctx).request_fetcher)("GET", dest, b"", &headers) {
            Some(FetchResponse::Http {
                status: 200..=299,
                body,
                ..
            }) => js_str(ctx, &String::from_utf8_lossy(&body)),
            _ => Value::Null,
        }
    } else {
        let fetch = host_get(ctx, "__fetch");
        ctx.invoke(fetch, Value::Undefined, std::slice::from_ref(url))?
    };
    let mut failed = matches!(source, Value::Null | Value::Undefined);
    if !failed && matches!(module, Value::Bool(true)) {
        let key = if external {
            url.to_rust_string_lossy(ctx)
        } else {
            let document = ctx.member_get(&global, "document")?;
            let base = ctx
                .member_get(&document, "baseURI")?
                .to_rust_string_lossy(ctx);
            format!("{base}#dynamic-module-{}", id.0)
        };
        let body = source.to_rust_string_lossy(ctx);
        let scripts = scripts(ctx);
        let old = scripts.current.replace(Position::default());
        let result = ctx.eval_module_for_host(&body, &key);
        scripts.current.set(old);
        if let Err(error) = result {
            failed = true;
            let message = error.to_rust_string_lossy(ctx);
            host_state(ctx)
                .console
                .borrow_mut()
                .push(format!("module {key}: {message}"));
        }
    } else if !failed {
        // Classic scripts share the realm's global declarations, even with
        // a strict directive. Indirect eval would isolate those bindings.
        let body = source.to_rust_string_lossy(ctx);
        let scripts = scripts(ctx);
        let old = scripts.current.replace(position(ctx, id));
        let result = eval_value(ctx, &body);
        scripts.current.set(old);
        if let Err(error) = result {
            let message = error.to_rust_string_lossy(ctx);
            host_state(ctx).console.borrow_mut().push(message);
        }
    }
    if external {
        let ctor = ctx.member_get(&global, "Event")?;
        let event =
            ctx.construct_value(ctor, &[Value::str(if failed { "error" } else { "load" })])?;
        let dispatch = ctx.member_get(el, "dispatchEvent")?;
        ctx.invoke(dispatch, el.clone(), &[event])?;
    }
    Ok(Value::Undefined)
}

fn inserted(ctx: &mut Ctx, ids: Vec<NodeId>) -> Result<(), Value> {
    let state = host_state(ctx);
    let scripts = scripts(ctx);
    let global = ctx.global_this();
    for id in ids {
        if scripts.started.borrow().contains(&id) {
            continue;
        }
        let (src, inline, module) = {
            let doc = state.doc.borrow();
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                continue;
            };
            let module = match el.script_type() {
                dom::ScriptType::Classic => false,
                dom::ScriptType::Module => true,
                _ => continue,
            };
            (
                el.attrs.get("src").filter(|v| !v.is_empty()).cloned(),
                text_content(&doc, id),
                module,
            )
        };
        if src.is_none() && inline.is_empty() {
            continue;
        }
        scripts.started.borrow_mut().insert(id);
        let el = wrapper(ctx, Some(id))?;
        let url = if let Some(src) = src {
            let document = ctx.member_get(&global, "document")?;
            let base = ctx.member_get(&document, "baseURI")?;
            let ctor = ctx.member_get(&global, "URL")?;
            let url = ctx.construct_value(ctor, &[Value::str(src), base])?;
            ctx.member_get(&url, "href")?
        } else {
            Value::Null
        };
        // Only network requests defer fetching (undefined). Capture object
        // URLs before a possible revoke, including lookup failures (null).
        let (request, source) = match &url {
            Value::Str(dest) if dest.starts_with("blob:") => {
                let source = match worker::object_url_data(ctx, dest).as_deref() {
                    Some(worker::ObjectUrlData::Script {
                        source,
                        javascript_mime,
                    }) if !module || *javascript_mime => js_str(ctx, source),
                    _ => Value::Null,
                };
                (None, source)
            }
            Value::Str(dest) => {
                let request =
                    element_referrer(&state.doc.borrow(), id, &state.page_url.borrow(), dest)
                        .map(|origin| (dest.to_string(), origin));
                (request, Value::Undefined)
            }
            _ => (None, js_str(ctx, &inline)),
        };
        let asynchronous =
            module || (matches!(url, Value::Str(_)) && !scripts.written.borrow().contains(&id));
        let args = [number(id), el, url, source, Value::Bool(module)];
        if asynchronous {
            scripts
                .queued_documents
                .borrow_mut()
                .insert(id, state.doc.borrow().root());
            // The scheduled argument list roots the wrapper even if removed before load.
            let callback = ctx.new_native_fn(
                "loadScript",
                0,
                Rc::new(move |ctx, _, args| {
                    let result = run_dynamic(ctx, args, request.as_ref());
                    environment::lifecycle::script_finished(ctx)?;
                    result
                }),
            );
            if let Err(error) = timers::queue_document_load(ctx, callback, &args) {
                scripts.queued_documents.borrow_mut().remove(&id);
                return Err(error);
            }
        } else {
            run_dynamic(ctx, &args, request.as_ref())?;
        }
    }
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx) -> Result<(), Value> {
    let global = ctx.global_this();
    let state = host_state(ctx);
    let initial = Rc::new(Scripts::default());
    let mut ids = Vec::new();
    {
        let doc = state.doc.borrow();
        collect_by_tag(&doc, doc.root(), "script", &mut ids);
    }
    initial.started.borrow_mut().extend(ids);
    ctx.set_realm_resource_for_host(&global, initial);
    let doc = ctx.member_get(&global, "document")?;
    let getter = ctx.new_native_fn(
        "get currentScript",
        0,
        Rc::new(|ctx, _, _| {
            let current = scripts(ctx).current.get().current;
            wrapper(ctx, current)
        }),
    );
    ctx.define_accessor_value(&doc, "currentScript", Some(getter), None, false);
    let point = ctx.new_native_fn(
        "__scriptInsertionPoint",
        0,
        Rc::new(|ctx, _, _| {
            let Some((parent, before)) = scripts(ctx).current.get().insertion else {
                return Ok(Value::Null);
            };
            let obj = Value::Obj(ctx.new_object());
            let parent = wrapper(ctx, Some(parent))?;
            let before = wrapper(ctx, before)?;
            ctx.member_set(&obj, "parent", parent)?;
            ctx.member_set(&obj, "before", before)?;
            Ok(obj)
        }),
    );
    set_host_value(ctx, "__scriptInsertionPoint", point)?;
    for name in [
        "__scriptMarkInert",
        "__scriptAllowWritten",
        "__scriptCloneState",
        "__scriptOnInsert",
    ] {
        let f = ctx.new_native_fn(
            name,
            if name == "__scriptCloneState" { 2 } else { 1 },
            Rc::new(move |ctx, _, args| {
                let Some(id) = args.first().and_then(|n| wrappers::node_id(ctx, n)) else {
                    return Ok(Value::Undefined);
                };
                let state = host_state(ctx);
                let scripts = scripts(ctx);
                let mut ids = Vec::new();
                {
                    let doc = state.doc.borrow();
                    if name == "__scriptOnInsert" {
                        crate::modules::preload_inserted(ctx, &doc, id);
                    }
                    collect_by_tag(&doc, id, "script", &mut ids);
                    if ids.is_empty() {
                        return Ok(Value::Undefined);
                    }
                    if name == "__scriptOnInsert" {
                        let mut root = id;
                        while let Some(parent) = doc.get(root).parent {
                            root = parent;
                        }
                        // Removal alone does not change the node document.
                        if matches!(doc.get(root).data, dom::NodeData::Document) {
                            let mut queued = scripts.queued_documents.borrow_mut();
                            for script in &ids {
                                if let Some(owner) = queued.get_mut(script) {
                                    *owner = root;
                                }
                            }
                        }
                        if root != doc.root() {
                            return Ok(Value::Undefined);
                        }
                    }
                }
                match name {
                    "__scriptMarkInert" => scripts.started.borrow_mut().extend(ids),
                    "__scriptAllowWritten" => {
                        for id in ids {
                            scripts.started.borrow_mut().remove(&id);
                            scripts.written.borrow_mut().insert(id);
                        }
                    }
                    "__scriptCloneState" => {
                        if let Some(clone) = args.get(1).and_then(|n| wrappers::node_id(ctx, n)) {
                            let mut clones = Vec::new();
                            collect_by_tag(&state.doc.borrow(), clone, "script", &mut clones);
                            let mut started = scripts.started.borrow_mut();
                            for (source, copy) in ids.into_iter().zip(clones) {
                                if started.contains(&source) {
                                    started.insert(copy);
                                }
                            }
                        }
                    }
                    _ => inserted(ctx, ids)?,
                }
                Ok(Value::Undefined)
            }),
        );
        set_host_value(ctx, name, f)?;
    }
    Ok(())
}
