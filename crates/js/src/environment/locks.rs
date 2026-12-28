//! Web Locks. Only scheduling data crosses realms. Each realm keeps its own
//! callbacks and promise resolvers in traced storage until the request settles.
use super::*;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static REQUESTS: Mutex<Vec<Request>> = Mutex::new(Vec::new());

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Pending,
    Granted,
    Running,
    Unavailable,
    Waiting,
    Stolen,
}

#[derive(Clone)]
struct Request {
    client: u64,
    origin: String,
    id: u64,
    name: String,
    shared: bool,
    state: State,
    ready_order: u64,
}

impl Request {
    fn mode(&self) -> &'static str {
        if self.shared {
            "shared"
        } else {
            "exclusive"
        }
    }
    fn held(&self) -> bool {
        matches!(self.state, State::Granted | State::Running)
    }
    fn schedule(&mut self, state: State) {
        self.state = state;
        self.ready_order = next_id();
    }
}

// A queued writer also blocks later readers. Never call into JS while holding
// the scheduler mutex, including when handing off to another browsing context.
fn grant(queue: &mut [Request], origin: &str, name: &str) {
    let mut readers = false;
    for request in queue
        .iter_mut()
        .filter(|r| r.origin == origin && r.name == name)
    {
        if request.state == State::Pending {
            if readers && !request.shared {
                break;
            }
            request.schedule(State::Granted);
        }
        if request.held() {
            if !request.shared {
                break;
            }
            readers = true;
        }
    }
}

fn enqueue(mut request: Request, steal: bool, available: bool) {
    let mut queue = REQUESTS.lock().unwrap();
    let mut blocked = false;
    for prior in queue
        .iter_mut()
        .filter(|r| r.origin == request.origin && r.name == request.name)
    {
        if steal && prior.held() {
            prior.schedule(State::Stolen);
        } else if prior.state == State::Pending
            || (prior.held() && !(prior.shared && request.shared))
        {
            blocked = true;
        }
    }
    if steal {
        request.schedule(State::Granted);
        queue.insert(0, request);
        return;
    }
    if !blocked {
        request.schedule(State::Granted);
    } else if available {
        request.schedule(State::Unavailable);
    }
    queue.push(request);
}

struct Client {
    id: u64,
    origin: String,
    jobs: Cell<usize>,
}

