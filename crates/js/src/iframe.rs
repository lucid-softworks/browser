//! Iframes and auxiliary windows run in separate Lumen realms.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

use crate::primitives::{arg_str, js_str, set_fn};
use crate::{
    deliver_fetch_completion, deliver_ws_event, eval_source, host_state,
    install_browser_environment, register_host_state, run_due_timers, set_host_value, with_realm,
    Ctx, FetchCompletion, HostState, NativeArgs, NativeReturn, Realm, SharedDoc, Value, ValueExt,
    WsEvent,
};

/// Owned rendering input for a child browsing context. No JS objects cross the runtime thread.
pub struct FrameSnapshot {
    pub node_id: usize,
    pub generation: u64,
    pub version: u64,
    pub url: String,
    pub doc: dom::Document,
    pub styles: Vec<css::Stylesheet>,
    pub canvas_lists: String,
    pub element_scroll_offsets: String,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub width: u32,
    pub height: u32,
    pub host: crate::HostContext,
    pub children: Vec<FrameSnapshot>,
}

/// Rasterized canvas pixels are returned only to the realm that owns that canvas.
pub struct FramePixels {
    pub generation: u64,
    pub images: Vec<(usize, f32, f32)>,
    pub canvases: Vec<(usize, u32, u32, Vec<u8>)>,
}

/// A node index alone is ambiguous across documents. Ignore input for a
/// rendered generation that has been replaced since the last paint.
pub(crate) fn frame_for_input(
    scope: &mut Ctx,
    generation: u64,
) -> Option<(Realm, crate::HostContext)> {
    with_frames(scope, |frames, _| {
        frames
            .borrow()
            .iter()
            .find(|f| f.alive && f.generation == generation)
            .map(|f| (f.context.clone(), f.host.clone()))
    })
}

/// A same-origin legacy frame can target its containing frameset. Keep
/// ordinary iframe and sandboxed navigations isolated from the top host.
pub(crate) fn follow_frameset_link(ctx: &mut Ctx, url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    let global = ctx.object_addr(&ctx.global_this());
    let target = with_frames(ctx, |registry, ctx| {
        registry
            .borrow()
            .iter()
            .find(|f| f.alive && ctx.object_addr(&f.context.global) == global)
            .and_then(|f| f.frameset_host.clone())
    });
    let Some(target) = target else { return false };
    let _host = target.enter();
    crate::set_pending_navigation(url.to_owned(), false);
    true
}

/// Frame selection is relative to the active WebDriver browsing context.
pub enum WebDriverFrame {
    Index(u16),
    /// An unrecognized wire ID still needs its browsing context checked first.
    Element(Option<usize>),
}

#[derive(Debug)]
pub enum WebDriverFrameError {
    NoSuchWindow,
    NoSuchFrame,
    NoSuchElement,
    StaleElement,
}

pub(crate) fn in_frame<T: 'static>(
    ctx: &mut Ctx,
    frame: Option<u64>,
    f: impl FnOnce(&mut Ctx) -> T + 'static,
) -> Option<T> {
    let Some(generation) = frame else {
        return Some(f(ctx));
    };
    let (realm, host) = frame_for_input(ctx, generation)?;
    with_realm(ctx, &realm, move |ctx| {
        let _host = host.enter();
        f(ctx)
    })
    .ok()
}

pub(crate) fn webdriver_child(
    ctx: &mut Ctx,
    target: WebDriverFrame,
) -> Result<u64, WebDriverFrameError> {
    use WebDriverFrameError::*;
    let state = host_state(ctx);
    let id = match target {
        WebDriverFrame::Index(i) => {
            let doc = state.doc.borrow();
            *crate::query_within(&doc, doc.root(), "iframe, frame")
                .get(usize::from(i))
                .ok_or(NoSuchFrame)?
        }
        WebDriverFrame::Element(handle) => {
            let handle = handle.ok_or(NoSuchElement)?;
            let handles = ctx
                .member_get(&ctx.global_this(), "__wd_elements")
                .map_err(|_| NoSuchElement)?;
            let el = ctx
                .member_get(&handles, &handle.to_string())
                .map_err(|_| NoSuchElement)?;
            let raw = ctx.member_get(&el, "__node").map_err(|_| NoSuchElement)?;
            let id = crate::wrappers::node_id(ctx, &raw).ok_or(NoSuchElement)?;
            let doc = state.doc.borrow();
            let mut ancestor = id;
            while ancestor != doc.root() {
                ancestor = doc.get(ancestor).parent.ok_or(StaleElement)?;
            }
            if !matches!(&doc.get(id).data, dom::NodeData::Element(e) if matches!(e.tag.as_str(), "iframe"|"frame"))
            {
                return Err(NoSuchFrame);
            }
            id
        }
    };
    let parent = ctx.object_addr(&ctx.global_this());
    with_frames(ctx, |registry, ctx| {
        registry
            .borrow()
            .iter()
            .find(|f| {
                f.alive
                    && !f.is_aux
                    && f.node_id as usize == id.0
                    && ctx.object_addr(&f.parent.global) == parent
            })
            .map(|f| f.generation)
    })
    .ok_or(NoSuchFrame)
}

pub(crate) fn set_frame_pixels(scope: &mut Ctx, updates: Vec<FramePixels>) {
    for update in updates {
        let realm = with_frames(scope, |r, _| {
            r.borrow()
                .iter()
                .find(|f| f.generation == update.generation)
                .map(|f| f.context.clone())
        });
        if let Some(realm) = realm {
            let _ = with_realm(scope, &realm, move |ctx| {
                let state = host_state(ctx);
                let mut sizes = state.image_natural.borrow_mut();
                for (id, w, h) in update.images {
                    if sizes.insert(id, (w, h)).is_none() {
                        state.frame_image_loads.borrow_mut().push(id);
                    }
                }
                state.canvas_pixels.borrow_mut().commit(update.canvases);
            });
        }
    }
}

/// Propagates color-scheme and media preferences from the current browsing context to all alive
/// descendant iframes and dispatches `__mediaChanged` in each child realm.
pub(crate) fn notify_media_changed_in_children(scope: &mut Ctx) {
    let parent_addr = scope.object_addr(&scope.global_this());
    let parent_dark = crate::host_context::color_scheme_dark();
    let parent_reduced = crate::host_context::prefers_reduced_motion();
    let parent_contrast = crate::host_context::prefers_contrast_explicit();
    let parent_forced = crate::host_context::forced_colors_explicit();
    let frames = with_frames(scope, |registry, scope| {
        registry
            .borrow()
            .iter()
            .filter(|f| f.alive && !f.is_aux && scope.object_addr(&f.parent.global) == parent_addr)
            .map(|f| (f.context.clone(), f.host.clone()))
            .collect::<Vec<_>>()
    });
    for (realm, host) in frames {
        let _ = with_realm(scope, &realm, move |child_scope| {
            let _host = host.enter();
            crate::set_color_scheme_dark(parent_dark);
            crate::set_prefers_reduced_motion(parent_reduced);
            crate::set_prefers_contrast(parent_contrast);
            crate::set_forced_colors(parent_forced);
            crate::call_global_fn(child_scope, "__mediaChanged", &[]);
            crate::microtask_checkpoint(child_scope);
            notify_media_changed_in_children(child_scope);
        });
    }
}

