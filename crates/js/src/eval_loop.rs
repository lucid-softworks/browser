use crate::*;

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

pub(crate) fn prepare_environment(scope: &mut Ctx, url: &str) -> Result<(), &'static str> {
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
    timers::install(scope).map_err(|_| "timers")?;
    configure_page(scope, url)?;
    encoding::install(scope).map_err(|_| "Encoding")?;
    computed::install(scope).map_err(|_| "computed style")?;
    url::install(scope).map_err(|_| "URL")?;
    scope.set_import_meta_resolver_for_host(modules::resolve_meta);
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

    environment::shadow::install(scope).map_err(|_| "shadow DOM")?;
    environment::frames::install(scope).map_err(|_| "frames")?;
    environment::template::install(scope).map_err(|_| "template content")?;
    environment::custom::install(scope).map_err(|_| "custom elements")?;
    environment::streams::install(scope).map_err(|_| "streams")?;
    environment::blob::install(scope).map_err(|_| "Blob")?;
    environment::clone::install(scope).map_err(|_| "structured clone")?;
    environment::socket::install(scope).map_err(|_| "websocket")?;
    environment::headers::install(scope).map_err(|_| "headers")?;
    environment::form::install(scope).map_err(|_| "FormData")?;
    environment::body::install(scope).map_err(|_| "fetch bodies")?;
    environment::cache::install(scope).map_err(|_| "CacheStorage")?;
    environment::media::install(scope).map_err(|_| "media")?;
    environment::mse::install(scope).map_err(|_| "MediaSource")?;
    environment::network::install(scope).map_err(|_| "network")?;
    environment::service::install(scope).map_err(|_| "service workers")?;
    environment::cookies::install(scope).map_err(|_| "cookie store")?;
    environment::channel::install(scope).map_err(|_| "worker channels")?;
    environment::animation::install(scope).map_err(|_| "animation")?;
    environment::ranges::install(scope).map_err(|_| "ranges")?;
    environment::points::install(scope).map_err(|_| "viewport hit testing")?;
    environment::observers::install(scope).map_err(|_| "observers")?;
    environment::performance::install(scope).map_err(|_| "performance")?;
    // IndexedDB (in-memory) — depends on structuredClone + queueMicrotask from the native window bindings.
    indexeddb::install(scope).map_err(|_| "IndexedDB")?;
    webcrypto::install(scope).map_err(|_| "Web Crypto")?;
    svg_interfaces::members::install(scope).map_err(|_| "SVG members")?;
    Ok(())
}

fn configure_page(scope: &mut Ctx, url: &str) -> Result<(), &'static str> {
    let global = scope.global_this();
    let page_url = js_str(scope, url);
    set_host_value(scope, "__pageURL", page_url).map_err(|_| "browser bootstrap: set URL")?;
    *host_state(scope).page_url.borrow_mut() = url.to_string();
    if url.contains('#') {
        environment::location::update_target(scope, url);
    }
    let (vw, vh, dpr) = device_metrics();
    for (name, num) in [
        ("innerWidth", vw),
        ("outerWidth", vw),
        ("innerHeight", vh),
        ("outerHeight", vh),
        ("devicePixelRatio", dpr),
    ] {
        scope
            .member_set(&global, name, Value::Num(num))
            .map_err(|_| "browser bootstrap: set metrics")?;
    }
    set_host_value(
        scope,
        "__responseBodySize",
        Value::Num(response_body_size() as f64),
    )
    .map_err(|_| "browser bootstrap: set metrics")?;
    #[cfg(test)]
    crate::expose_host_table_for_tests(scope);
    Ok(())
}

pub(crate) fn bind_page(scope: &mut Ctx, url: &str) -> Result<(), &'static str> {
    configure_page(scope, url)?;
    environment::location::bind_page(scope).map_err(|_| "location binding")?;
    environment::performance::bind_page(scope).map_err(|_| "page binding")?;
    environment::pip::install(scope).map_err(|_| "Picture-in-Picture")?;
    environment::webauthn::install(scope, url).map_err(|_| "WebAuthn")?;
    environment::remote::install(scope, url).map_err(|_| "embedder APIs")?;
    environment::locks::install(scope).map_err(|_| "Web Locks")?;
    environment::clipboard::install(scope).map_err(|_| "ClipboardItem")?;
    // A prewarmed realm starts at about:blank. Open the origin bucket only
    // after the browser has synchronized location with the navigation.
    storage::install(scope).map_err(|_| "Web Storage")?;
    scripts::install(scope).map_err(|_| "script state")?;
    let root = host_state(scope).doc.borrow().root();
    environment::shadow::declarations(scope, root).map_err(|_| "declarative shadow DOM")?;
    collections::queries::window_names(scope).map_err(|_| "named globals")?;
    Ok(())
}