impl Client {
    fn release_all(&self) {
        if self.jobs.replace(0) == 0 {
            return;
        }
        let mut queue = REQUESTS.lock().unwrap();
        let mut names = std::collections::HashSet::new();
        queue.retain(|r| {
            if r.client == self.id {
                names.insert(r.name.clone());
                return false;
            }
            true
        });
        for name in names {
            grant(&mut queue, &self.origin, &name);
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.release_all();
    }
}
pub(crate) fn retire(ctx: &Ctx, global: &Value) {
    if let Some(client) = ctx.realm_resource_for_host::<Client>(global) {
        client.release_all();
    }
}

fn finish(ctx: &mut Ctx, id: u64, success: bool, result: &Value, abort: bool) -> Js {
    let Some(client) = ctx.realm_resource_for_host::<Client>(&ctx.global_this()) else {
        return Ok(Undefined);
    };
    let stolen = {
        let mut queue = REQUESTS.lock().unwrap();
        let Some(i) = queue
            .iter()
            .position(|r| r.id == id && r.client == client.id)
        else {
            return Ok(Undefined);
        };
        if abort && queue[i].state != State::Pending {
            return Ok(Undefined);
        }
        let request = queue.remove(i);
        grant(&mut queue, &request.origin, &request.name);
        request.state == State::Stolen
    };
    client.jobs.set(client.jobs.get() - 1);
    let jobs = collections::root(ctx, "locks.jobs");
    let key = id.to_string();
    let job = ctx.member_get(&jobs, &key)?;
    collections::reflect(ctx, "deleteProperty", &[jobs, Value::str(&key)])?;
    let settle = ctx.member_get(
        &job,
        if success && !stolen {
            "resolve"
        } else {
            "reject"
        },
    )?;
    let value = if stolen {
        exception(ctx, "AbortError", "Lock was stolen")
    } else {
        result.clone()
    };
    ctx.invoke(settle, Undefined, &[value])
}

fn deliver(ctx: &mut Ctx, request: &Request) -> Js {
    let id = request.id;
    if request.state == State::Stolen {
        return finish(ctx, id, false, &Undefined, false);
    }
    let job = ctx.member_get(&collections::root(ctx, "locks.jobs"), &id.to_string())?;
    let signal = ctx.member_get(&job, "signal")?;
    if !matches!(signal, Undefined) {
        let listener = ctx.member_get(&job, "listener")?;
        let remove = ctx.member_get(
            &collections::root(ctx, "events.methods"),
            "removeEventListener",
        )?;
        ctx.invoke(remove, signal, &[Value::str("abort"), listener])?;
        ctx.member_set(&job, "signal", Undefined)?;
        ctx.member_set(&job, "listener", Undefined)?;
    }
    let callback = ctx.member_get(&job, "callback")?;
    let lock = if request.state == State::Unavailable {
        Null
    } else {
        let obj = ctx.new_object_with_proto(&collections::root(ctx, "locks.prototype"));
        readonly(ctx, &obj, "name", Value::str(&request.name))?;
        readonly(ctx, &obj, "mode", Value::str(request.mode()))?;
        obj
    };
    let result = ctx.invoke(callback, Undefined, &[lock]);
    let promise = promise(ctx, result)?;
    let handler = |ctx: &mut Ctx, success| {
        ctx.new_native_fn(
            "",
            1,
            Rc::new(move |ctx, _, args| finish(ctx, id, success, arg(args, 0), false)),
        )
    };
    let resolved = handler(ctx, true);
    let rejected = handler(ctx, false);
    invoke(ctx, &promise, "then", &[resolved, rejected])
}

pub(crate) fn run_task(ctx: &mut Ctx) -> bool {
    let Some(client) = ctx.realm_resource_for_host::<Client>(&ctx.global_this()) else {
        return false;
    };
    if client.jobs.get() == 0 {
        return false;
    }
    let request = {
        let mut queue = REQUESTS.lock().unwrap();
        let Some(next) = queue
            .iter_mut()
            .filter(|r| {
                r.client == client.id
                    && matches!(r.state, State::Granted | State::Unavailable | State::Stolen)
            })
            .min_by_key(|r| r.ready_order)
        else {
            return false;
        };
        let request = next.clone();
        if next.state == State::Granted {
            next.state = State::Running;
        }
        if next.state == State::Unavailable {
            // The null callback may itself return a promise. It never holds the lock.
            next.state = State::Waiting;
        }
        request
    };
    if let Err(error) = deliver(ctx, &request) {
        let _ = finish(ctx, request.id, false, &error, false);
    }
    true
}

fn query(ctx: &mut Ctx, client: &Client) -> Js {
    let snapshot: Vec<_> = REQUESTS
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.origin == client.origin && (r.held() || r.state == State::Pending))
        .cloned()
        .collect();
    let mut held = Vec::new();
    let mut pending = Vec::new();
    for r in snapshot {
        let info = object(
            ctx,
            &[
                ("name", Value::str(&r.name)),
                ("mode", Value::str(r.mode())),
                ("clientId", Value::str(r.client.to_string())),
            ],
        )?;
        if r.held() {
            held.push(info)
        } else {
            pending.push(info)
        }
    }
    let held = ctx.make_array(held);
    let pending = ctx.make_array(pending);
    let snapshot = object(ctx, &[("held", held), ("pending", pending)])?;
    promise(ctx, Ok(snapshot))
}

