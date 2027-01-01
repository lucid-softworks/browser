//! Dedicated workers run in separate Lumen realms, pumped on the page session thread.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

use crate::primitives::{arg_str, js_str, set_fn};
use crate::{
    deliver_fetch_completion, deliver_ws_event, eval_source, host_get, host_state,
    install_browser_environment, register_host_state, run_due_timers, with_realm, Ctx,
    FetchCompletion, HostState, NativeArgs, NativeReturn, Realm, SharedDoc, Value, ValueExt,
    WsEvent,
};

fn install_scope(
    ctx: &mut Ctx,
    href: &Value,
    worker_name: Value,
    module: bool,
) -> Result<(), Value> {
    let g = ctx.global_this();
    let interfaces = crate::wrappers::Interfaces::new(ctx)?;
    for name in ["WorkerNavigator", "WorkerLocation"] {
        interfaces.install(ctx, name, None, false)?;
    }
    let symbol = ctx.member_get(&g, "Symbol")?;
    let instance = ctx.member_get(&symbol, "hasInstance")?;
    let define = ctx
        .realm_value_for_host(&g, "browser.defineProperty")
        .expect("wrapper intrinsics");
    for name in ["WorkerGlobalScope", "DedicatedWorkerGlobalScope"] {
        let ctor = ctx.new_native_fn(name, 0, Rc::new(|_, _, _| Ok(Value::Undefined)));
        let check = ctx.new_native_fn(
            "[Symbol.hasInstance]",
            1,
            Rc::new(|ctx, _, args| {
                Ok(Value::Bool(
                    args.first().and_then(|v| ctx.object_addr(v))
                        == ctx.object_addr(&ctx.global_this()),
                ))
            }),
        );
        let descriptor = ctx.new_object_with_proto(&Value::Null);
        ctx.member_set(&descriptor, "value", check)?;
        ctx.invoke(
            define.clone(),
            Value::Undefined,
            &[ctor.clone(), instance.clone(), descriptor],
        )?;
        interfaces.builtin(ctx, &g, name, ctor)?;
    }
    let url = ctx.member_get(&g, "URL")?;
    if let Ok(parsed) = ctx.construct_value(url, std::slice::from_ref(href)) {
        let location = Value::Obj(ctx.new_object());
        for key in [
            "href", "protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin",
        ] {
            let component = ctx.member_get(&parsed, key)?.to_rust_string_lossy(ctx);
            let getter = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, _, _| Ok(js_str(ctx, &component))),
            );
            ctx.define_accessor_value(&location, key, Some(getter), None, true);
        }
        let address = ctx.member_get(&parsed, "href")?.to_rust_string_lossy(ctx);
        let stringify = ctx.new_native_fn(
            "toString",
            0,
            Rc::new(move |ctx, _, _| Ok(js_str(ctx, &address))),
        );
        ctx.member_set(&location, "toString", stringify)?;
        interfaces.builtin(ctx, &g, "location", location)?;
    }
    // Pool workers commonly inspect their name in the first line of the
    // script to determine whether to start more workers.
    let getter = ctx.new_native_fn(
        "get name",
        0,
        Rc::new(move |_, _, _| Ok(worker_name.clone())),
    );
    ctx.define_accessor_value(&g, "name", Some(getter), None, true);
    for key in ["onmessage", "onmessageerror", "onerror"] {
        ctx.member_set(&g, key, Value::Null)?;
    }
    ctx.set_realm_value_for_host(&g, "browser.workerBase", href.clone());
    let import = ctx.new_native_fn(
        "importScripts",
        0,
        Rc::new(move |ctx, obj, args| {
            if module {
                return Err(ctx.make_error("TypeError", "Module workers cannot use importScripts"));
            }
            import_scripts(ctx, obj, args)
        }),
    );
    ctx.member_set(&g, "importScripts", import)
}