pub(crate) fn install_browser_environment(scope: &mut Ctx, url: &str) -> Result<(), &'static str> {
    prepare_environment(scope, url)?;
    bind_page(scope, url)
}

// ---------------------------------------------------------------------------------------------
// Event loop drain + script evaluation against a Lumen realm.
// ---------------------------------------------------------------------------------------------

/// Maximum number of `__runDueTimers()` iterations when draining the event loop.
pub(crate) const EVENT_LOOP_CAP: usize = 10_000;

/// Live browser sessions yield between tasks so the host can render before the next frame.
/// Batch evaluators keep their existing run-to-idle behavior.
pub(crate) struct RenderTurns;

/// Only an explicit host tick has spare time for more than one task.
/// Script evaluation and input commands retain a single task boundary.
pub(crate) struct HostTick;

/// Startup can include several host callbacks before the first live turn.
struct AwaitingFirstTick;

/// The first live drain shares its operation deadline with all page scripts.
pub(crate) struct LoadStart(pub(crate) std::time::Instant);

/// Evaluate in the persistent realm, capturing thrown values and console output.
pub(crate) fn eval_source(scope: &mut Ctx, source: &str, name: &str) -> EvalOutput {
    if name == "<script>" {
        return eval_classic(scope, source, false);
    }
    run_operation(scope, |ctx| eval_value(ctx, source))
}

pub(crate) fn eval_classic(scope: &mut Ctx, source: &str, external: bool) -> EvalOutput {
    run_operation(scope, |ctx| {
        // A decode failure occurs before execution. An inner error is an
        // author exception and must never cause a second execution.
        let result = if external {
            host_context::prepared_classic(source).and_then(|script| script.run(ctx).ok())
        } else {
            None
        }
        .unwrap_or_else(|| eval_value(ctx, source));
        scripts::clear(ctx);
        result
    })
}

/// All realms share Lumen's job queue. End transaction creation scopes
/// only once the entire queue (including nested promise jobs) has drained.
pub(crate) fn microtask_checkpoint(ctx: &mut Ctx) {
    ctx.drain_microtasks_for_host();
    crate::environment::lifecycle::end_checkpoint(ctx);
    indexeddb::end_checkpoint(ctx);
}

