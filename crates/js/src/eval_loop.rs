use crate::*;

/// Compile+run a script in the current context, ignoring the result. Used for bootstraps where a
/// failure would be a build-time bug (we surface it via a panic in debug-style assertions).
pub(crate) fn eval_internal(scope: &mut Ctx, source: &str, name: &str) -> bool {
    match eval_value(scope, source) {
        Ok(_) => true,
        Err(error) => {
            let text = error.to_rust_string_lossy(scope);
            host_state(scope)
                .console
                .borrow_mut()
                .push(format!("{name}: {text}"));
            false
        }
    }
}

// Main page sessions own their Engine. Nested realms only have a borrowed
// context and must evaluate in that realm through its private trampoline.
pub(crate) trait BootstrapHost {
    fn context(&mut self) -> &mut Ctx;
    fn run_bundle(
        &mut self,
        source: &str,
        bytes: &'static [u8],
        index: lumen::EmbeddedIndex,
        name: &'static str,
    ) -> Result<(), &'static str>;
}

impl BootstrapHost for Ctx {
    fn context(&mut self) -> &mut Ctx {
        self
    }
    fn run_bundle(
        &mut self,
        source: &str,
        _: &'static [u8],
        _: lumen::EmbeddedIndex,
        name: &'static str,
    ) -> Result<(), &'static str> {
        eval_internal(self, source, name).then_some(()).ok_or(name)
    }
}

impl BootstrapHost for Engine {
    fn context(&mut self) -> &mut Ctx {
        self.ctx()
    }
    fn run_bundle(
        &mut self,
        _: &str,
        bytes: &'static [u8],
        index: lumen::EmbeddedIndex,
        name: &'static str,
    ) -> Result<(), &'static str> {
        match self.eval_embedded_snapshot(bytes, index, false) {
            Ok(lumen::Completion::Value(_)) => Ok(()),
            _ => Err(name),
        }
    }
}

pub(super) fn remove_globals(ctx: &mut Ctx, names: &[&str]) -> Result<(), Value> {
    let g = ctx.global_this();
    let reflect = ctx.member_get(&g, "Reflect")?;
    let delete = ctx.member_get(&reflect, "deleteProperty")?;
    for name in names {
        let removed = ctx.invoke(
            delete.clone(),
            reflect.clone(),
            &[g.clone(), Value::str(*name)],
        )?;
        if !removed.boolean_value(ctx) {
            return Err(ctx.make_error("TypeError", "Cannot remove host binding"));
        }
    }
    Ok(())
}