fn network_error(ctx: &mut Ctx, reason: &str) -> Result<Value, Value> {
    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
    let message = format!("Failed to execute 'importScripts' on 'WorkerGlobalScope': {reason}");
    Err(ctx.construct_value(ctor, &[Value::str(message), Value::str("NetworkError")])?)
}

fn import_scripts(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let global = ctx.global_this();
    let base = ctx
        .realm_value_for_host(&global, "browser.workerBase")
        .expect("worker base");
    for raw in args {
        let url = ctx.member_get(&global, "URL")?;
        let parsed = ctx.construct_value(url, &[raw.clone(), base.clone()])?;
        let href = ctx.member_get(&parsed, "href")?;
        let address = href.to_rust_string_lossy(ctx);
        let Some(env) = (host_state(ctx).request_fetcher)("GET", &address, b"", "{}") else {
            return network_error(ctx, &format!("could not load {address}"));
        };
        let json = ctx.member_get(&global, "JSON")?;
        let parse = ctx.member_get(&json, "parse")?;
        let envelope = js_str(ctx, &env.into_json());
        let Ok(response) = ctx.invoke(parse, json, &[envelope]) else {
            return network_error(ctx, &format!("bad response for {address}"));
        };
        if !ctx.member_get(&response, "ok")?.boolean_value(ctx) {
            let status = ctx
                .member_get(&response, "status")?
                .to_rust_string_lossy(ctx);
            return network_error(ctx, &format!("HTTP {status} for {address}"));
        }
        let body = ctx.member_get(&response, "body")?;
        let body = if body.boolean_value(ctx) {
            body
        } else {
            Value::str("")
        };
        prim_run_worker_script(
            ctx,
            NativeArgs::new(&[body, href]),
            &mut NativeReturn::default(),
        );
    }
    Ok(Value::Undefined)
}

/// One live worker: its own realm. The interpreter registers a `HostState` per global and
/// keeps the worker global alive for the whole worker lifetime. `fetch_rx`/`ws_evt_rx` are the
/// worker's own async-IO channels, drained by [`pump_workers`] in the worker's context so `fetch()`
/// / `XMLHttpRequest` / `WebSocket` resolve inside the worker just like on the page.
struct WorkerRealm {
    id: u32,
    context: Realm,
    parent: Realm,
    fetch_rx: Receiver<FetchCompletion>,
    ws_evt_rx: Receiver<WsEvent>,
    alive: bool,
}

#[derive(Default)]
struct WorkerReg {
    /// Fallback for the iframe bridge. Worker replies use their own parent.
    page_context: Option<Realm>,
    realms: Vec<WorkerRealm>,
    object_urls: std::collections::HashMap<String, ObjectUrlEntry>,
}

#[derive(Clone, Default)]
struct WorkerRegistry(Rc<RefCell<WorkerReg>>);

fn with_workers<T>(
    scope: &mut Ctx,
    callback: impl FnOnce(&Rc<RefCell<WorkerReg>>, &mut Ctx) -> T,
) -> T {
    if !scope.op_state().has::<WorkerRegistry>() {
        scope.op_state().put(WorkerRegistry::default());
    }
    let registry = scope.op_state().get::<WorkerRegistry>().unwrap().0.clone();
    callback(&registry, scope)
}

struct ObjectUrlEntry {
    owner: usize,
    data: Rc<ObjectUrlData>,
}

pub(crate) enum ObjectUrlData {
    Script {
        source: String,
        javascript_mime: bool,
    },
    Html {
        bytes: Vec<u8>,
        mime: String,
    },
}