fn request(ctx: &mut Ctx, client: &Client, args: &[Value]) -> Js {
    let name = ctx.coerce_string(arg(args, 0))?.to_string();
    let (options, callback) = match args {
        [_, options, callback, ..] => (options, callback),
        _ => (&Undefined, arg(args, 1)),
    };
    if !callback.is_callable() {
        return Err(ctx.make_error("TypeError", "Lock callback must be callable"));
    }
    if name.starts_with('-') {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Lock names cannot start with '-'",
        ));
    }
    let (shared, available, steal, signal) = if matches!(options, Undefined | Null) {
        (false, false, false, Undefined)
    } else {
        if options.as_obj().is_none() {
            return Err(ctx.make_error("TypeError", "Invalid lock options"));
        }
        let mode = ctx.member_get(options, "mode")?;
        let shared = if matches!(mode, Undefined) {
            false
        } else {
            match ctx.coerce_string(&mode)?.as_ref() {
                "exclusive" => false,
                "shared" => true,
                _ => return Err(ctx.make_error("TypeError", "Invalid lock mode")),
            }
        };
        (
            shared,
            flag(ctx, options, "ifAvailable")?,
            flag(ctx, options, "steal")?,
            ctx.member_get(options, "signal")?,
        )
    };
    let cancelable = !matches!(signal, Undefined);
    if (steal && (available || shared)) || (cancelable && (steal || available)) {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Incompatible lock options",
        ));
    }
    let id = next_id();
    if cancelable {
        let ctor = collections::root(ctx, "events.AbortSignal");
        if !ctx.instance_of_value(&signal, &ctor)? {
            return Err(ctx.make_error("TypeError", "Expected an AbortSignal"));
        }
        if flag(ctx, &signal, "aborted")? {
            return Err(ctx.member_get(&signal, "reason")?);
        }
    }
    let deferred = deferred(ctx)?;
    let job = ctx.new_object_with_proto(&Null);
    ctx.member_set(&job, "callback", callback.clone())?;
    ctx.member_set(&job, "resolve", deferred.resolve)?;
    ctx.member_set(&job, "reject", deferred.reject)?;
    if cancelable {
        let on_abort = ctx.new_native_fn(
            "",
            0,
            Rc::new(move |ctx, signal, _| {
                let reason = ctx.member_get(&signal, "reason")?;
                finish(ctx, id, false, &reason, true)
            }),
        );
        let once = object(ctx, &[("once", Bool(true))])?;
        ctx.member_set(&job, "signal", signal.clone())?;
        ctx.member_set(&job, "listener", on_abort.clone())?;
        let add = ctx.member_get(
            &collections::root(ctx, "events.methods"),
            "addEventListener",
        )?;
        ctx.invoke(add, signal, &[Value::str("abort"), on_abort, once])?;
    }
    ctx.member_set(&collections::root(ctx, "locks.jobs"), &id.to_string(), job)?;
    client.jobs.set(client.jobs.get() + 1);
    enqueue(
        Request {
            client: client.id,
            id,
            name,
            origin: client.origin.clone(),
            shared,
            state: State::Pending,
            ready_order: 0,
        },
        steal,
        available,
    );
    Ok(deferred.promise)
}

fn method(ctx: &mut Ctx, receiver: Value, op: &str, args: &[Value]) -> Js {
    let g = ctx.global_this();
    let Some(client) = ctx.realm_resource_for_host::<Client>(&g) else {
        return Err(ctx.make_error("TypeError", "Invalid lock manager"));
    };
    let result = if !ctx.values_strict_equal(&receiver, &collections::root(ctx, "locks.manager")) {
        Err(ctx.make_error("TypeError", "Illegal invocation"))
    } else if client.origin == "null" || client.origin.is_empty() {
        Err(exception(
            ctx,
            "SecurityError",
            "Opaque origins cannot use Web Locks",
        ))
    } else if op == "query" {
        query(ctx, &client)
    } else {
        request(ctx, &client, args)
    };
    match result {
        Ok(value) => Ok(value),
        Err(error) => promise(ctx, Err(error)),
    }
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    if !flag(ctx, &g, "isSecureContext")? {
        return Ok(());
    }
    let location = global(ctx, "location")?;
    let origin = field(ctx, &location, "origin")?.to_string();
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "Lock", None, true)?;
    api.install(ctx, "LockManager", None, true)?;
    let proto = prototype(ctx, "LockManager")?;
    methods(ctx, &proto, &[("request", 2), ("query", 0)], method)?;
    let manager = ctx.new_object_with_proto(&proto);
    let nav = global(ctx, "navigator")?;
    readonly(ctx, &nav, "locks", manager.clone())?;
    let lock = prototype(ctx, "Lock")?;
    let jobs = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "locks.prototype", lock);
    ctx.set_realm_value_for_host(&g, "locks.jobs", jobs);
    ctx.set_realm_value_for_host(&g, "locks.manager", manager);
    ctx.set_realm_resource_for_host(
        &g,
        Rc::new(Client {
            id: NEXT_CLIENT.fetch_add(1, Ordering::Relaxed),
            origin,
            jobs: Cell::new(0),
        }),
    );
    Ok(())
}