pub(crate) fn prepare_environment(
    host: &mut impl BootstrapHost,
    url: &str,
) -> Result<(), &'static str> {
    macro_rules! bundle {
        ($file:literal, $source:expr, $name:literal) => {
            host.run_bundle(
                $source,
                include_bytes!(concat!(env!("OUT_DIR"), "/", $file, ".snap")),
                include!(concat!(env!("OUT_DIR"), "/", $file, ".rs")),
                $name,
            )?
        };
    }
    let scope = host.context();
    // Lumen can interrupt any of these operations, including from a native
    // callback creating a child realm. Never unwind through that boundary.
    let global = scope.global_this();
    install_console_sink(scope, &global).map_err(|_| "console installation")?;
    install_dom_primitives(scope, &global);
    wrappers::install(scope, &global).map_err(|_| "DOM wrappers")?;
    collections::install(scope).map_err(|_| "DOM collections")?;
    tree::install(scope, &global).map_err(|_| "DOM tree operations")?;
    // Test harness host operations are retained privately, never exposed to page scripts.
    remove_globals(scope, &["$262"]).map_err(|_| "hide host")?;
    primitives::install_base64(scope).map_err(|_| "base64")?;
    // Timers / event loop.
    timers::install(host.context()).map_err(|_| "timers")?;
    let scope = host.context();
    configure_page(scope, url)?;
    encoding::install(scope).map_err(|_| "Encoding")?;
    computed::install(scope).map_err(|_| "computed style")?;
    url::install(scope).map_err(|_| "URL")?;
    reflection::install(scope, &global).map_err(|_| "HTML reflection")?;
    events::install(scope, &global).map_err(|_| "DOM events")?;
    environment::navigator::install(scope, &global)
        .map_err(|_| "browser bootstrap: set browser identity")?;
    environment::install(scope).map_err(|_| "window")?;
    environment::nodes::install(scope).map_err(|_| "Node interfaces")?;
    environment::documents::install(scope).map_err(|_| "DOMImplementation")?;
    environment::xml::install(scope).map_err(|_| "DOMParser")?;
    environment::custom::constructor(scope).map_err(|_| "HTMLElement")?;
    interfaces::install(scope, &global).map_err(|_| "browser interfaces")?;
    environment::cssom::install(scope).map_err(|_| "CSSOM")?;
    bundle!("browser_env", BROWSER_ENV_BOOTSTRAP, "<browser-env>");

    environment::shadow::install(host.context()).map_err(|_| "shadow DOM")?;
    environment::frames::install(host.context()).map_err(|_| "frames")?;
    environment::template::install(host.context()).map_err(|_| "template content")?;
    environment::custom::install(host.context()).map_err(|_| "custom elements")?;
    environment::streams::install(host.context()).map_err(|_| "streams")?;
    environment::blob::install(host.context()).map_err(|_| "Blob")?;
    environment::clone::install(host.context()).map_err(|_| "structured clone")?;
    environment::socket::install(host.context()).map_err(|_| "websocket")?;
    environment::headers::install(host.context()).map_err(|_| "headers")?;
    environment::form::install(host.context()).map_err(|_| "FormData")?;
    environment::body::install(host.context()).map_err(|_| "fetch bodies")?;
    environment::cache::install(host.context()).map_err(|_| "CacheStorage")?;
    environment::media::install(host.context()).map_err(|_| "media")?;
    environment::network::install(host.context()).map_err(|_| "network")?;
    environment::service::install(host.context()).map_err(|_| "service workers")?;
    environment::cookies::install(host.context()).map_err(|_| "cookie store")?;
    environment::channel::install(host.context()).map_err(|_| "worker channels")?;
    environment::animation::install(host.context()).map_err(|_| "animation")?;
    environment::ranges::install(host.context()).map_err(|_| "ranges")?;
    environment::points::install(host.context()).map_err(|_| "viewport hit testing")?;
    environment::observers::install(host.context()).map_err(|_| "observers")?;
    environment::performance::install(host.context()).map_err(|_| "performance")?;
    // IndexedDB (in-memory) — depends on structuredClone + queueMicrotask from the prior bootstraps.
    indexeddb::install(host.context()).map_err(|_| "IndexedDB")?;
    webcrypto::install(host.context()).map_err(|_| "Web Crypto")?;
    svg_interfaces::members::install(host.context()).map_err(|_| "SVG members")?;
    Ok(())
}

fn configure_page(scope: &mut Ctx, url: &str) -> Result<(), &'static str> {
    let global = scope.global_this();
    let page_url = js_str(scope, url);
    scope
        .member_set(&global, "__pageURL", page_url)
        .map_err(|_| "browser bootstrap: set URL")?;
    *host_state(scope).page_url.borrow_mut() = url.to_string();
    let (vw, vh, dpr) = device_metrics();
    for (name, num) in [
        ("innerWidth", vw),
        ("outerWidth", vw),
        ("innerHeight", vh),
        ("outerHeight", vh),
        ("devicePixelRatio", dpr),
        ("__responseBodySize", response_body_size() as f64),
    ] {
        scope
            .member_set(&global, name, Value::Num(num))
            .map_err(|_| "browser bootstrap: set metrics")?;
    }
    Ok(())
}