/// Keep Blob bytes outside the URL. A nested realm may consume a URL created
/// by its parent, so the registry lives alongside the session's worker realms.
pub(crate) fn object_url(ctx: &mut Ctx, data: ObjectUrlData) -> Result<Value, Value> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| ctx.make_error("Error", "Cannot allocate object URL"))?;
    let origin = crate::environment::location::origin(ctx);
    let url = format!("blob:{origin}/{:032x}", u128::from_be_bytes(id));
    let owner = ctx.object_addr(&ctx.global_this()).expect("realm global");
    with_workers(ctx, |r, _| {
        r.borrow_mut().object_urls.insert(
            url.clone(),
            ObjectUrlEntry {
                owner,
                data: Rc::new(data),
            },
        );
    });
    Ok(Value::from_string(url))
}

fn lookup_object_url(reg: &WorkerReg, origin: &str, url: &str) -> Option<Rc<ObjectUrlData>> {
    let key = url.split('#').next()?;
    if !key.starts_with(&format!("blob:{origin}/")) {
        return None;
    }
    reg.object_urls.get(key).map(|entry| Rc::clone(&entry.data))
}

pub(crate) fn object_url_data(ctx: &mut Ctx, url: &str) -> Option<Rc<ObjectUrlData>> {
    let origin = crate::environment::location::origin(ctx);
    with_workers(ctx, |r, _| lookup_object_url(&r.borrow(), &origin, url))
}

/// The native module loader runs without a mutable JS context. Look up
/// imports in the same live store without keeping worker realms alive.
pub(crate) fn module_blob_reader(ctx: &mut Ctx) -> impl Fn(&str, &str) -> Option<String> + use<> {
    with_workers(ctx, |store, _| {
        let registry = Rc::downgrade(store);
        move |origin: &str, url: &str| {
            let data = lookup_object_url(&registry.upgrade()?.borrow(), origin, url)?;
            match data.as_ref() {
                ObjectUrlData::Script {
                    source,
                    javascript_mime: true,
                } => Some(source.clone()),
                _ => None,
            }
        }
    })
}

pub(crate) fn revoke_object_url(ctx: &mut Ctx, url: &str) {
    if !url.starts_with("blob:")
        || !url.starts_with(&format!(
            "blob:{}/",
            crate::environment::location::origin(ctx)
        ))
    {
        return;
    }
    with_workers(ctx, |r, _| {
        r.borrow_mut().object_urls.remove(url);
    });
}

/// Register the page (top-level) context so worker → page message delivery can find it. Called once
/// after the session context is created.
pub(crate) fn set_page_context(scope: &mut Ctx, ctx: Realm) {
    with_workers(scope, |r, _scope| r.borrow_mut().page_context = Some(ctx));
}

/// Drop all worker realms and the page-context reference when a session tears down.
pub fn clear_workers(scope: &mut Ctx) {
    with_workers(scope, |r, _scope| {
        let mut reg = r.borrow_mut();
        reg.realms.clear();
        reg.object_urls.clear();
        reg.page_context = None;
    });
}

/// Stop workers owned by a discarded document/worker, recursively.
pub(crate) fn retire_children(scope: &mut Ctx, parent: &Value) {
    let parent_addr = scope.object_addr(parent);
    let retired = with_workers(scope, |r, _scope| {
        let mut reg = r.borrow_mut();
        // URLs can be consumed from sibling realms. Revoke only entries
        // created by this retiring realm, leaving active readers intact.
        reg.object_urls
            .retain(|_, entry| Some(entry.owner) != parent_addr);
        let (retired, live): (Vec<_>, Vec<_>) = std::mem::take(&mut reg.realms)
            .into_iter()
            .partition(|w| _scope.object_addr(&w.parent.global) == parent_addr);
        reg.realms = live;
        retired
    });
    for worker in retired {
        worker.context.retire(scope);
    }
}

/// Install the worker bridge natives onto a context's global (page and worker contexts alike, so a
/// worker can spawn sub-workers).
pub(crate) fn register_worker_natives(scope: &mut Ctx, global: &Value) {
    set_fn(scope, global, "__workerCreate", prim_worker_create);
    set_fn(
        scope,
        global,
        "__workerPostToWorker",
        prim_worker_post_to_worker,
    );
    set_fn(
        scope,
        global,
        "__workerPostToParent",
        prim_worker_post_to_parent,
    );
    set_fn(scope, global, "__workerTerminate", prim_worker_terminate);
    set_fn(scope, global, "__runWorkerScript", prim_run_worker_script);
}

