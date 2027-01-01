//! Per-realm HTML timers. Scheduling metadata is entirely native. Callback
//! arguments live in traced JS slots, never inside opaque native closures.
use super::*;

// Read the same clock as page scripts, including virtual clocks. Date.now may
// reenter the scheduler, so never hold a queue borrow while calling it.
fn wall_time(ctx: &mut Ctx) -> f64 {
    let global = ctx.global_this();
    let mut read = || -> Result<Value, Value> {
        let date = ctx.member_get(&global, "Date")?;
        let now = ctx.member_get(&date, "now")?;
        ctx.invoke(now, date, &[])
    };
    read().ok().and_then(|v| v.as_num_opt()).unwrap_or_default()
}
/// The animation timeline follows the event loop, including virtual-time tests.
pub(super) fn timeline_ms(ctx: &mut Ctx) -> f64 {
    let queue = clock(ctx);
    loop_time(ctx, &queue)
}

fn loop_time(ctx: &mut Ctx, queue: &RefCell<Clock>) -> f64 {
    let (base, start) = {
        let q = queue.borrow();
        (q.virtual_ms, q.real_start)
    };
    base + start.map_or(0., |t| wall_time(ctx) - t)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    HostTask,
    DocumentLoad,
    Media,
    PostedMessage,
    Timeout,
    Interval,
    Frame,
}

#[derive(Clone, Copy)]
struct Task {
    id: u64,
    slot: usize,
    argc: usize,
    kind: Kind,
    delay: f64,
    when: f64,
    fired: bool,
}

#[derive(Default)]
struct Clock {
    next_id: u64,
    last_posted: bool,
    last_media: bool,
    last_load: bool,
    tasks: Vec<Task>,
    free: Vec<usize>,
    virtual_ms: f64,
    network_wait: Option<std::time::Instant>,
    real_start: Option<f64>,
    frame_deadline: Option<f64>,
    frame_time: Option<f64>,
}

impl Clock {
    fn begin(&mut self) {
        self.frame_deadline = None;
        self.frame_time = None;
        for task in &mut self.tasks {
            task.fired = false;
        }
    }
    fn enter_realtime(&mut self, time: f64) {
        if self.real_start.is_some() {
            return;
        }
        self.real_start = Some(time);
        for task in &mut self.tasks {
            if task.kind == Kind::Interval {
                task.when = self.virtual_ms + task.delay;
            }
        }
    }
    fn due(&mut self, phase: &str, now: f64) -> Option<Task> {
        let deadline = if phase == "frame" {
            *self.frame_deadline.get_or_insert(now)
        } else {
            now
        };
        // An append must not sit behind a page's entire timer backlog.
        // Alternate ready media tasks with other sources, preserving the
        // independent rotation between posted messages and timers.
        let priority = |task: &Task| {
            if phase != "task" || task.when > now {
                0
            } else if task.kind == Kind::DocumentLoad {
                // A backlog of page timers must not hold up document load.
                // Leave every other turn available to the other task sources.
                if self.last_load {
                    1
                } else {
                    6
                }
            } else if task.kind == Kind::Media {
                if self.last_media {
                    2
                } else {
                    5
                }
            } else if (task.kind == Kind::PostedMessage) != self.last_posted {
                4
            } else {
                3
            }
        };
        let (index, task) = self
            .tasks
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, task)| {
                !task.fired
                    && match phase {
                        "task" => task.kind != Kind::Frame,
                        "frame" => task.kind == Kind::Frame && task.when <= deadline,
                        _ => true,
                    }
            })
            .min_by(|(_, a), (_, b)| {
                priority(b)
                    .cmp(&priority(a))
                    .then_with(|| a.when.total_cmp(&b.when))
                    .then(a.id.cmp(&b.id))
            })?;
        if self.real_start.is_some() || self.network_wait.is_some() {
            if task.when > now {
                return None;
            }
        } else {
            // Bound the whole virtual load. A chain of short timeouts must
            // not advance past long deadlines while waiting for host work.
            if task.when > 5000. {
                return None;
            }
            self.virtual_ms = now.max(task.when);
        }
        if phase == "task" {
            self.last_load = task.kind == Kind::DocumentLoad;
        }
        if phase == "task" && !self.last_load {
            self.last_media = task.kind == Kind::Media;
            if !self.last_media {
                self.last_posted = task.kind == Kind::PostedMessage;
            }
        }
        if task.kind == Kind::Interval {
            self.tasks[index].fired = true;
            // A late interval gets one turn, not a backlog of missed firings.
            // Otherwise a short interval can permanently outrank queued tasks.
            self.tasks[index].when = now.max(self.virtual_ms) + task.delay;
        } else {
            self.tasks.swap_remove(index);
            self.free.push(task.slot);
        }
        Some(task)
    }
}