pub(crate) fn bind_page(host: &mut impl BootstrapHost, url: &str) -> Result<(), &'static str> {
    let scope = host.context();
    configure_page(scope, url)?;
    environment::location::bind_page(scope).map_err(|_| "location binding")?;
    environment::performance::bind_page(scope).map_err(|_| "page binding")?;
    // A prewarmed realm starts at about:blank. Open the origin bucket only
    // after the browser has synchronized location with the navigation.
    storage::install(scope).map_err(|_| "Web Storage")?;
    scripts::install(scope).map_err(|_| "script state")?;
    let scope = host.context();
    collections::queries::window_names(scope).map_err(|_| "named globals")?;
    Ok(())
}

pub(crate) fn install_browser_environment(
    host: &mut impl BootstrapHost,
    url: &str,
) -> Result<(), &'static str> {
    prepare_environment(host, url)?;
    bind_page(host, url)
}

/// Remaining browser environment bindings layered on the native DOM.
pub(crate) const BROWSER_ENV_BOOTSTRAP: &str = include_str!("bootstrap/browser_env.js");

// ---------------------------------------------------------------------------------------------
// Event loop drain + script evaluation against a Lumen realm.
// ---------------------------------------------------------------------------------------------

/// Maximum number of `__runDueTimers()` iterations when draining the event loop.
pub(crate) const EVENT_LOOP_CAP: usize = 10_000;

/// Live browser sessions yield between tasks so the host can render before the next frame.
/// Batch evaluators keep their existing run-to-idle behavior.
pub(crate) struct RenderTurns;

/// Evaluate in the persistent realm, capturing thrown values and console output.
pub(crate) fn eval_source(scope: &mut Ctx, source: &str, name: &str) -> EvalOutput {
    run_operation(scope, |ctx| {
        let result = eval_value(ctx, source);
        if name == "<script>" {
            scripts::clear(ctx);
        }
        result
    })
}

/// Every host operation receives the same microtask checkpoint and console
/// capture as a script evaluated in the persistent realm.
pub(crate) fn run_operation(
    scope: &mut Ctx,
    run: impl FnOnce(&mut Ctx) -> Result<Value, Value>,
) -> EvalOutput {
    host_state(scope).console.borrow_mut().clear();
    let result = run(scope);
    scope.drain_microtasks_for_host();
    let (value, error) = if scope.execution_cancelled() {
        (None, Some(EXECUTION_STOPPED.to_string()))
    } else {
        match result {
            Ok(v) => (
                if v.is_undefined() {
                    None
                } else {
                    Some(v.to_rust_string_lossy(scope))
                },
                None,
            ),
            Err(e) => (None, Some(e.to_rust_string_lossy(scope))),
        }
    };
    let console = std::mem::take(&mut *host_state(scope).console.borrow_mut());
    EvalOutput {
        value,
        error,
        console,
    }
}

/// Pump every dedicated-worker AND iframe realm one pass, returning `(did_work, total_in_flight)`.
/// Each realm advances its own timers / fetch completions / message deliveries in its own context.
pub(crate) fn pump_realms(scope: &mut Ctx) -> (bool, usize) {
    let (w_did, w_if) = crate::pump_workers(scope);
    let (f_did, f_if) = crate::pump_frames(scope);
    (w_did || f_did, w_if + f_if)
}