/// Every host operation receives the same microtask checkpoint and console
/// capture as a script evaluated in the persistent realm.
pub(crate) fn run_operation(
    scope: &mut Ctx,
    run: impl FnOnce(&mut Ctx) -> Result<Value, Value>,
) -> EvalOutput {
    host_state(scope).console.borrow_mut().clear();
    let result = run(scope);
    microtask_checkpoint(scope);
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
    crate::worker::begin_drain(scope);
    // Reset the per-drain interval-fired set, then fire lifecycle events
    // (readystatechange/DOMContentLoaded/load) — idempotent, so re-running on a tick costs nothing.
    call_global_fn(scope, "__beginDrain", &[]);
    call_global_fn(scope, "__fireLifecycleEvents", &[]);

    // Interpreter safe points enforce the host deadline even inside a single callback.
    // These shorter budgets additionally bound cooperative event-loop work.
    let render_turn = scope.op_state().has::<RenderTurns>();
    let tick = scope.op_state().take::<HostTick>().is_some();
    let initial_version = tick.then(|| host_state(scope).dom_version.get());
    let load = scope.op_state().take::<LoadStart>();
    // Interactive hosts have their own frame clock. Leave all queued tasks
    // and network completions pending until the first live rendering turn.
    // Stylesheet and observer delivery can re-enter the drain after the load
    // snapshot. They still belong to startup, even though LoadStart was taken.
    if tick {
        scope.op_state().take::<AwaitingFirstTick>();
    } else if load.is_some() && crate::HostContext::current().startup_tasks_deferred() {
        scope.op_state().put(AwaitingFirstTick);
    }
    let defer_tasks = scope.op_state().has::<AwaitingFirstTick>();
    let start = load
        .as_ref()
        .map_or_else(std::time::Instant::now, |load| load.0);
    // Idle budget keeps ticks snappy; the network budget is raised because a page legitimately
    // waiting on a slow request (the slowest imlunahey _serverFn is ~6.8s) needs longer than 3s.
    let idle_budget = std::time::Duration::from_millis(3000);
    let network_budget = std::time::Duration::from_millis(15000);
    let mut budget = idle_budget;
    let mut iterations = 0usize;
    let mut did_work = false;
    // One socket budget per interactive turn, including the final sweep.
    // A timer that schedules another timer may otherwise consume a new
    // batch on every pass through this loop before the host can paint.
    let mut ws_evt_rx = ws_evt_rx;
    // Outstanding async fetches across all dedicated workers (updated each pass by pump_workers); the
    // loop stays alive on the network budget while either the page or a worker has requests pending.
    let mut worker_in_flight = 0usize;
    loop {
        if defer_tasks {
            break;
        }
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
            microtask_checkpoint(scope);
        }

        // Opportunistically deliver any pending WebSocket events (non-blocking). A socket is
        // long-lived, so this never gates the loop (no `in_flight`); events simply arrive within
        // ~one drain pass. A delivered handler may queue microtasks, so checkpoint after.
        if deliver_ws_events(scope, ws_evt_rx) {
            if render_turn {
                ws_evt_rx = None;
            }
            did_work = true;
            microtask_checkpoint(scope);
        }

        let page_in_flight = host_state_opt(scope)
            .map(|s| s.in_flight.get())
            .unwrap_or(0);
        // While requests are outstanding (on the page OR in any worker) we use the longer budget (so
        // a network-bound page/worker isn't cut off); otherwise the short idle budget keeps idle
        // ticks cheap. Worker fetches resolve inside pump_workers below, which also reports the live
        // worker in-flight count.
        let in_flight = page_in_flight + worker_in_flight;
        // Sequential dynamic imports can yield through timers between fetches.
        // Keep the network budget during startup while imports make progress.
        budget = if in_flight > 0
            || (load.is_some() && crate::modules::loading_modules(scope, idle_budget))
        {
            network_budget
        } else {
            idle_budget
        };
        if iterations >= EVENT_LOOP_CAP || start.elapsed() >= budget {
            break;
        }
        // Run any pending Lumen microtasks/promise jobs first.
        microtask_checkpoint(scope);

        // Then run one due timer/microtask from the JS event loop, and advance any dedicated
        // workers' loops (their queued message deliveries / fetches / timers run in their own
        // contexts). pump_workers reports whether it did work and the worker in-flight tally.
        let ran = if render_turn {
            timers::run_phase(scope, "task")
        } else {
            run_due_timers(scope)
        };
        // The microtask queue is shared by all realms. Finish the page task
        // before a child frame or worker can drain it against its own globals.
        if ran {
            microtask_checkpoint(scope);
        }
        let (wran, wif) = pump_realms(scope);
        worker_in_flight = wif;
        iterations += 1;
        if render_turn {
            did_work |= ran || wran;
            microtask_checkpoint(scope);
            // Let cooperative schedulers resume work within this frame.
            // Yield at a DOM change or a due animation frame, and keep
            // the microtask checkpoint above between individual tasks.
            if tick
                && ran
                && !wran
                && iterations < EVENT_LOOP_CAP
                && start.elapsed() < std::time::Duration::from_millis(12)
                && initial_version == Some(host_state(scope).dom_version.get())
                && !timers::frame_due(scope)
            {
                continue;
            }
            // A backlog of timeouts must not postpone rendering callbacks.
            // Checkpoint between callbacks so cancellation remains observable.
            while iterations < EVENT_LOOP_CAP
                && start.elapsed() < budget
                && timers::run_phase(scope, "frame")
            {
                iterations += 1;
                did_work = true;
                microtask_checkpoint(scope);
            }
            break;
        }
        if ran || wran {
            did_work = true;
        } else {
            // Nothing left in the page loop; one more microtask checkpoint in case the last timer
            // queued a job, and one more worker pump in case a microtask queued worker work.
            microtask_checkpoint(scope);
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
                            microtask_checkpoint(scope);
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

    // Even when a live load yields before its first timer, finish promise
    // jobs queued by lifecycle listeners or the last task.
    if load.is_some() || defer_tasks {
        microtask_checkpoint(scope);
    }

    // One final sweep: settle any completions that landed after the loop's last check, then run a
    // microtask checkpoint so their `.then` chains progress before we snapshot.
    if !defer_tasks && resolve_completed_fetches(scope, fetch_rx) {
        did_work = true;
        microtask_checkpoint(scope);
    }
    // Same final sweep for WebSocket events that arrived after the loop's last pass.
    if !defer_tasks && deliver_ws_events(scope, ws_evt_rx) {
        did_work = true;
        microtask_checkpoint(scope);
    }

    // The final sweeps must not restart a backlog after a live load yielded.
    // Pending callbacks remain in the same realm for subsequent render turns.
    let can_run_task = || {
        !defer_tasks
            && !render_turn
            && (load.is_none() || (iterations < EVENT_LOOP_CAP && start.elapsed() < budget))
    };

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
            microtask_checkpoint(scope);
            // A callback may have scheduled timers; let one round of due work run so e.g. a
            // setTimeout(0) inside an observer still progresses within this drain.
            if can_run_task() {
                run_due_timers(scope);
            }
            microtask_checkpoint(scope);
            did_work = true;
            rounds += 1;
        }
    }

    // Final worker drain: a last few passes so any worker task queued right at the end (e.g. a
    // testharness completion message posted to the page) is delivered, ping-ponging with the page
    // loop until both go quiet (bounded).
    if !render_turn {
        let mut rounds = 0usize;
        while can_run_task() {
            let (w, wif) = pump_realms(scope);
            microtask_checkpoint(scope);
            let p = can_run_task() && run_due_timers(scope);
            microtask_checkpoint(scope);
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
    let errors = host_get(scope, "__timerErrors");
    {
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

/// Drain available background fetch completions (non-blocking `try_recv`) and settle
/// each one's JS promise. Returns whether any completion was delivered. No-op when `fetch_rx` is
/// `None` (the no-DOM / eval paths that never start async fetches).
pub(crate) fn resolve_completed_fetches(
    scope: &mut Ctx,
    fetch_rx: Option<&Receiver<FetchCompletion>>,
) -> bool {
    // Reserve half the 12 ms task window for non-network work on live tabs.
    let budget = scope
        .op_state()
        .has::<RenderTurns>()
        .then_some(std::time::Duration::from_millis(6));
    drain_fetches(scope, fetch_rx, budget)
}

fn drain_fetches(
    scope: &mut Ctx,
    fetch_rx: Option<&Receiver<FetchCompletion>>,
    budget: Option<std::time::Duration>,
) -> bool {
    let rx = match fetch_rx {
        Some(rx) => rx,
        None => return false,
    };
    // Building a Response decodes its body. A service worker precaching a
    // large application can keep this queue full for seconds. Leave time
    // for the promise checkpoint and rendering, then resume in FIFO order.
    let start = std::time::Instant::now();
    let mut any = false;
    while let Ok(completion) = rx.try_recv() {
        deliver_fetch_completion(scope, completion);
        any = true;
        if budget.is_some_and(|limit| start.elapsed() >= limit) {
            break;
        }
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
        Some(response @ crate::FetchResponse::Http { .. }) => {
            let state = host_state(scope);
            let key = id.to_string();
            state
                .fetch_responses
                .borrow_mut()
                .insert(key.clone(), response);
            let _ = crate::environment::network::deliver_native(scope, &key);
            state.fetch_responses.borrow_mut().remove(&key);
        }
        Some(crate::FetchResponse::Json(envelope)) => {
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
    // An active socket can refill the queue faster than handlers drain it.
    // Let live tabs paint between bursts, leaving remaining events in order.
    let interactive = scope.op_state().has::<RenderTurns>();
    let start = std::time::Instant::now();
    let mut delivered = 0;
    while let Ok((id, kind, payload)) = rx.try_recv() {
        // On close, drop the outgoing sender for this id (the socket thread is finishing).
        if kind == 3 {
            if let Some(state) = host_state_opt(scope) {
                state.ws_senders.borrow_mut().remove(&id);
            }
        }
        deliver_ws_event(scope, id, kind, &payload);
        microtask_checkpoint(scope);
        delivered += 1;
        if interactive
            && (delivered >= 64 || start.elapsed() >= std::time::Duration::from_millis(4))
        {
            break;
        }
    }
    delivered > 0
}

/// Dispatch one WebSocket event to JS by calling `__wsDeliver(id, kind, payload)` with the payload
/// as a string argument (so user-controlled message data can't break out of a source literal).
pub(crate) fn deliver_ws_event(scope: &mut Ctx, id: u64, kind: u8, payload: &str) {
    if matches!(kind, 0 | 3 | 4) {
        if let Some(state) = host_state_opt(scope) {
            state.ws_connecting.borrow_mut().remove(&id);
        }
    }
    let payload = js_str(scope, payload);
    call_global_fn(
        scope,
        "__wsDeliver",
        &[Value::Num(id as f64), Value::Num(kind as f64), payload],
    );
}

#[test]
fn a_fetch_sweep_leaves_later_responses_queued_when_the_frame_budget_expires() {
    let mut engine = lumen::Engine::new();
    let ctx = engine.ctx();
    let (tx, rx) = std::sync::mpsc::channel();
    for id in 1..=3 {
        tx.send((id, None)).unwrap();
    }
    // A live turn always makes progress, even with no time left.
    assert!(drain_fetches(
        ctx,
        Some(&rx),
        Some(std::time::Duration::ZERO)
    ));
    assert_eq!(rx.try_recv().unwrap().0, 2);
    assert!(drain_fetches(ctx, Some(&rx), None));
    assert!(!drain_fetches(ctx, Some(&rx), None));
}