pub(super) fn is_realtime(ctx: &Ctx) -> bool {
    clock(ctx).borrow().real_start.is_some()
}

pub(super) fn enter_realtime(ctx: &mut Ctx) {
    let time = wall_time(ctx);
    clock(ctx).borrow_mut().enter_realtime(time);
}

pub(super) fn begin_turn(ctx: &Ctx, global: &Value) {
    if let Some(clock) = ctx.realm_resource_for_host::<RefCell<Clock>>(global) {
        clock.borrow_mut().begin();
    }
}

fn clock(ctx: &Ctx) -> Rc<RefCell<Clock>> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("realm timer clock")
}
/// A pending frame is not a reason to idle while tasks are already runnable.
/// Drop the clock borrow before consulting a potentially script-defined Date.now.
pub(super) fn frame_due(ctx: &mut Ctx) -> bool {
    let queue = clock(ctx);
    let earliest = queue
        .borrow()
        .tasks
        .iter()
        .filter(|task| task.kind == Kind::Frame)
        .map(|task| task.when)
        .min_by(f64::total_cmp);
    earliest.is_some_and(|when| when <= loop_time(ctx, &queue))
}

fn roots(ctx: &Ctx) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), "browser.timerSlots")
        .expect("realm timer slots")
}
/// Queue a host task alongside timers, without exposing a cancellable timer.
pub(super) fn queue_task(ctx: &mut Ctx, callback: Value) -> Result<(), Value> {
    schedule(ctx, Kind::HostTask, &[callback]).map(|_| ())
}

/// Root the script wrapper and source arguments in the native task queue.
/// Page timers can be overridden or cancelled independently of script loads.
pub(super) fn queue_document_load(
    ctx: &mut Ctx,
    callback: Value,
    args: &[Value],
) -> Result<(), Value> {
    let mut values = vec![callback, Value::Num(0.)];
    values.extend_from_slice(args);
    schedule(ctx, Kind::DocumentLoad, &values).map(|_| ())
}

pub(super) fn queue_media(ctx: &mut Ctx, callback: Value) -> Result<(), Value> {
    schedule(ctx, Kind::Media, &[callback]).map(|_| ())
}

pub(super) fn queue_message(ctx: &mut Ctx, callback: Value) -> Result<(), Value> {
    schedule(ctx, Kind::PostedMessage, &[callback]).map(|_| ())
}

fn schedule(ctx: &mut Ctx, kind: Kind, args: &[Value]) -> Result<Value, Value> {
    let mut callback = args.first().cloned().unwrap_or(Value::Undefined);
    let global = ctx.global_this();
    if kind != Kind::Frame && matches!(callback, Value::Str(_)) {
        let function = ctx.member_get(&global, "Function")?;
        callback = ctx.invoke(function, Value::Undefined, &[callback])?;
    }
    if !callback.is_callable() {
        if kind == Kind::Frame {
            return Err(ctx.make_error("TypeError", "Expected a callback"));
        }
        return Ok(Value::Num(0.));
    }
    let delay = if kind == Kind::Frame {
        16.
    } else if let Some(value) = args.get(1) {
        ctx.coerce_number(value)?.max(0.)
    } else {
        0.
    };
    let extra = if kind == Kind::Frame {
        &[][..]
    } else {
        args.get(2..).unwrap_or_default()
    };
    let record = ctx.make_array(
        std::iter::once(callback)
            .chain(extra.iter().cloned())
            .collect(),
    );
    let queue = clock(ctx);
    let when = loop_time(ctx, &queue) + delay;
    let mut q = queue.borrow_mut();
    q.next_id += 1;
    let id = q.next_id;
    let slot = q.free.pop().unwrap_or(q.tasks.len());

    q.tasks.push(Task {
        id,
        slot,
        argc: extra.len(),
        kind,
        delay,
        when,
        fired: false,
    });
    drop(q);
    ctx.member_set(&roots(ctx), &slot.to_string(), record)?;
    Ok(Value::Num(id as f64))
}

fn clear(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(id) = args.first().and_then(Value::as_num_opt) {
        let queue = clock(ctx);
        let mut q = queue.borrow_mut();
        if let Some(i) = q.tasks.iter().position(|task| {
            !matches!(
                task.kind,
                Kind::HostTask | Kind::DocumentLoad | Kind::Media | Kind::PostedMessage
            ) && task.id as f64 == id
        }) {
            let task = q.tasks.swap_remove(i);
            q.free.push(task.slot);
            drop(q);
            ctx.member_set(&roots(ctx), &task.slot.to_string(), Value::Undefined)?;
        }
    }
    Ok(Value::Undefined)
}