/// Drive the event loop to completion (or the time/iteration cap) after page sources have run.
/// Fires the DOM lifecycle events, then alternates Lumen microtask checkpoints with the native
/// timer driver. Folds any console output + `__timerErrors` produced during the
/// drain into the last result (matching the prior behavior).
/// Returns whether any timer/microtask actually fired (so `tick` can skip a DOM snapshot when
/// nothing happened).
pub(crate) fn drain_event_loop(
    scope: &mut Ctx,
    results: &mut [EvalOutput],
    fetch_rx: Option<&Receiver<FetchCompletion>>,
    ws_evt_rx: Option<&Receiver<WsEvent>>,
) -> bool {
    if let Some(state) = host_state_opt(scope) {
        state.console.borrow_mut().clear();
    }

    crate::iframe::begin_frame_drain(scope);
    // Reset the per-drain interval-fired set, then fire lifecycle events
    // (readystatechange/DOMContentLoaded/load) — idempotent, so re-running on a tick costs nothing.
    call_global_fn(scope, "__beginDrain", &[]);
    call_global_fn(scope, "__fireLifecycleEvents", &[]);

    // Interpreter safe points enforce the host deadline even inside a single callback.
    // These shorter budgets additionally bound cooperative event-loop work.
    let render_turn = scope.op_state().has::<RenderTurns>();
    let start = std::time::Instant::now();
    // Idle budget keeps ticks snappy; the network budget is raised because a page legitimately
    // waiting on a slow request (the slowest imlunahey _serverFn is ~6.8s) needs longer than 3s.
    let idle_budget = std::time::Duration::from_millis(3000);
    let network_budget = std::time::Duration::from_millis(15000);
    let mut iterations = 0usize;
    let mut did_work = false;
    // Outstanding async fetches across all dedicated workers (updated each pass by pump_workers); the
    // loop stays alive on the network budget while either the page or a worker has requests pending.
    let mut worker_in_flight = 0usize;
    loop {
        if scope.execution_cancelled() {
            if let Some(last) = results.last_mut() {
                last.error = Some(EXECUTION_STOPPED.to_string());
            }
            break;
        }
        // Pull any completed background fetches and settle their JS promises, then run a microtask
        // checkpoint so the `.then` chains progress within this same drain.
        if resolve_completed_fetches(scope, fetch_rx) {
            did_work = true;
            scope.drain_microtasks_for_host();
        }

        // Opportunistically deliver any pending WebSocket events (non-blocking). A socket is
        // long-lived, so this never gates the loop (no `in_flight`); events simply arrive within
        // ~one drain pass. A delivered handler may queue microtasks, so checkpoint after.
        if deliver_ws_events(scope, ws_evt_rx) {
            did_work = true;
            scope.drain_microtasks_for_host();
        }

        let page_in_flight = host_state_opt(scope)
            .map(|s| s.in_flight.get())
            .unwrap_or(0);
        // While requests are outstanding (on the page OR in any worker) we use the longer budget (so
        // a network-bound page/worker isn't cut off); otherwise the short idle budget keeps idle
        // ticks cheap. Worker fetches resolve inside pump_workers below, which also reports the live
        // worker in-flight count.
        let in_flight = page_in_flight + worker_in_flight;
        let budget = if in_flight > 0 {
            network_budget
        } else {
            idle_budget
        };
        if iterations >= EVENT_LOOP_CAP || start.elapsed() >= budget {
            break;
        }
        // Run any pending Lumen microtasks/promise jobs first.
        scope.drain_microtasks_for_host();

        // Then run one due timer/microtask from the JS event loop, and advance any dedicated
        // workers' loops (their queued message deliveries / fetches / timers run in their own
        // contexts). pump_workers reports whether it did work and the worker in-flight tally.
        let ran = if render_turn {
            timers::run_phase(scope, "task")
        } else {
            run_due_timers(scope)
        };
        let (wran, wif) = pump_realms(scope);
        worker_in_flight = wif;
        iterations += 1;
        if render_turn {
            did_work |= ran || wran;
            scope.drain_microtasks_for_host();
            // A backlog of timeouts must not postpone rendering callbacks.
            // Checkpoint between callbacks so cancellation remains observable.
            while iterations < EVENT_LOOP_CAP
                && start.elapsed() < budget
                && timers::run_phase(scope, "frame")
            {
                iterations += 1;
                did_work = true;
                scope.drain_microtasks_for_host();
            }
            break;
        }
        if ran || wran {
            did_work = true;
        } else {
            // Nothing left in the page loop; one more microtask checkpoint in case the last timer
            // queued a job, and one more worker pump in case a microtask queued worker work.
            scope.drain_microtasks_for_host();
            let (wran2, wif2) = pump_realms(scope);
            worker_in_flight = wif2;
            if run_due_timers(scope) || wran2 {
                did_work = true;
            } else if page_in_flight > 0 {
                // No JS work is due but a request is still in flight: block briefly on the channel
                // (instead of busy-spinning) for the next completion, then loop to resolve it.
                if let Some(rx) = fetch_rx {
                    match rx.recv_timeout(std::time::Duration::from_millis(20)) {
                        Ok(completion) => {
                            deliver_fetch_completion(scope, completion);
                            did_work = true;
                            scope.drain_microtasks_for_host();
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        // All senders gone (shouldn't happen mid-flight): stop waiting.
                        Err(_) => break,
                    }
                }
            } else if wif2 > 0 {
                // No page work, but a worker has a request in flight (its completion arrives on the
                // worker's own channel, drained by pump_workers). Sleep briefly to avoid busy-spin,
                // then loop so the next pump picks it up.
                std::thread::sleep(std::time::Duration::from_millis(5));
            } else {
                break;
            }
        }
    }

    // One final sweep: settle any completions that landed after the loop's last check, then run a
    // microtask checkpoint so their `.then` chains progress before we snapshot.
    if resolve_completed_fetches(scope, fetch_rx) {
        did_work = true;
        scope.drain_microtasks_for_host();
    }
    // Same final sweep for WebSocket events that arrived after the loop's last pass.
    if deliver_ws_events(scope, ws_evt_rx) {
        did_work = true;
        scope.drain_microtasks_for_host();
    }

    // MutationObserver delivery: callbacks fire as a microtask after the task. If the task queued
    // any DOM mutations, deliver them; a delivered callback may itself mutate the DOM, so loop
    // (bounded) until the queue drains or we hit the cap (guards against infinite mutation loops).
    {
        let has_mutations = |scope: &mut Ctx| {
            host_state_opt(scope)
                .map(|s| !s.mutations.borrow().is_empty())
                .unwrap_or(false)
        };
        let mut rounds = 0usize;
        while rounds < 64 && has_mutations(scope) {
            call_global_fn(scope, "__deliverMutations", &[]);
            scope.drain_microtasks_for_host();
            // A callback may have scheduled timers; let one round of due work run so e.g. a
            // setTimeout(0) inside an observer still progresses within this drain.
            if !render_turn {
                run_due_timers(scope);
            }
            scope.drain_microtasks_for_host();
            did_work = true;
            rounds += 1;
        }
    }

    // Final worker drain: a last few passes so any worker task queued right at the end (e.g. a
    // testharness completion message posted to the page) is delivered, ping-ponging with the page
    // loop until both go quiet (bounded).
    if !render_turn {
        let mut rounds = 0usize;
        loop {
            let (w, wif) = pump_realms(scope);
            scope.drain_microtasks_for_host();
            let p = run_due_timers(scope);
            scope.drain_microtasks_for_host();
            if w || p {
                did_work = true;
            }
            rounds += 1;
            // Keep ping-ponging while there is work; if only worker fetches remain in flight, sleep
            // briefly so their completions can arrive before the next pass. Bounded by `rounds`.
            if !w && !p {
                if wif > 0 && rounds < 256 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                } else {
                    break;
                }
            }
            if rounds >= 256 {
                break;
            }
        }
    }

    if scope.execution_cancelled() {
        if let Some(last) = results.last_mut() {
            last.error = Some(EXECUTION_STOPPED.to_string());
            last.console.push(EXECUTION_STOPPED.to_string());
        }
        return true;
    }
    // Collect timer/microtask errors recorded JS-side.
    let mut extra: Vec<String> = Vec::new();
    let global = scope.global_this();
    if let Ok(errors) = scope.member_get(&global, "__timerErrors") {
        let len = scope
            .member_get(&errors, "length")
            .ok()
            .and_then(|v| v.as_num_opt())
            .unwrap_or_default() as usize;
        for i in 0..len.min(1024) {
            if let Ok(Value::Str(message)) = scope.member_get(&errors, &i.to_string()) {
                if !message.is_empty() {
                    extra.push(format!("⚠ {message}"));
                }
            }
        }
    }

    let drained = host_state_opt(scope)
        .map(|s| std::mem::take(&mut *s.console.borrow_mut()))
        .unwrap_or_default();

    if drained.is_empty() && extra.is_empty() {
        return did_work;
    }
    if let Some(last) = results.last_mut() {
        last.console.extend(drained);
        last.console.extend(extra);
    }
    did_work
}