/// Snapshot visible, connected frames, including cross-origin frames (this is a browser-internal
/// operation, never a DOM API). Child node ids stay local to their own documents.
pub(crate) fn snapshot_frames(scope: &mut Ctx) -> Vec<FrameSnapshot> {
    let parent_addr = scope.object_addr(&scope.global_this());
    let parent_state = host_state(scope);
    let (_, _, parent_ratio) = crate::host_context::device_metrics();
    let parent_dark = crate::host_context::color_scheme_dark();
    let parent_reduced = crate::host_context::prefers_reduced_motion();
    let parent_contrast = crate::host_context::prefers_contrast_explicit();
    let parent_forced = crate::host_context::forced_colors_explicit();
    let frames = with_frames(scope, |registry, scope| {
        registry
            .borrow()
            .iter()
            .filter(|f| f.alive && !f.is_aux && scope.object_addr(&f.parent.global) == parent_addr)
            .map(|f| (f.node_id, f.generation, f.context.clone(), f.host.clone()))
            .collect::<Vec<_>>()
    });
    // Only a parent with live child frames needs geometry here. Leaf frames
    // are laid out by the renderer when their snapshot is painted.
    if frames.is_empty() {
        return Vec::new();
    }
    crate::forced_layout::ensure_layout_fresh(&parent_state);
    let mut snapshots = Vec::new();
    for (node, generation, realm, host) in frames {
        let id = dom::NodeId(node as usize);
        let rect = parent_state.layout_rects.borrow().get(&id.0).copied();
        let Some((_, _, w, h)) = rect else { continue };
        let (w, h) = crate::style_query::with_computed_style(&parent_state, id, |cs| {
            cs.map_or((w, h), |cs| {
                (
                    w - cs.border.left - cs.border.right - cs.padding.left - cs.padding.right,
                    h - cs.border.top - cs.border.bottom - cs.padding.top - cs.padding.bottom,
                )
            })
        });
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let (width, height) = (w.round().max(1.0) as u32, h.round().max(1.0) as u32);
        let result = with_realm(scope, &realm, move |scope| {
            let _host = host.enter();
            let (old_w, old_h, ratio) = crate::host_context::device_metrics();
            crate::set_device_metrics(width, height, parent_ratio as f32);
            crate::set_color_scheme_dark(parent_dark);
            crate::set_prefers_reduced_motion(parent_reduced);
            crate::set_prefers_contrast(parent_contrast);
            crate::set_forced_colors(parent_forced);
            if old_w != width as f64 || old_h != height as f64 || ratio != parent_ratio {
                crate::forced_layout::ensure_layout_fresh(&host_state(scope));
                crate::call_global_fn(
                    scope,
                    "__viewportChanged",
                    &[
                        Value::Num(width as f64),
                        Value::Num(height as f64),
                        Value::Num(parent_ratio),
                    ],
                );
                crate::microtask_checkpoint(scope);
            }
            let state = host_state(scope);
            if let Some(x) = crate::take_pending_scroll_x() {
                state.viewport_scroll_x.set(x);
            }
            if let Some(y) = crate::take_pending_scroll() {
                state.viewport_scroll_y.set(y.max(0.0));
            }
            let children = snapshot_frames(scope);
            let url = state.page_url.borrow().clone();
            let styles = state.author_sheets(&state.doc.borrow()).to_vec();
            let canvas_lists = crate::environment::json_result(scope, "__canvasLists")
                .map(|v| v.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let element_scroll_offsets =
                crate::environment::call(scope, "__elementScrollOffsets", &[])
                    .map(|v| v.to_rust_string_lossy(scope))
                    .unwrap_or_default();
            let doc = state.doc.borrow().clone();
            FrameSnapshot {
                node_id: node as usize,
                generation,
                version: state.dom_version.get(),
                url,
                doc,
                styles,
                canvas_lists,
                element_scroll_offsets,
                scroll_x: state.viewport_scroll_x.get(),
                scroll_y: state.viewport_scroll_y.get(),
                width,
                height,
                host,
                children,
            }
        });
        if let Ok(snapshot) = result {
            snapshots.push(snapshot);
        }
    }
    snapshots
}

/// One live iframe browsing context, keyed by the host `<iframe>` element's node id (page side).
struct FrameRealm {
    writer: Option<String>,
    node_id: u32,
    context: Realm,
    parent: Realm,
    same_origin_parent: bool,
    frameset_host: Option<crate::HostContext>,
    fetch_rx: Receiver<FetchCompletion>,
    ws_evt_rx: Receiver<WsEvent>,
    alive: bool,
    is_aux: bool,
    generation: u64,
    host: crate::HostContext,
}

#[derive(Clone, Default)]
struct FrameRegistry(Rc<RefCell<Vec<FrameRealm>>>);

fn frame_registry(scope: &mut Ctx) -> Rc<RefCell<Vec<FrameRealm>>> {
    if !scope.op_state().has::<FrameRegistry>() {
        scope.op_state().put(FrameRegistry::default());
    }
    scope.op_state().get::<FrameRegistry>().unwrap().0.clone()
}

fn with_frames<T>(
    scope: &mut Ctx,
    callback: impl FnOnce(&RefCell<Vec<FrameRealm>>, &mut Ctx) -> T,
) -> T {
    let registry = frame_registry(scope);
    callback(&registry, scope)
}

pub(crate) enum FrameWrite<'a> {
    Open,
    Append(&'a str),
    Close,
}

/// The initial about:blank document exposes parent-arena wrappers for adoption.
/// Keep the parser input on the live frame so navigation discards partial writes.
/// Publish the joined markup to the child renderer without executing scripts twice.
pub(crate) fn write_blank_frame(scope: &mut Ctx, id: dom::NodeId, action: FrameWrite<'_>) {
    let parent = scope.object_addr(&scope.global_this());
    with_frames(scope, |frames, scope| {
        let mut frames = frames.borrow_mut();
        let Some(frame) = frames.iter_mut().find(|f| {
            f.alive
                && !f.is_aux
                && f.same_origin_parent
                && f.node_id as usize == id.0
                && scope.object_addr(&f.parent.global) == parent
        }) else {
            return;
        };
        let Some(state) = scope.realm_resource_for_host::<HostState>(&frame.context.global) else {
            return;
        };
        if state.page_url.borrow().as_str() != "about:blank" {
            return;
        }
        match action {
            FrameWrite::Open => {
                frame.writer = Some(String::new());
                state.doc.replace(dom::Document::new());
            }
            FrameWrite::Append(text) => {
                if let Some(writer) = frame.writer.as_mut() {
                    writer.push_str(text);
                }
                return;
            }
            FrameWrite::Close => {
                let Some(text) = frame.writer.take() else {
                    return;
                };
                state.doc.replace(parse_frame_text(&text));
            }
        }
        state.bump_dom_version();
    });
}

/// Drop all frame realms (called on session teardown, before the interpreter).
pub fn clear_frames(scope: &mut Ctx) {
    frame_registry(scope).borrow_mut().clear();
}

/// Retire every child of a discarded browsing context, including nested frames.
pub(crate) fn retire_children(scope: &mut Ctx, parent: &Value) {
    let parent_addr = scope.object_addr(parent);
    let retired = with_frames(scope, |r, scope| {
        let mut frames = r.borrow_mut();
        let (retired, live): (Vec<_>, Vec<_>) = std::mem::take(&mut *frames)
            .into_iter()
            .partition(|f| scope.object_addr(&f.parent.global) == parent_addr);
        *frames = live;
        retired
    });
    for frame in retired {
        frame.context.retire(scope);
    }
}

/// A frame is identified by its node within its parent realm. Creating a
/// sibling leaves the registry intact and has no retired heap to collect.
fn remove_frame(scope: &mut Ctx, node_id: u32, parent_addr: Option<usize>) -> bool {
    let retired = with_frames(scope, |r, scope| {
        let mut frames = r.borrow_mut();
        let index = frames.iter().position(|f| {
            f.node_id == node_id && scope.object_addr(&f.parent.global) == parent_addr
        })?;
        Some(frames.remove(index))
    });
    let Some(frame) = retired else {
        return false;
    };
    // Retiring a realm can recursively remove children from this registry.
    frame.context.retire(scope);
    true
}

/// Discard browsing contexts removed with a DOM subtree, including cached parent-side facades.
pub(crate) fn detach_subtree(scope: &mut Ctx, root: dom::NodeId, include_root: bool) {
    let state = host_state(scope);
    let removed = |node: dom::NodeId| {
        let doc = state.doc.borrow();
        if node.0 >= doc.len() || (!include_root && node == root) {
            return false;
        }
        let mut ancestor = Some(node);
        while let Some(current) = ancestor {
            if current == root {
                return true;
            }
            ancestor = doc.get(current).parent;
        }
        false
    };
    let mut pending = Vec::new();
    state.pending_blank_frames.borrow_mut().retain(|&node| {
        if removed(node) {
            pending.push(node.0);
            return false;
        }
        true
    });
    for id in pending {
        crate::worker::call_global_fn(scope, "__frameDisconnected", &[Value::Num(id as f64)]);
    }
    if !scope.op_state().has::<FrameRegistry>() {
        return;
    }
    let parent_addr = scope.object_addr(&scope.global_this());
    let ids = with_frames(scope, |frames, scope| {
        frames
            .borrow()
            .iter()
            .filter_map(|frame| {
                if scope.object_addr(&frame.parent.global) != parent_addr {
                    return None;
                }
                removed(dom::NodeId(frame.node_id as usize)).then_some(frame.node_id)
            })
            .collect::<Vec<_>>()
    });
    for id in ids {
        remove_frame(scope, id, parent_addr);
        crate::worker::call_global_fn(scope, "__frameDisconnected", &[Value::Num(id as f64)]);
    }
}

/// Install the iframe bridge natives onto a context's global (page + frame contexts, so nested
/// iframes work).
pub(crate) fn register_iframe_natives(scope: &mut Ctx, global: &Value) {
    set_fn(scope, global, "__iframeLoad", prim_iframe_load);
    set_fn(scope, global, "__windowOpen", prim_window_open);
    set_fn(
        scope,
        global,
        "__framePostToFrame",
        prim_frame_post_to_frame,
    );
    set_fn(
        scope,
        global,
        "__framePostToParent",
        prim_frame_post_to_parent,
    );
    set_fn(scope, global, "__frameUnload", prim_frame_unload);
    set_fn(scope, global, "__frameGet", prim_frame_get);
    set_fn(scope, global, "__frameSet", prim_frame_set);
}

/// `__frameGet(nodeId, prop)` -> the value of `globalThis[prop]` in the frame's context (or
/// undefined). Used by the page's `contentWindow` proxy so `frame.contentWindow.performance` /
/// `.location` / `.document` reach the frame realm's real objects (same interpreter → the value is
/// valid in the page context).
fn prim_frame_get(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node_id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let prop = arg_str(scope, &args, 1);
    let caller = scope.global_this();
    let caller_addr = scope.object_addr(&caller);
    let ctx_g = with_frames(scope, |r, scope| {
        r.borrow()
            .iter()
            .find(|f| {
                f.node_id == node_id
                    && f.alive
                    && f.same_origin_parent
                    && scope.object_addr(&f.parent.global) == caller_addr
            })
            .map(|f| f.context.clone())
    });
    if let Some(ctx_g) = ctx_g {
        if let Ok(value) = with_realm(scope, &ctx_g, move |ctx| {
            let global = ctx.global_this();
            ctx.member_get(&global, &prop).unwrap_or(Value::Undefined)
        }) {
            rv.set(value);
        }
    }
}

/// `__frameSet(nodeId, prop, value)` writes a same-origin WindowProxy property into the frame's
/// actual global object. Origin policy is enforced by the page-side proxy before calling this.
fn prim_frame_set(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node_id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let prop = arg_str(scope, &args, 1);
    let value = args.get(2);
    let caller = scope.global_this();
    let caller_addr = scope.object_addr(&caller);
    let ctx_g = with_frames(scope, |r, scope| {
        r.borrow()
            .iter()
            .find(|f| {
                f.node_id == node_id
                    && f.alive
                    && f.same_origin_parent
                    && scope.object_addr(&f.parent.global) == caller_addr
            })
            .map(|f| f.context.clone())
    });
    let written = ctx_g
        .map(|realm| {
            with_realm(scope, &realm, move |ctx| {
                let global = ctx.global_this();
                ctx.member_set(&global, &prop, value).is_ok()
            })
            .unwrap_or(false)
        })
        .unwrap_or(false);
    rv.set_bool(written);
}

/// Runnable scripts: (external, module, URL or inline source). Modules run after classic scripts.
fn collect_scripts(doc: &dom::Document, base: &str) -> Vec<(bool, bool, String)> {
    fn walk(doc: &dom::Document, id: dom::NodeId, base: &str, out: &mut Vec<(bool, bool, String)>) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if e.tag == "script"
                && matches!(
                    e.namespace.as_deref(),
                    None | Some("http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg")
                )
            {
                let kind = e.script_type();
                let module = kind == dom::ScriptType::Module;
                if module || (kind == dom::ScriptType::Classic && !e.attrs.contains_key("nomodule"))
                {
                    if let Some(src) = e.attrs.get("src") {
                        if let Some(abs) = wurl::resolve(src, base) {
                            out.push((true, module, abs));
                        } else {
                            out.push((true, module, src.clone()));
                        }
                    } else {
                        let mut body = String::new();
                        for &child in &doc.get(id).children {
                            if let dom::NodeData::Text(t) = &doc.get(child).data {
                                body.push_str(t);
                            }
                        }
                        out.push((false, module, body));
                    }
                }
                return; // never descend into a script's text body
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, base, out);
        }
    }
    let mut out = Vec::new();
    walk(doc, doc.root(), base, &mut out);
    out.sort_by_key(|(_, module, _)| *module);
    out
}