pub(super) fn report(ctx: &mut Ctx, error: &Value) {
    let message = match ctx.member_get(error, "stack") {
        Ok(v @ Value::Str(_)) => v,
        _ => Value::str(error.to_rust_string_lossy(ctx)),
    };
    let errors = host_get(ctx, "__timerErrors");
    if let Ok(push) = ctx.member_get(&errors, "push") {
        let _ = ctx.invoke(push, errors, &[message]);
    }
}

fn run(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let queue = clock(ctx);
    let phase = match args.first() {
        Some(Value::Str(s)) => &**s,
        _ => "",
    };
    if queue.borrow().tasks.is_empty() {
        return Ok(Value::Bool(false));
    }
    if queue.borrow().real_start.is_none() {
        // During load, do not jump past network completions in this page or a
        // worker. Real elapsed time still makes timeouts and aborts runnable.
        let waiting = host_state(ctx).waiting_on_network() || worker::has_pending_network(ctx);
        let mut q = queue.borrow_mut();
        let now = std::time::Instant::now();
        if let Some(last) = q.network_wait.take() {
            q.virtual_ms += now.duration_since(last).as_secs_f64() * 1000.;
        }
        q.network_wait = waiting.then_some(now);
    }
    let now = loop_time(ctx, &queue);
    let Some(task) = queue.borrow_mut().due(phase, now) else {
        return Ok(Value::Bool(false));
    };
    let slots = roots(ctx);
    let key = task.slot.to_string();
    let record = ctx.member_get(&slots, &key)?;
    if task.kind != Kind::Interval {
        ctx.member_set(&slots, &key, Value::Undefined)?;
    }
    let callback = ctx.member_get(&record, "0")?;
    let mut arguments = Vec::with_capacity(task.argc);
    for i in 1..=task.argc {
        arguments.push(ctx.member_get(&record, &i.to_string())?);
    }
    if task.kind == Kind::Frame {
        let global = ctx.global_this();
        let frozen = queue.borrow().frame_time;
        // Present the preceding frame once per animation callback batch.
        #[cfg(feature = "experimental-webgl")]
        if frozen.is_none() {
            environment::canvas::present(ctx);
        }
        let time = if let Some(t) = frozen {
            t
        } else {
            let performance = ctx.member_get(&global, "performance")?;
            let perf_now = ctx
                .member_get(&performance, "now")
                .ok()
                .filter(Value::is_callable);
            let t = if let Some(now) = perf_now {
                ctx.invoke(now, performance, &[])?
                    .as_num_opt()
                    .unwrap_or_default()
            } else {
                now
            };
            let mut q = queue.borrow_mut();
            if q.frame_deadline.is_some() {
                q.frame_time = Some(t);
            }
            t
        };
        set_host_value(ctx, "__frameTime", Value::Num(time))?;
        arguments.push(Value::Num(time));
    }
    if let Err(error) = ctx.invoke(callback, Value::Undefined, &arguments) {
        report(ctx, &error);
    }
    Ok(Value::Bool(true))
}

pub(super) fn install(ctx: &mut Ctx) -> Result<(), Value> {
    let global = ctx.global_this();
    ctx.set_realm_resource_for_host(&global, Rc::new(RefCell::new(Clock::default())));
    ctx.set_realm_value_for_host(
        &global,
        "browser.timerSlots",
        ctx.new_object_with_proto(&Value::Null),
    );
    let classes = wrappers::Interfaces::new(ctx)?;
    let define = |ctx: &mut Ctx, name: &str, value| classes.builtin(ctx, &global, name, value);
    let errors = ctx.make_array(Vec::new());
    define(ctx, "__timerErrors", errors)?;
    for (name, kind) in [
        ("setTimeout", Kind::Timeout),
        ("setInterval", Kind::Interval),
        ("requestAnimationFrame", Kind::Frame),
    ] {
        let f = ctx.new_native_fn(
            name,
            if kind == Kind::Frame { 1 } else { 2 },
            Rc::new(move |ctx, _, args| schedule(ctx, kind, args)),
        );
        define(ctx, name, f)?;
    }
    let cancel = ctx.new_native_fn("clearTimeout", 1, Rc::new(clear));
    for name in ["clearTimeout", "clearInterval", "cancelAnimationFrame"] {
        define(ctx, name, cancel.clone())?;
    }
    let error = ctx.new_native_fn(
        "reportError",
        1,
        Rc::new(|ctx, _, args| {
            if let Some(e) = args.first() {
                report(ctx, e);
            }
            Ok(Value::Undefined)
        }),
    );
    ctx.set_realm_value_for_host(&global, "browser.microtaskError", error);
    let microtask = ctx.new_native_fn(
        "queueMicrotask",
        1,
        Rc::new(|ctx, _, args| {
            let Some(callback) = args.first().filter(|v| v.is_callable()) else {
                return Err(ctx.make_error("TypeError", "Expected a callback"));
            };
            let error = ctx
                .realm_value_for_host(&ctx.global_this(), "browser.microtaskError")
                .unwrap();
            ctx.enqueue_microtask_for_host(callback.clone(), error);
            Ok(Value::Undefined)
        }),
    );
    define(ctx, "queueMicrotask", microtask)?;
    let due = ctx.new_native_fn("__runDueTimers", 1, Rc::new(run));
    define(ctx, "__runDueTimers", due)?;
    for name in [
        "__beginDrain",
        "__enterRealtime",
        "__loopNow",
        "__idleBudget",
    ] {
        let f = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |ctx, _, _| {
                let queue = clock(ctx);
                match name {
                    "__beginDrain" => queue.borrow_mut().begin(),
                    "__enterRealtime" => enter_realtime(ctx),
                    "__loopNow" => return Ok(Value::Num(loop_time(ctx, &queue))),
                    _ => {
                        let start = loop_time(ctx, &queue);
                        let q = queue.borrow();
                        let budget = q
                            .tasks
                            .iter()
                            .map(|task| task.when - start)
                            .filter(|&d| d > 0.)
                            .fold(50., f64::min);
                        return Ok(Value::Num(budget));
                    }
                }
                Ok(Value::Undefined)
            }),
        );
        define(ctx, name, f)?;
    }
    Ok(())
}