// Only fetch same-origin module entries. Do not follow an unchecked
// redirect or evaluate an error response as JavaScript.
fn module_entry(ctx: &mut Ctx, url: &str, origin: &str) -> Option<String> {
    let parsed = wurl::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.origin() != origin {
        return None;
    }
    let crate::FetchResponse::Http {
        status: 200..=299,
        content_type,
        body,
        ..
    } = (host_state(ctx).request_fetcher)("GET", url, b"", r#"{"X-Lucid-No-Redirect":"1"}"#)?
    else {
        return None;
    };
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    if dom::ScriptType::from_label(&mime) != dom::ScriptType::Classic {
        return None;
    }
    Some(String::from_utf8_lossy(&body).into_owned())
}

/// Create the worker realm and arrange for its script to run before incoming messages.
fn prim_worker_create(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let script_url = arg_str(scope, &args, 1);
    let module = matches!(args.get(4), Value::Bool(true));
    let origin = crate::environment::location::origin(scope);
    let worker_name = match args.get(3) {
        name @ Value::Str(_) => name,
        _ => Value::str(""),
    };
    // Optional inline source (e.g. a decoded data:/blob: worker) to run instead of fetching.
    let inline_src: Option<String> = if script_url.starts_with("blob:") {
        let data = object_url_data(scope, &script_url);
        let Some(ObjectUrlData::Script { source, .. }) = data.as_deref() else {
            rv.set_bool(false);
            return;
        };
        Some(source.clone())
    } else {
        let a = args.get(2);
        if a.is_string() {
            Some(a.to_rust_string_lossy(scope))
        } else {
            None
        }
    };

    // Inherit the page's network capabilities (synchronous `__request` powers importScripts; the
    // async fetch/WebSocket channels are the worker's own, drained by pump_workers in its context).
    let page_state = host_state(scope);
    let Ok(parent) = Realm::current(scope) else {
        rv.set_bool(false);
        return;
    };
    let request_fetcher = std::sync::Arc::clone(&page_state.request_fetcher);
    let ws_connector = std::sync::Arc::clone(&page_state.ws_connector);
    let cookie_getter = std::sync::Arc::clone(&page_state.cookie_getter);
    let cookie_setter = std::sync::Arc::clone(&page_state.cookie_setter);
    let (fetch_tx, fetch_rx) = std::sync::mpsc::channel();
    let (ws_tx, ws_evt_rx) = std::sync::mpsc::channel();

    let Ok(ctx_global) = Realm::new(scope) else {
        rv.set_bool(false);
        return;
    };
    let doc: SharedDoc = Rc::new(RefCell::new(dom::Document::new()));
    let state = HostState::with_fetcher(
        doc,
        Rc::clone(&page_state.fetcher),
        request_fetcher,
        fetch_tx,
        ws_connector,
        ws_tx,
        cookie_getter,
        cookie_setter,
    );
    register_host_state(scope, &ctx_global.global, state);
    let realtime = crate::timers::is_realtime(scope);
    let context = ctx_global.clone();
    let initialized = with_realm(scope, &ctx_global, move |cscope| {
        // Each worker needs its own store before either a blob script or importScripts runs.
        if lumen_web::install_wasm_in_realm(cscope).is_err()
            || install_browser_environment(cscope, &script_url).is_err()
        {
            return false;
        }
        if realtime {
            crate::timers::enter_realtime(cscope);
        }
        let href = js_str(cscope, &script_url);
        if crate::eval_loop::remove_globals(
            cscope,
            &[
                "window",
                "document",
                "MutationObserver",
                "MutationRecord",
                "webkitURL",
                "MediaSource",
                "SourceBuffer",
            ],
        )
        .is_err()
            || install_scope(cscope, &href, worker_name, module).is_err()
            || crate::messaging::install(cscope, id, crate::messaging::Endpoint::Worker).is_err()
        {
            return false;
        }
        // A worker script performs its own microtask checkpoint. Running it
        // in the constructor would drain the creator's promise jobs with
        // worker globals, before the creator's current task has returned.
        // Keep the already resolved blob source even if its URL is revoked.
        let start = cscope.new_native_fn(
            "startWorker",
            0,
            Rc::new(move |ctx, _, _| {
                let href = js_str(ctx, &script_url);
                if module {
                    ctx.set_import_base_for_host(&script_url);
                    let source = inline_src
                        .clone()
                        .or_else(|| module_entry(ctx, &script_url, &origin));
                    if !source
                        .is_some_and(|src| ctx.eval_module_for_host(&src, &script_url).is_ok())
                    {
                        let parent = worker_owner(ctx, f64::from(id));
                        if let Some(parent) = parent {
                            let url = script_url.clone();
                            let _ = with_realm(ctx, &parent, move |owner| {
                                let _ = crate::environment::channel::worker_error(
                                    owner,
                                    f64::from(id),
                                    url,
                                );
                            });
                        }
                    }
                } else if let Some(src) = &inline_src {
                    let source = js_str(ctx, src);
                    call_global_fn(ctx, "__runWorkerScript", &[source, href]);
                } else {
                    call_global_fn(ctx, "importScripts", &[href]);
                }
                Ok(Value::Undefined)
            }),
        );
        if crate::timers::queue_task(cscope, start).is_err() {
            return false;
        }
        with_workers(cscope, |r, _scope| {
            r.borrow_mut().realms.push(WorkerRealm {
                id,
                context,
                parent,
                fetch_rx,
                ws_evt_rx,
                alive: true,
            })
        });
        true
    })
    .unwrap_or(false);
    if !initialized {
        ctx_global.retire(scope);
        scope.collect_garbage_for_host();
        rv.set_bool(false);
        return;
    }

    rv.set_bool(true);
}

/// `__runWorkerScript(src, url)`. Run `src` as a TOP-LEVEL script in the current (worker) context so
/// its declarations become worker-global properties. Used for the top script and each importScripts.
fn prim_run_worker_script(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let src = arg_str(scope, &args, 0);
    let url = arg_str(scope, &args, 1);
    let out = eval_source(scope, &src, &url);
    // Surface an uncaught top-level error into the worker console so it isn't silently lost.
    if let Some(err) = out.error {
        {
            let state = host_state(scope);
            state
                .console
                .borrow_mut()
                .push(format!("⚠ worker script error: {err}"));
        }
    }
}

/// `__workerPostToWorker(id, value)`. Page → worker: enter the worker context and hand it the value
/// (the worker localises it with its own structuredClone). Called in the page context.
fn prim_worker_post_to_worker(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let value = args.get(1);
    // Worker IDs are allocated independently by each owner realm.
    let owner = scope.object_addr(&scope.global_this());
    let ctx_g = with_workers(scope, |r, ctx| {
        r.borrow()
            .realms
            .iter()
            .find(|w| w.id == id && w.alive && ctx.object_addr(&w.parent.global) == owner)
            .map(|w| w.context.clone())
    });
    if let Some(ctx_g) = ctx_g {
        let _ = with_realm(scope, &ctx_g, move |cscope| {
            call_global_fn(cscope, "__workerAccept", &[value]);
        });
    }
}

fn worker_owner(scope: &mut Ctx, id: f64) -> Option<Realm> {
    let sender = scope.object_addr(&scope.global_this());
    with_workers(scope, |r, ctx| {
        r.borrow()
            .realms
            .iter()
            .find(|w| {
                w.alive && f64::from(w.id) == id && ctx.object_addr(&w.context.global) == sender
            })
            .map(|w| w.parent.clone())
    })
}

/// `__workerPostToParent(id, value)`. Worker → page: enter the owner context and deliver. Called in a
/// worker context.
fn prim_worker_post_to_parent(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let id = args.get(0).number_value(scope).unwrap_or(0.0);
    let value = args.get(1);
    let parent = worker_owner(scope, id);
    if let Some(parent) = parent {
        let _ = with_realm(scope, &parent, move |cscope| {
            call_global_fn(cscope, "__workerDeliver", &[Value::Num(id), value]);
        });
    }
}

/// `__workerTerminate(id)`. Mark a worker dead and drop its context.
fn prim_worker_terminate(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let id = args.get(0).number_value(scope).unwrap_or(0.0) as u32;
    let parent_addr = scope.object_addr(&scope.global_this());
    let retired = with_workers(scope, |r, _scope| {
        let mut reg = r.borrow_mut();
        let (retired, live): (Vec<_>, Vec<_>) = std::mem::take(&mut reg.realms)
            .into_iter()
            .partition(|w| w.id == id && _scope.object_addr(&w.parent.global) == parent_addr);
        reg.realms = live;
        retired
    });
    for worker in retired {
        worker.context.retire(scope);
    }
    scope.collect_garbage_for_host();
}

/// The page (top-level) context, if registered. Shared with the iframe realm bridge.
pub(crate) fn page_context(scope: &mut Ctx) -> Option<Realm> {
    with_workers(scope, |r, _scope| r.borrow().page_context.clone())
}

/// Call a global function `name` in the current context with `args`, ignoring the result and any
/// thrown exception (a misbehaving handler must not unwind through the host).
pub(crate) fn call_global_fn(scope: &mut Ctx, name: &str, args: &[Value]) {
    let global = scope.global_this();
    let func = if name.starts_with("__") {
        host_get(scope, name)
    } else {
        scope.member_get(&global, name).unwrap_or(Value::Undefined)
    };
    if func.is_callable() {
        let _ = scope.invoke(func, global, args);
    }
}

/// Advance every live worker's event loop one pass: deliver any completed fetches / WebSocket events,
/// run due timers, and a microtask checkpoint — each in the worker's own context. Returns
/// `(did_work, in_flight)`: `did_work` keeps the page drain looping while a worker still has pending
/// tasks (queued message deliveries, timers, settled fetches), and `in_flight` is the total
/// outstanding async fetches across all workers so the drain keeps waiting (on the longer network
/// budget) until they settle. Called from [`crate::drain_event_loop`].
fn realm_is_active(scope: &mut Ctx, realm: &Realm) -> bool {
    let address = scope.object_addr(&realm.global);
    with_workers(scope, |r, _scope| {
        r.borrow()
            .realms
            .iter()
            .any(|entry| _scope.object_addr(&entry.context.global) == address)
    })
}

pub(crate) fn has_pending_network(scope: &mut Ctx) -> bool {
    with_workers(scope, |registry, ctx| {
        registry.borrow().realms.iter().any(|worker| {
            worker.alive
                && ctx
                    .realm_resource_for_host::<HostState>(&worker.context.global)
                    .is_some_and(|state| state.waiting_on_network())
        })
    })
}

/// Reset interval guards once per outer turn, never on each pump pass.
pub(crate) fn begin_drain(scope: &mut Ctx) {
    with_workers(scope, |r, ctx| {
        for worker in r.borrow().realms.iter().filter(|w| w.alive) {
            crate::timers::begin_turn(ctx, &worker.context.global);
        }
    });
}

/// Workers created during the page's virtual load must advance with the
/// live session. Use each realm's own time origin without holding the registry.
pub(crate) fn enter_realtime(scope: &mut Ctx) {
    let realms: Vec<_> = with_workers(scope, |r, _| {
        r.borrow()
            .realms
            .iter()
            .filter(|w| w.alive)
            .map(|w| w.context.clone())
            .collect()
    });
    for realm in realms {
        if realm_is_active(scope, &realm) {
            let _ = with_realm(scope, &realm, crate::timers::enter_realtime);
        }
    }
}

pub fn pump_workers(scope: &mut Ctx) -> (bool, usize) {
    // Phase 1: collect completed fetches / ws events per realm under a short borrow (try_recv runs
    // no JS). Running worker JS may re-enter WORKER_REG (spawn a sub-worker, terminate), so we must
    // not hold the borrow across the delivery in phase 2.
    let mut ctxs: Vec<Realm> = Vec::new();
    let mut fetches: Vec<(Realm, FetchCompletion)> = Vec::new();
    let mut ws_events: Vec<(Realm, WsEvent)> = Vec::new();
    with_workers(scope, |r, _scope| {
        for w in r.borrow().realms.iter().filter(|w| w.alive) {
            ctxs.push(w.context.clone());
            while let Ok(c) = w.fetch_rx.try_recv() {
                fetches.push((w.context.clone(), c));
            }
            while let Ok(e) = w.ws_evt_rx.try_recv() {
                ws_events.push((w.context.clone(), e));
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

#[cfg(test)]
mod retirement_tests {
    use super::*;
    use crate::*;

    #[test]
    fn retiring_worker_releases_only_its_own_blob_urls() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let page = Realm::current(ctx).unwrap_or_else(|_| panic!("page realm"));
        set_page_context(ctx, page);

        let output = eval_source(
            ctx,
            r#"
            const keep = URL.createObjectURL(new Blob(['parent'],{type:'text/javascript'}));
            hostTestBridge.__workerCreate(1, 'https://example.test/w.js', "URL.createObjectURL(new Blob(['x'.repeat(65536)],{type:'text/javascript'}))")
        "#,
            "create",
        );
        assert_eq!(output.value.as_deref(), Some("true"), "{output:?}");
        // Let a queued worker initialize before inspecting its object URLs.
        let _ = pump_workers(ctx);
        let weak = with_workers(ctx, |r, _| {
            let reg = r.borrow();
            assert_eq!(reg.object_urls.len(), 2);
            let data = reg
                .object_urls
                .values()
                .map(|entry| &entry.data)
                .find(|data| matches!(data.as_ref(), ObjectUrlData::Script { source, .. } if source.len()==65536))
                .unwrap();
            Rc::downgrade(data)
        });
        assert!(
            eval_source(ctx, "hostTestBridge.__workerTerminate(1)", "terminate")
                .error
                .is_none()
        );
        assert!(weak.upgrade().is_none(), "worker Blob bytes still retained");
        with_workers(ctx, |r, _| assert_eq!(r.borrow().object_urls.len(), 1));
        clear_workers(ctx);
        crate::clear_frames(ctx);
    }

    #[test]
    fn terminating_workers_releases_their_host_state() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let page = Realm::current(ctx).unwrap_or_else(|_| panic!("page realm"));
        set_page_context(ctx, page);
        for _ in 0..6 {
            let output = eval_source(ctx, "hostTestBridge.__workerCreate(1, 'https://example.test/worker.js', 'var held = new Array(1000).fill(42);')", "create");
            assert_eq!(output.value.as_deref(), Some("true"), "{output:?}");
            assert!(pump_workers(ctx).0);
            let weak = with_workers(ctx, |r, ctx| {
                let worker = r.borrow().realms.last().unwrap().context.clone();
                let state = ctx
                    .realm_resource_for_host::<HostState>(&worker.global)
                    .unwrap();
                Rc::downgrade(&state)
            });
            assert!(
                eval_source(ctx, "hostTestBridge.__workerTerminate(1)", "terminate")
                    .error
                    .is_none()
            );
            ctx.collect_garbage_for_host();
            assert!(
                weak.upgrade().is_none(),
                "terminated worker must release host data"
            );
        }
        clear_workers(ctx);
        crate::clear_frames(ctx);
    }
    #[test]
    fn worker_timers_follow_live_turns_after_virtual_load() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let page = Realm::current(ctx).unwrap_or_else(|_| panic!("page realm"));
        set_page_context(ctx, page);

        let output = eval_source(
            ctx,
            r#"
        var messages = [];
        const worker = new Worker(URL.createObjectURL(new Blob([`
            const start=Date.now(); let elapsed=0, count=0;
            Date.now=()=>start+elapsed;
            onmessage=e=>elapsed=e.data;
            setInterval(()=>postMessage(++count),100);
            setTimeout(()=>postMessage('marker'),5100);
        `], {type:'text/javascript'})));
        worker.onmessage=e=>messages.push(e.data);
        "#,
            "create",
        );
        assert!(output.error.is_none(), "{output:?}");
        let mut results = [output];
        let _ = drain_runtime(&mut engine, &mut results, None, None);
        let ctx = engine.ctx();
        call_global_fn(ctx, "__enterRealtime", &[]);
        enter_realtime(ctx);
        for elapsed in [0, 100, 200, 4999, 5100, 5300] {
            let ctx = engine.ctx();
            assert!(
                eval_source(ctx, &format!("worker.postMessage({elapsed})"), "advance")
                    .error
                    .is_none()
            );
            for _ in 0..4 {
                drain_runtime(&mut engine, &mut results, None, None);
            }
            let seen = eval_source(engine.ctx(), "messages.join()", "check");
            assert_eq!(
                seen.value.as_ref().unwrap().contains("marker"),
                elapsed >= 5100,
                "{seen:?}"
            );
        }
        let ctx = engine.ctx();
        assert_eq!(
            eval_source(
                ctx,
                "messages.filter(x=>typeof x==='number').length >= 5",
                "count"
            )
            .value
            .as_deref(),
            Some("true")
        );
        clear_workers(ctx);
        crate::clear_frames(ctx);
    }
    #[test]
    fn discarding_frame_retires_workers_and_their_nested_workers() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let page = Realm::current(ctx).unwrap_or_else(|_| panic!("page realm"));
        set_page_context(ctx, page);
        let setup = eval_source(
            ctx,
            r#"
            var f = document.createElement('iframe');
            document.body.appendChild(f);
            hostTestBridge.__iframeLoad(f.__node, 'about:blank', '<body>frame</body>');
            hostTestBridge.__frameGet(f.__node, 'hostTestBridge').__workerCreate(
                1, 'https://example.test/outer.js',
                'hostTestBridge.__workerCreate(1, "https://example.test/inner.js", "var held = new Array(1000).fill(42)")');
        "#,
            "nested workers",
        );
        assert!(setup.error.is_none(), "{setup:?}");
        // Run the outer startup task, then its nested worker.
        assert!(pump_workers(ctx).0);
        assert!(pump_workers(ctx).0);
        let states = with_workers(ctx, |r, ctx| {
            r.borrow()
                .realms
                .iter()
                .map(|worker| {
                    let state = ctx
                        .realm_resource_for_host::<HostState>(&worker.context.global)
                        .unwrap();
                    Rc::downgrade(&state)
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(states.len(), 2);
        assert!(eval_source(
            ctx,
            "hostTestBridge.__frameUnload(f.__node)",
            "discard owner"
        )
        .error
        .is_none());
        ctx.collect_garbage_for_host();
        assert!(with_workers(ctx, |r, _ctx| r.borrow().realms.is_empty()));
        assert!(
            states.iter().all(|state| state.upgrade().is_none()),
            "nested workers release host data with their owner"
        );
        clear_workers(ctx);
        crate::clear_frames(ctx);
    }
}