/// Run the next eligible timer and report whether it fired.
pub(crate) fn run_due_timers(scope: &mut Ctx) -> bool {
    timers::run_phase(scope, "")
}

/// Drain all currently-available background fetch completions (non-blocking `try_recv`) and settle
/// each one's JS promise. Returns whether any completion was delivered. No-op when `fetch_rx` is
/// `None` (the no-DOM / eval paths that never start async fetches).
pub(crate) fn resolve_completed_fetches(
    scope: &mut Ctx,
    fetch_rx: Option<&Receiver<FetchCompletion>>,
) -> bool {
    let rx = match fetch_rx {
        Some(rx) => rx,
        None => return false,
    };
    let mut any = false;
    while let Ok(completion) = rx.try_recv() {
        deliver_fetch_completion(scope, completion);
        any = true;
    }
    any
}

/// Settle a single fetch completion on the worker thread: decrement the in-flight count, then call
/// `__resolveFetch(id, envelope)` (success) or `__rejectFetch(id)` (transport error → `None`).
pub(crate) fn deliver_fetch_completion(scope: &mut Ctx, completion: FetchCompletion) {
    let (id, env) = completion;
    if let Some(state) = host_state_opt(scope) {
        state.in_flight.set(state.in_flight.get().saturating_sub(1));
    }
    match env {
        Some(envelope) => {
            let envelope = js_str(scope, &envelope);
            call_global_fn(scope, "__resolveFetch", &[Value::Num(id as f64), envelope]);
        }
        None => {
            call_global_fn(scope, "__rejectFetch", &[Value::Num(id as f64)]);
        }
    }
}