/// `__iframeLoad(nodeId, url, srcdoc) -> bool`. Build the frame's context from `srcdoc` (inline HTML)
/// or by fetching `url`, run its scripts, and register the realm. Returns whether a document
/// was loaded (false → the caller fires an `error`; true → it fires `load`).
fn prim_iframe_load(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node_id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let url = arg_str(scope, &args, 1);
    let srcdoc: Option<String> = {
        let a = args.get(2);
        if a.is_string() {
            Some(a.to_rust_string_lossy(scope))
        } else {
            None
        }
    };
    let nav_type = {
        let a = args.get(3);
        if a.is_string() {
            a.to_rust_string_lossy(scope)
        } else {
            "navigate".to_string()
        }
    };
    let ok = build_browsing_context(scope, node_id, &url, srcdoc, false, &nav_type);
    rv.set_bool(ok);
}

/// Synthetic node id for an auxiliary window (`window.open`). Uses a high base so it never collides
/// with a real `<iframe>` element's DOM node id (those are small and assigned per document).
fn next_aux_window_id(scope: &mut Ctx) -> u32 {
    struct Counter(u32);
    if !scope.op_state().has::<Counter>() {
        scope.op_state().put(Counter(0x7000_0000));
    }
    let counter = scope.op_state().get_mut::<Counter>().unwrap();
    let id = counter.0;
    counter.0 = id.wrapping_add(1);
    id
}