pub(super) fn run_phase(ctx: &mut Ctx, phase: &str) -> bool {
    if phase != "frame" && environment::webauthn::run_task(ctx) {
        return true;
    }
    if phase != "frame" && environment::locks::run_task(ctx) {
        return true;
    }
    if ctx
        .realm_resource_for_host::<RefCell<Clock>>(&ctx.global_this())
        .is_none()
    {
        return false;
    }
    matches!(
        run(ctx, Value::Undefined, &[Value::str(phase)]),
        Ok(Value::Bool(true))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posted_messages_and_timers_take_turns_without_reordering_either_source() {
        let mut clock = Clock::default();
        clock.enter_realtime(0.);
        for id in 1..=6 {
            clock.tasks.push(Task {
                id,
                slot: id as usize,
                argc: 0,
                kind: if id <= 3 {
                    Kind::Timeout
                } else {
                    Kind::PostedMessage
                },
                delay: 0.,
                when: id as f64,
                fired: false,
            });
        }
        let order: Vec<_> = (0..6).map(|_| clock.due("task", 10.).unwrap().id).collect();
        assert_eq!(order, [4, 1, 5, 2, 6, 3]);
    }

    #[test]
    fn document_loads_progress_through_backlogs_without_starving_timers() {
        let mut clock = Clock::default();
        clock.enter_realtime(0.);
        for id in 1..=6 {
            clock.tasks.push(Task {
                id,
                slot: id as usize,
                argc: 0,
                kind: if id <= 3 {
                    Kind::Timeout
                } else {
                    Kind::DocumentLoad
                },
                delay: 0.,
                when: id as f64,
                fired: false,
            });
        }
        let order: Vec<_> = (0..6).map(|_| clock.due("task", 10.).unwrap().id).collect();
        assert_eq!(order, [4, 1, 5, 2, 6, 3]);
    }

    #[test]
    fn media_tasks_keep_fifo_order_and_cannot_starve_other_sources() {
        let mut clock = Clock::default();
        clock.enter_realtime(0.);
        for (slot, kind) in [
            Kind::Timeout,
            Kind::Timeout,
            Kind::PostedMessage,
            Kind::Media,
            Kind::Media,
            Kind::Media,
            Kind::Media,
        ]
        .into_iter()
        .enumerate()
        {
            clock.tasks.push(Task {
                id: slot as u64,
                slot,
                argc: 0,
                kind,
                delay: 0.,
                when: slot as f64,
                fired: false,
            });
        }
        let order: Vec<_> = (0..7).map(|_| clock.due("task", 6.).unwrap().id).collect();
        assert_eq!(order, [3, 2, 4, 0, 5, 1, 6]);
    }

    #[test]
    fn overdue_interval_yields_to_already_queued_tasks() {
        let mut clock = Clock::default();
        clock.enter_realtime(0.);
        let interval = Task {
            id: 1,
            slot: 0,
            argc: 0,
            kind: Kind::Interval,
            delay: 10.,
            when: 10.,
            fired: false,
        };
        clock.tasks.push(interval);
        clock.tasks.push(Task {
            id: 2,
            slot: 1,
            kind: Kind::Timeout,
            when: 80.,
            ..interval
        });

        assert_eq!(clock.due("task", 100.).unwrap().id, 1);
        clock.begin();
        assert_eq!(clock.due("task", 101.).unwrap().id, 2);
        clock.begin();
        assert!(clock.due("task", 109.).is_none());
        assert_eq!(clock.due("task", 110.).unwrap().id, 1);
    }
}