/// Drain all currently-available WebSocket events (non-blocking `try_recv`) and dispatch each to JS
/// via `__wsDeliver(id, kind, payload)`. Returns whether any event was delivered. No-op when
/// `ws_evt_rx` is `None` (the no-DOM / run-once paths that never open a socket). A `close` event
/// (kind 3) also drops the socket's outgoing sender so its thread can exit.
pub(crate) fn deliver_ws_events(scope: &mut Ctx, ws_evt_rx: Option<&Receiver<WsEvent>>) -> bool {
    let rx = match ws_evt_rx {
        Some(rx) => rx,
        None => return false,
    };
    let mut any = false;
    while let Ok((id, kind, payload)) = rx.try_recv() {
        // On close, drop the outgoing sender for this id (the socket thread is finishing).
        if kind == 3 {
            if let Some(state) = host_state_opt(scope) {
                state.ws_senders.borrow_mut().remove(&id);
            }
        }
        deliver_ws_event(scope, id, kind, &payload);
        any = true;
    }
    any
}

/// Dispatch one WebSocket event to JS by calling `__wsDeliver(id, kind, payload)` with the payload
/// as a string argument (so user-controlled message data can't break out of a source literal).
pub(crate) fn deliver_ws_event(scope: &mut Ctx, id: u64, kind: u8, payload: &str) {
    let payload = js_str(scope, payload);
    call_global_fn(
        scope,
        "__wsDeliver",
        &[Value::Num(id as f64), Value::Num(kind as f64), payload],
    );
}