/// `__windowOpen(url) -> number`. Open an auxiliary top-level browsing context (a `window.open`
/// target): allocate a synthetic id, load+run its document like a frame, and register the realm.
/// Returns the synthetic id (used by the page's window proxy to message/read the new window), or 0
/// if the document failed to load.
fn prim_window_open(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let url = arg_str(scope, &args, 0);
    let node_id = next_aux_window_id(scope);
    let ok = build_browsing_context(scope, node_id, &url, None, true, "navigate");
    rv.set_double(if ok { node_id as f64 } else { 0.0 });
}

fn frame_content_size(state: &HostState, id: dom::NodeId) -> (f32, f32) {
    // A display:none frame (including one under a hidden ancestor) has no box.
    // Use its fallback dimensions without laying out the entire parent document.
    let fallback = |s: &style::ComputedStyle| (s.width.unwrap_or(300.0), s.height.unwrap_or(150.0));
    if let Some(size) = crate::style_query::with_computed_style(state, id, |style| {
        style.filter(|s| s.display_none).map(fallback)
    }) {
        return size;
    }
    crate::forced_layout::ensure_layout_fresh(state);
    let rect = state.layout_rects.borrow().get(&id.0).copied();
    crate::style_query::with_cascade_map(state, |_, styles| match (rect, styles.get(&id)) {
        (Some((_, _, width, height)), Some(s)) => (
            width - s.border.left - s.border.right - s.padding.left - s.padding.right,
            height - s.border.top - s.border.bottom - s.padding.top - s.padding.bottom,
        ),
        (_, Some(s)) => fallback(s),
        _ => (300.0, 150.0),
    })
}

/// Build a child browsing-context realm (an `<iframe>` when `is_aux` is false, or a `window.open`
/// auxiliary window when true): resolve the document HTML from `srcdoc`/`url`, create a fresh
/// Lumen realm, install the browser env + frame overlay, run the document's classic scripts, and
/// register the realm under `node_id`. Returns whether a document was loaded.
fn build_browsing_context(
    scope: &mut Ctx,
    node_id: u32,
    url: &str,
    srcdoc: Option<String>,
    is_aux: bool,
    nav_type: &str,
) -> bool {
    let page_state = host_state(scope);
    let parent = match Realm::current(scope) {
        Ok(parent) => parent,
        Err(error) => {
            let message = error.to_rust_string_lossy(scope);
            page_state
                .console
                .borrow_mut()
                .push(format!("iframe parent realm: {message}"));
            return false;
        }
    };
    let request_fetcher = std::sync::Arc::clone(&page_state.request_fetcher);
    let ws_connector = std::sync::Arc::clone(&page_state.ws_connector);

    // A sandboxed <iframe> without `allow-same-origin` has an opaque origin; storage APIs
    // (e.g. cookieStore) must then throw SecurityError. Read the element's `sandbox` attribute from
    // the parent document. (Auxiliary windows have synthetic node ids and are never sandboxed here.)
    let mut frame_name = String::new();
    let mut legacy_frame = false;
    let mut object = false;
    let id = dom::NodeId(node_id as usize);
    if !is_aux && page_state.doc.borrow().embedded_documents.contains_key(&id) {
        std::sync::Arc::make_mut(&mut page_state.doc.borrow_mut().embedded_documents)
            .shift_remove(&id);
        page_state.bump_dom_version();
    }
    let opaque_origin = !is_aux && {
        let doc = page_state.doc.borrow();
        match &doc.get(dom::NodeId(node_id as usize)).data {
            dom::NodeData::Element(e) => {
                object = e.tag == "object";
                legacy_frame = e.tag == "frame" && !e.attrs.contains_key("sandbox");
                frame_name = e.attrs.get("name").cloned().unwrap_or_default();
                e.attrs
                    .get("sandbox")
                    .map(|s| {
                        !s.split_whitespace()
                            .any(|t| t.eq_ignore_ascii_case("allow-same-origin"))
                    })
                    .unwrap_or(false)
            }
            _ => false,
        }
    };

    let page_url = page_state.page_url.borrow().clone();
    let mut referrer = String::new();
    if !is_aux && srcdoc.is_none() {
        referrer = crate::scripts::element_referrer(
            &page_state.doc.borrow(),
            dom::NodeId(node_id as usize),
            &page_url,
            url,
        )
        .unwrap_or_default();
    }

    // Resolve the frame's document HTML + its base URL (+ the response's charset, if any).
    let (doc, frame_url, frame_charset) = match &srcdoc {
        Some(s) => (parse_frame_text(s), "about:srcdoc".to_owned(), None),
        None => {
            if url.starts_with("blob:") {
                let data = crate::worker::object_url_data(scope, url);
                let Some(crate::worker::ObjectUrlData::Html { bytes, mime }) = data.as_deref()
                else {
                    return false;
                };
                let doc = html::parse_frame_bytes(bytes, mime);
                let charset = doc.source_encoding.map(str::to_owned);
                (doc, url.to_string(), charset)
            } else if let Some((html, charset)) = decode_data_url(url) {
                let mime = url[5..].split([';', ',']).next().unwrap_or_default().trim();
                let mime = if mime.is_empty() { "text/plain" } else { mime };
                if object && !object_document_type(mime) {
                    return false;
                }
                (
                    html::parse_frame_bytes(html.as_bytes(), mime),
                    url.to_string(),
                    charset,
                )
            } else if url.is_empty() || url == "about:blank" {
                (dom::Document::new(), "about:blank".to_string(), None)
            } else {
                // Fetch the document HTML via the host fetcher (envelope JSON: {ok,status,body,...}).
                // The envelope's `url` is the post-redirect final URL — use it as the frame's base.
                let headers = if referrer.is_empty() {
                    "{}".to_owned()
                } else {
                    let mut headers = String::from(r#"{"Referer":"#);
                    crate::primitives::json_escape_into(&referrer, &mut headers);
                    headers.push('}');
                    headers
                };
                let Some((doc, final_url)) = request_fetcher("GET", url, b"", &headers)
                    .and_then(|env| parse_frame_response(&env.into_json(), object))
                else {
                    return false;
                };
                let charset = doc.source_encoding.map(str::to_owned);
                (doc, final_url.unwrap_or_else(|| url.to_string()), charset)
            }
        }
    };

    // An inline srcdoc inherits its embedder's base URL. Keep the frame's
    // own location separate from the URL used to resolve script references.
    let script_base = if srcdoc.is_some() {
        page_url.clone()
    } else {
        frame_url.clone()
    };
    let scripts = collect_scripts(&doc, &script_base);

    let (fetch_tx, fetch_rx) = std::sync::mpsc::channel();
    let (ws_tx, ws_evt_rx) = std::sync::mpsc::channel();
    if frame_url != url {
        referrer.clear();
    }
    let same_origin_parent = !opaque_origin
        && (srcdoc.is_some() || frame_url == "about:blank" || same_origin(&page_url, &frame_url));
    let ctx_global = match Realm::new(scope) {
        Ok(child) => child,
        Err(error) => {
            let message = error.to_rust_string_lossy(scope);
            page_state
                .console
                .borrow_mut()
                .push(format!("iframe creation: {message}"));
            return false;
        }
    };
    if !is_aux && srcdoc.is_none() && !url.is_empty() && url != "about:blank" {
        let mut parent_doc = page_state.doc.borrow_mut();
        if let dom::NodeData::Element(e) = &parent_doc.get(id).data {
            if let Some(src) = e.attrs.get(if object { "data" } else { "src" }).cloned() {
                std::sync::Arc::make_mut(&mut parent_doc.embedded_documents).insert(id, src);
                drop(parent_doc);
                page_state.bump_dom_version();
            }
        }
    }
    let shared: SharedDoc = Rc::new(RefCell::new(doc));
    let state = HostState::with_fetcher(
        shared,
        Rc::clone(&page_state.fetcher),
        request_fetcher.clone(),
        fetch_tx,
        ws_connector,
        ws_tx,
        page_state.cookie_getter.clone(),
        page_state.cookie_setter.clone(),
    );
    // The embedding document remains the sender for the lifetime of this
    // child realm. Nested srcdoc and sandboxed parents have an inherited or
    // opaque origin that cannot be reconstructed from their document URL.
    let parent_origin = scope
        .realm_value_for_host(&parent.global, "browser.frameOrigin")
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_else(|| serialized_origin(&page_url));
    let origin = if opaque_origin {
        "null".to_owned()
    } else if srcdoc.is_some() || frame_url == "about:blank" {
        parent_origin.clone()
    } else {
        serialized_origin(&frame_url)
    };
    scope.set_realm_value_for_host(
        &ctx_global.global,
        "browser.frameOrigin",
        Value::str(origin),
    );
    if !is_aux {
        let _ = state
            .frame_owner
            .set((Rc::downgrade(&page_state), dom::NodeId(node_id as usize)));
    }
    register_host_state(scope, &ctx_global.global, state);
    let parent_addr = scope.object_addr(&parent.global);
    let had_prev = with_frames(scope, |r, scope| {
        r.borrow()
            .iter()
            .any(|f| f.node_id == node_id && scope.object_addr(&f.parent.global) == parent_addr)
    });
    let redirect_count = if frame_url != url && same_origin(url, &frame_url) {
        1.0
    } else {
        0.0
    };
    let child_host = if is_aux {
        crate::HostContext::current()
    } else {
        let (width, height) = frame_content_size(&page_state, dom::NodeId(node_id as usize));
        crate::HostContext::current().child_viewport(width.max(1.0) as u32, height.max(1.0) as u32)
    };
    let nav_type = nav_type.to_string();
    let frame_host = child_host.clone();
    let parent_window = (same_origin_parent && !is_aux).then(|| parent.global.clone());
    let initialized = with_realm(scope, &ctx_global, move |ctx| {
        let _host = child_host.enter();
        let global = ctx.global_this();
        let frame_name_value = js_str(ctx, &frame_name);
        let _ = ctx.member_set(&global, "name", frame_name_value);
        for (key, value) in [
            ("__navType", js_str(ctx, &nav_type)),
            ("__hadPreviousDoc", Value::Bool(had_prev)),
            ("__redirectCount", Value::Num(redirect_count)),
            ("__opaqueOrigin", Value::Bool(opaque_origin)),
        ] {
            let _ = set_host_value(ctx, key, value);
        }
        if let Err(error) = install_browser_environment(ctx, &frame_url) {
            host_state(ctx).console.borrow_mut().push(error.into());
            return false;
        }
        if !referrer.is_empty() {
            if let Ok(document) = ctx.member_get(&global, "document") {
                let value = js_str(ctx, &referrer);
                let _ = ctx.member_set(&document, "referrer", value);
            }
        }
        if let Some(charset) = frame_charset {
            let charset = js_str(ctx, &charset);
            let _ = set_host_value(ctx, "__documentCharset", charset);
        }
        if crate::messaging::install(
            ctx,
            node_id,
            crate::messaging::Endpoint::Frame {
                auxiliary: is_aux,
                same_origin_parent: parent_window,
                parent_origin,
            },
        )
        .is_err()
        {
            return false;
        }
        // The frame DOM is already parsed. Discover sheets before blocking scripts
        // run, so a later snapshot reuses the link's result instead of starting a
        // second request after the parent has observed the frame's load event.
        let state = host_state(ctx);
        {
            let doc = state.doc.borrow();
            if crate::find_by_tag(&doc, doc.root(), "link").is_some() {
                state.author_sheets(&doc);
            }
        }
        ctx.set_import_base_for_host(&script_base);
        for (index, (external, module, source)) in scripts.into_iter().enumerate() {
            let (key, body) = if external {
                // HTTP scripts only need a successful body. Use the same cache-aware
                // loader as module imports. Frame navigation and Fetch/XHR still
                // require the transport's actual status and response headers.
                let body = if source.starts_with("https://") || source.starts_with("http://") {
                    (state.fetcher)(&source).map(|(body, _)| body)
                } else {
                    request_fetcher("GET", &source, b"", "{}").and_then(frame_script_source)
                };
                let Some(body) = body else {
                    continue;
                };
                (source, body)
            } else {
                (format!("{script_base}#inline-module-{index}"), source)
            };
            if module {
                if let Err(error) = ctx.eval_module_for_host(&body, &key) {
                    let message = error.to_rust_string_lossy(ctx);
                    host_state(ctx)
                        .console
                        .borrow_mut()
                        .push(format!("iframe module {key}: {message}"));
                }
            } else {
                eval_source(ctx, &body, &key);
            }
        }
        crate::worker::call_global_fn(ctx, "__fireLifecycleEvents", &[]);
        crate::worker::call_global_fn(ctx, "__enterRealtime", &[]);
        true
    })
    .unwrap_or_else(|error| {
        let message = error.to_rust_string_lossy(scope);
        page_state
            .console
            .borrow_mut()
            .push(format!("iframe realm entry: {message}"));
        false
    });
    if !initialized {
        if let Some(state) = scope.realm_resource_for_host::<HostState>(&ctx_global.global) {
            page_state.console.borrow_mut().extend(
                state
                    .console
                    .borrow()
                    .iter()
                    .map(|error| format!("iframe initialization: {error}")),
            );
        }
        ctx_global.retire(scope);
        scope.collect_garbage_for_host();
        return false;
    }

    // Replace the old document and all of its descendant browsing contexts.
    let replaced = remove_frame(scope, node_id, parent_addr);
    with_frames(scope, |r, _scope| {
        r.borrow_mut().push(FrameRealm {
            writer: None,
            node_id,
            context: ctx_global,
            parent,
            same_origin_parent,
            frameset_host: (legacy_frame && same_origin_parent).then(crate::HostContext::current),
            fetch_rx,
            ws_evt_rx,
            alive: true,
            is_aux,
            generation: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            host: frame_host,
        })
    });
    if replaced {
        scope.collect_garbage_for_host();
    }
    true
}

/// `__framePostToFrame(nodeId, value)`. Page → frame: deliver a message into the frame context.
fn prim_frame_post_to_frame(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node_id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let value = args.get(1);
    let caller = scope.global_this();
    let caller_addr = scope.object_addr(&caller);
    let ctx_g = with_frames(scope, |r, scope| {
        r.borrow()
            .iter()
            .find(|f| {
                f.node_id == node_id
                    && f.alive
                    && scope.object_addr(&f.parent.global) == caller_addr
            })
            .map(|f| f.context.clone())
    });
    if let Some(ctx_g) = ctx_g {
        let _ = with_realm(scope, &ctx_g, move |ctx| {
            crate::worker::call_global_fn(ctx, "__frameAccept", &[value]);
        });
    }
}

fn serialized_origin(url: &str) -> String {
    wurl::Url::parse(url)
        .map(|url| url.origin())
        .unwrap_or_else(|_| "null".into())
}

/// `__framePostToParent(nodeId, value)`. Frame → page: deliver a message to the page window, with
/// the source frame's node id so the page can set `event.source` to its contentWindow.
fn prim_frame_post_to_parent(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node_id = args.get(0).number_value(scope).unwrap_or(0.0);
    let value = args.get(1);
    let origin = scope
        .realm_value_for_host(&scope.global_this(), "browser.frameOrigin")
        .unwrap_or_else(|| Value::str("null"));
    let caller_addr = scope.object_addr(&scope.global_this());
    let page_g = with_frames(scope, |r, scope| {
        r.borrow()
            .iter()
            .find(|f| scope.object_addr(&f.context.global) == caller_addr)
            .map(|f| f.parent.clone())
    })
    .or_else(|| crate::worker::page_context(scope));
    if let Some(page_g) = page_g {
        let _ = with_realm(scope, &page_g, move |ctx| {
            let _ = crate::environment::frames::deliver_to_parent(
                ctx,
                Value::Num(node_id),
                value,
                origin,
            );
        });
    }
}

/// `__frameUnload(nodeId)`. Drop a frame realm (the `<iframe>` was removed or re-navigated).
fn prim_frame_unload(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node_id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let parent_addr = scope.object_addr(&scope.global_this());
    remove_frame(scope, node_id, parent_addr);
    let state = host_state(scope);
    if std::sync::Arc::make_mut(&mut state.doc.borrow_mut().embedded_documents)
        .shift_remove(&dom::NodeId(node_id as usize))
        .is_some()
    {
        state.bump_dom_version();
    }
    scope.collect_garbage_for_host();
}

/// Advance every live frame's loop one pass (fetches + ws + timers + microtasks), each in its own
/// context. Returns `(did_work, in_flight)` like [`crate::worker::pump_workers`].
fn realm_is_active(scope: &mut Ctx, realm: &Realm) -> bool {
    let address = scope.object_addr(&realm.global);
    with_frames(scope, |r, scope| {
        r.borrow()
            .iter()
            .any(|entry| scope.object_addr(&entry.context.global) == address)
    })
}

/// Each frame has a separate timer queue. Permit its intervals to run once
/// per outer drain even when the parent repeatedly pumps child jobs.
pub(crate) fn begin_frame_drain(scope: &mut Ctx) {
    let mut realms = Vec::new();
    with_frames(scope, |r, _| {
        realms.extend(
            r.borrow()
                .iter()
                .filter(|f| f.alive)
                .map(|f| f.context.clone()),
        );
    });
    for realm in realms {
        let _ = with_realm(scope, &realm, |ctx| {
            crate::worker::call_global_fn(ctx, "__beginDrain", &[]);
        });
    }
}

/// Deliver layout-dependent notifications once per rendering turn. Running
/// this in the inner timer pump would repeatedly force layout before paint.
pub(crate) fn notify_frame_images(scope: &mut Ctx) -> bool {
    let frames = with_frames(scope, |r, _| {
        r.borrow()
            .iter()
            .filter(|f| f.alive && !f.is_aux)
            .map(|f| (f.context.clone(), f.host.clone()))
            .collect::<Vec<_>>()
    });
    let mut dirty = false;
    for (realm, host) in frames {
        if !realm_is_active(scope, &realm) {
            continue;
        }
        dirty |= with_realm(scope, &realm, move |ctx| {
            let _host = host.enter();
            let mut ran = false;
            let state = host_state(ctx);
            let ready = std::mem::take(&mut *state.frame_image_loads.borrow_mut());
            for id in ready {
                if state.image_natural.borrow().contains_key(&id) {
                    if let Ok(el) =
                        crate::environment::call(ctx, "__nodeById", &[Value::Num(id as f64)])
                    {
                        if let Ok(ev) = crate::environment::event(ctx, "Event", "load", &[]) {
                            let _ = crate::environment::invoke(ctx, &el, "dispatchEvent", &[ev]);
                        }
                    }
                    ran = true;
                }
            }
            crate::microtask_checkpoint(ctx);
            ran |= matches!(
                crate::environment::call(ctx, "__frameIntersections", &[]),
                Ok(Value::Bool(true))
            );
            crate::microtask_checkpoint(ctx);
            ran
        })
        .unwrap_or(false);
    }
    dirty
}

pub fn pump_frames(scope: &mut Ctx) -> (bool, usize) {
    let mut ctxs: Vec<Realm> = Vec::new();
    let mut fetches: Vec<(Realm, FetchCompletion)> = Vec::new();
    let mut ws_events: Vec<(Realm, WsEvent)> = Vec::new();
    with_frames(scope, |r, _scope| {
        for f in r.borrow().iter().filter(|f| f.alive) {
            ctxs.push(f.context.clone());
            while let Ok(c) = f.fetch_rx.try_recv() {
                fetches.push((f.context.clone(), c));
            }
            while let Ok(e) = f.ws_evt_rx.try_recv() {
                ws_events.push((f.context.clone(), e));
            }
        }
    });

    let mut did_work = false;
    for (realm, completion) in fetches {
        if !realm_is_active(scope, &realm) {
            continue;
        }
        let _ = with_realm(scope, &realm, move |ctx| {
            deliver_fetch_completion(ctx, completion);
            crate::microtask_checkpoint(ctx);
        });
        did_work = true;
    }
    for (realm, (id, kind, payload)) in ws_events {
        if !realm_is_active(scope, &realm) {
            continue;
        }
        let _ = with_realm(scope, &realm, move |ctx| {
            deliver_ws_event(ctx, id, kind, &payload);
            crate::microtask_checkpoint(ctx);
        });
        did_work = true;
    }
    let mut in_flight = 0;
    for realm in ctxs {
        if !realm_is_active(scope, &realm) {
            continue;
        }
        if let Ok((ran, pending)) = with_realm(scope, &realm, |ctx| {
            let ran = run_due_timers(ctx);
            crate::microtask_checkpoint(ctx);
            (ran, host_state(ctx).in_flight.get())
        }) {
            did_work |= ran;
            in_flight += pending;
        }
    }
    (did_work, in_flight)
}

/// Pull the `body` field out of a request envelope JSON (`{"ok":..,"body":"..."}`) without a JSON
/// dependency: find `"body"`, then decode the following JSON string literal.
/// Decode a `data:` URL into its document text + charset (None for a non-data URL). Handles the
/// `data:[<mediatype>][;base64],<data>` form; the fragment is the document's, not part of the body.
pub(super) fn decode_data_url(url: &str) -> Option<(String, Option<String>)> {
    let rest = url
        .strip_prefix("data:")
        .or_else(|| url.strip_prefix("DATA:"))?;
    // The fragment is not part of the data.
    let rest = rest.split('#').next().unwrap_or(rest);
    let comma = rest.find(',')?;
    let meta = &rest[..comma];
    let data = &rest[comma + 1..];
    let meta_l = meta.to_ascii_lowercase();
    let charset = meta_l
        .find("charset=")
        .map(|i| {
            meta_l[i + "charset=".len()..]
                .split(';')
                .next()
                .unwrap_or("")
                .to_string()
        })
        .filter(|s| !s.is_empty());
    let bytes = if meta_l.trim_end().ends_with(";base64") {
        crate::primitives::base64_decode(std::str::from_utf8(&percent_decode_bytes(data)).ok()?)?
    } else {
        // application/x-www-form-urlencoded-style spaces aren't special here; just percent-decode.
        percent_decode_bytes(data)
    };
    Some((String::from_utf8_lossy(&bytes).into_owned(), charset))
}

fn percent_decode_bytes(input: &str) -> Vec<u8> {
    let b = input.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && (b[i + 1] as char).is_ascii_hexdigit()
            && (b[i + 2] as char).is_ascii_hexdigit()
        {
            let h = (b[i + 1] as char).to_digit(16).unwrap() as u8;
            let l = (b[i + 2] as char).to_digit(16).unwrap() as u8;
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn parse_frame_text(text: &str) -> dom::Document {
    if text.is_empty() {
        dom::Document::new()
    } else {
        html::parse(text)
    }
}

/// The text field is lossy for non-UTF-8 responses. Use the original bytes
/// so frame navigation honors the same BOM, header and meta rules as the page.
fn object_document_type(mime: &str) -> bool {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    mime.starts_with("text/")
        || mime.ends_with("+xml")
        || matches!(mime.as_str(), "application/xml" | "application/json")
}

fn parse_frame_response(env: &str, object: bool) -> Option<(dom::Document, Option<String>)> {
    let response: serde_json::Value = serde_json::from_str(env).ok()?;
    let url = response["url"]
        .as_str()
        .filter(|u| !u.is_empty())
        .map(str::to_owned);
    let decoded;
    let bytes = match response["bodyBase64"].as_str() {
        Some(encoded) => {
            decoded = crate::primitives::base64_decode(encoded)?;
            decoded.as_slice()
        }
        None => response["body"].as_str()?.as_bytes(),
    };
    let content_type = response["contentType"].as_str().unwrap_or_default();
    if object
        && (response["ok"] == false
            || response["status"]
                .as_u64()
                .is_some_and(|s| !(200..300).contains(&s))
            || !object_document_type(content_type))
    {
        return None;
    }
    let mut doc = if bytes.is_empty() {
        dom::Document::new()
    } else {
        html::parse_frame_bytes(bytes, content_type)
    };
    // A nested frame inherits the policy of its own embedding document.
    doc.referrer_policy = response["headers"].as_array().and_then(|headers| {
        headers.iter().find_map(|pair| {
            if pair[0].as_str()?.eq_ignore_ascii_case("referrer-policy") {
                return pair[1].as_str().map(Into::into);
            }
            None
        })
    });
    Some((doc, url))
}

/// Use the transport bytes directly for large embedded players. Synthetic
/// responses from embedders still arrive as JSON envelopes.
fn frame_script_source(response: crate::FetchResponse) -> Option<String> {
    match response {
        crate::FetchResponse::Http { status, body, .. } => {
            (200..300).contains(&status).then(|| {
                String::from_utf8(body)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
            })
        }
        crate::FetchResponse::Json(json) => {
            let mut response: serde_json::Value = serde_json::from_str(&json).ok()?;
            if response["ok"] == false
                || response["status"]
                    .as_u64()
                    .is_some_and(|s| !(200..300).contains(&s))
            {
                return None;
            }
            match response["body"].take() {
                serde_json::Value::String(source) => Some(source),
                _ => None,
            }
        }
    }
}

/// The serialized origin never includes credentials, a path, query or fragment.
pub(crate) fn origin_referrer(page: &str, dest: &str, policy: &str) -> Option<String> {
    let from = wurl::Url::parse(page).ok()?;
    let to = wurl::Url::parse(dest).ok()?;
    if !matches!(from.scheme(), "http" | "https")
        || !matches!(to.scheme(), "http" | "https")
        || (from.scheme() == "https" && to.scheme() == "http")
    {
        return None;
    }
    let origin = from.origin();
    match policy.trim().to_ascii_lowercase().as_str() {
        "strict-origin" | "origin" => {}
        "strict-origin-when-cross-origin" if origin != to.origin() => {}
        _ => return None,
    }
    Some(format!("{origin}/"))
}

/// Whether two URLs share an origin (scheme + authority), for the redirect-timing same-origin check.
fn same_origin(a: &str, b: &str) -> bool {
    match (wurl::Url::parse(a), wurl::Url::parse(b)) {
        (Ok(a), Ok(b)) => {
            let origin = a.origin();
            origin != "null" && origin == b.origin()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    #[test]
    fn frame_scripts_decode_transport_bytes_and_ignore_error_pages() {
        let script = |status| FetchResponse::Http {
            status,
            status_text: String::new(),
            url: String::new(),
            content_type: "text/javascript".into(),
            headers: vec![],
            body: b"let x = '\xff'".to_vec(),
        };
        assert_eq!(
            super::frame_script_source(script(200)).as_deref(),
            Some("let x = '�'")
        );
        assert!(super::frame_script_source(script(404)).is_none());
        assert_eq!(
            super::frame_script_source(r#"{"body":"\ud83d\ude80"}"#.into()).as_deref(),
            Some("🚀")
        );
        assert!(super::frame_script_source(r#"{"status":500,"body":"error"}"#.into()).is_none());
    }

    #[test]
    fn hidden_frame_ignores_stale_boxes_without_forcing_parent_layout() {
        set_device_metrics(800, 600, 1.0);
        let doc = html::parse(&format!(
            "<html><body><div style='display:none'><iframe style='width:123px'></iframe></div>{}</body></html>",
            "<p>unrelated</p>".repeat(1024)
        ));
        let id = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "iframe"))
            .unwrap();
        let parent = doc.get(id).parent.unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        state
            .layout_rects
            .borrow_mut()
            .insert(id.0, (0., 0., 700., 500.));
        state.bump_dom_version();
        assert_eq!(super::frame_content_size(&state, id), (123., 150.));
        assert_ne!(state.rects_dom_version.get(), state.dom_version.get());
        if let dom::NodeData::Element(e) = &mut state.doc.borrow_mut().get_mut(parent).data {
            e.attrs.shift_remove("style");
        }
        state.bump_dom_version();
        assert_eq!(super::frame_content_size(&state, id).0, 123.);
        assert_eq!(state.rects_dom_version.get(), state.dom_version.get());
    }

    #[test]
    fn iframe_referrer_uses_element_meta_and_response_policy() {
        let refer = |markup: &str, headers: &str| {
            let env = format!(r#"{{"body":"{markup}","headers":[{headers}]}}"#);
            let (doc, _) = super::parse_frame_response(&env, false).unwrap();
            let mut ids = Vec::new();
            crate::collect_by_tag(&doc, doc.root(), "iframe", &mut ids);
            crate::scripts::element_referrer(
                &doc,
                ids[0],
                "https://parent.test/private?secret",
                "https://child.test/embed",
            )
        };
        let header = r#"["Referrer-Policy","no-referrer"]"#;
        assert_eq!(
            refer("<iframe>", "").as_deref(),
            Some("https://parent.test/")
        );
        assert_eq!(refer("<iframe>", header), None);
        assert_eq!(
            refer("<meta name=referrer content=no-referrer><iframe>", ""),
            None
        );
        assert_eq!(refer("<iframe referrerpolicy=no-referrer>", ""), None);
        assert_eq!(
            refer("<iframe referrerpolicy=origin>", header).as_deref(),
            Some("https://parent.test/")
        );
    }

    #[test]
    fn frame_origin_disclosure_is_limited_to_requested_web_origins() {
        let source = "https://user:pw@parent.test:8443/private?q=secret#fragment";
        let policy = "strict-origin-when-cross-origin";
        assert_eq!(
            super::origin_referrer(source, "https://child.test/embed", policy).as_deref(),
            Some("https://parent.test:8443/")
        );
        for dest in [
            "http://child.test/",
            "data:text/html,test",
            "file:///tmp/a",
            "about:blank",
        ] {
            assert_eq!(super::origin_referrer(source, dest, policy), None);
        }
        for policy in ["", "no-referrer", "same-origin", "invalid"] {
            assert_eq!(
                super::origin_referrer(source, "https://child.test/", policy),
                None
            );
        }
    }

    #[test]
    fn frame_native_access_respects_opaque_origins() {
        let doc = html::parse("<!doctype html><body></body>");
        let (_, results) = run_with_dom(
            doc,
            vec![r#"
            var same = document.createElement('iframe');
            same.srcdoc = '<p>same origin</p>';
            document.body.appendChild(same);
            var opaque = document.createElement('iframe');
            opaque.setAttribute('sandbox', 'allow-scripts');
            opaque.srcdoc = '<p>opaque origin</p>';
            document.body.appendChild(opaque);
            setTimeout(function () {
                console.log(typeof hostTestBridge.__frameGet(same.__node, 'document'));
                console.log(typeof hostTestBridge.__frameGet(opaque.__node, 'document'));
                console.log(hostTestBridge.__frameSet(opaque.__node, 'secret', 'changed'));
                console.log(opaque.contentDocument === null);
            }, 0);
        "#
            .to_string()],
            "https://example.test/",
        );
        assert!(results.iter().all(|r| r.error.is_none()), "{results:?}");
        let console: Vec<_> = results.into_iter().flat_map(|r| r.console).collect();
        assert_eq!(console, ["object", "undefined", "false", "true"]);
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::*;
    use crate::*;

    #[test]
    fn replacing_and_unloading_frames_releases_old_documents() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let page = Realm::current(ctx).unwrap_or_else(|_| panic!("page realm"));
        crate::set_page_context(ctx, page);
        assert!(eval_source(
            ctx,
            "var f = document.createElement('iframe'); document.body.appendChild(f);",
            "fixture"
        )
        .error
        .is_none());
        for iteration in 0..6 {
            let loaded = eval_source(
                ctx,
                "if (!f.isConnected) document.body.appendChild(f); hostTestBridge.__iframeLoad(f.__node, 'about:blank', '<body>first<script type=module>export const cycle = {document}; globalThis.saved = () => cycle;</script></body>');",
                "load",
            );
            assert_eq!(
                loaded.value.as_deref(),
                Some("true"),
                "load {iteration}: {loaded:?}"
            );
            assert_eq!(
                eval_source(
                    ctx,
                    "typeof hostTestBridge.__frameGet(f.__node, 'saved')",
                    "module"
                )
                .value
                .as_deref(),
                Some("function")
            );
            let old = with_frames(ctx, |r, ctx| {
                let frame = r.borrow().last().unwrap().context.clone();
                let state = ctx
                    .realm_resource_for_host::<HostState>(&frame.global)
                    .unwrap();
                Rc::downgrade(&state)
            });
            let (id, parent) = with_frames(ctx, |r, ctx| {
                let frames = r.borrow();
                let frame = frames.last().unwrap();
                (frame.node_id, ctx.object_addr(&frame.parent.global))
            });
            assert!(!remove_frame(ctx, id + 1, parent));
            assert!(!remove_frame(ctx, id, None));
            assert!(old.upgrade().is_some());
            let replaced = eval_source(
                ctx,
                "hostTestBridge.__iframeLoad(f.__node, 'about:blank', '<body>second</body>');",
                "replace",
            );
            assert_eq!(
                replaced.value.as_deref(),
                Some("true"),
                "replace {iteration}: {replaced:?}"
            );
            ctx.collect_garbage_for_host();
            assert!(
                old.upgrade().is_none(),
                "renavigation must retire the old document"
            );
            let last = with_frames(ctx, |r, ctx| {
                let frame = r.borrow().last().unwrap().context.clone();
                let state = ctx
                    .realm_resource_for_host::<HostState>(&frame.global)
                    .unwrap();
                Rc::downgrade(&state)
            });
            assert!(eval_source(ctx, "f.remove();", "unload").error.is_none());
            ctx.collect_garbage_for_host();
            assert!(
                last.upgrade().is_none(),
                "unloaded document must be reclaimed"
            );
            assert!(with_frames(ctx, |r, _ctx| r.borrow().is_empty()));
        }
        clear_frames(ctx);
        crate::clear_workers(ctx);
    }
}

#[cfg(test)]
mod response_tests {
    use super::*;

    #[test]
    fn objects_fall_back_on_http_errors_and_leave_raster_decoding_to_images() {
        for (status, mime, document) in [
            (404, "text/html", false),
            (200, "image/png", false),
            (200, "text/html", true),
        ] {
            let env = serde_json::json!({"status":status, "contentType":mime, "body":"<p>test"});
            assert_eq!(
                parse_frame_response(&env.to_string(), true).is_some(),
                document
            );
        }
    }

    #[test]
    fn frame_scripts_require_executable_markup_and_a_valid_namespace() {
        let markup = "<html xmlns='http://www.w3.org/1999/xhtml'><script>run()</script></html>";
        for (mime, body, count) in [
            ("text/html", markup, 1),
            ("TEXT/PLAIN; charset=UTF-8", markup, 0),
            ("image/png", markup, 0),
            ("text/xml", markup, 1),
            ("text/xml", "<script>run()</script>", 0),
            ("text/xml", "<script xmlns='urn:other'>run()</script>", 0),
            (
                "text/xml",
                "<html xmlns='http://www.w3.org/1999/xhtml'><p/></p><script>run()</script></html>",
                0,
            ),
        ] {
            let env = serde_json::json!({"contentType":mime,"body":body});
            let (doc, _) = parse_frame_response(&env.to_string(), false).unwrap();
            assert_eq!(
                collect_scripts(&doc, "https://example.test/").len(),
                count,
                "{mime} {body}"
            );
        }
    }

    #[test]
    fn frame_batches_decode_original_bytes_without_sharing_state() {
        for (label, pair, expected) in [
            ("big5", [0xa4, 0x40], "一"),
            ("euc-kr", [0xb0, 0xa1], "가"),
            ("euc-jp", [0xa4, 0xa2], "あ"),
        ] {
            let mut bytes = format!("<meta charset={label}><body>").into_bytes();
            bytes.extend(pair.repeat(1000));
            // A final incomplete sequence must not affect the next document.
            bytes.push(pair[0]);
            let env = serde_json::json!({
                "contentType": "text/html",
                "body": String::from_utf8_lossy(&bytes),
                "bodyBase64": crate::primitives::base64_encode(&bytes),
            });
            let (doc, _) = parse_frame_response(&env.to_string(), false).unwrap();
            assert!(doc.source_encoding.unwrap().eq_ignore_ascii_case(label));
            let text = expected.repeat(1000) + "�";
            assert!(
                (0..doc.len()).any(|id| matches!(&doc.get(dom::NodeId(id)).data,
                dom::NodeData::Text(value) if value == &text))
            );
        }
    }
}
