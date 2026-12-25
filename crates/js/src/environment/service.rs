//! Page-local service worker registrations. Worker code is evaluated verbatim
//! in its own global environment, with the page's host services bound into it.
use super::*;
use collections::root;
mod lifecycle;
mod scope;
pub(super) use scope::intercept;
mod clients;
mod registration;
fn registry(ctx: &Ctx) -> Value {
    root(ctx, "service.registry")
}
fn container(ctx: &Ctx) -> Value {
    root(ctx, "service.container")
}
fn base(ctx: &mut Ctx) -> Js {
    let location = global(ctx, "location")?;
    ctx.member_get(&location, "href")
}
fn matches_page(ctx: &mut Ctx, reg: &Value) -> Js<bool> {
    let href = base(ctx)?;
    Ok(ctx
        .coerce_string(&href)?
        .starts_with(field(ctx, reg, "scope")?.as_ref()))
}
fn target(ctx: &mut Ctx, kind: &str) -> Js {
    let obj = instance(ctx, kind)?;
    events::handlers::target(ctx, &obj)?;
    Ok(obj)
}
fn readonly(ctx: &mut Ctx, obj: &Value, k: &str, v: Value) -> Js<()> {
    let desc = ctx.new_object_with_proto(&Null);
    for (key, value) in [
        ("value", v),
        ("configurable", Bool(true)),
        ("enumerable", Bool(true)),
    ] {
        ctx.member_set(&desc, key, value)?;
    }
    ctx.invoke(
        root(ctx, "browser.defineProperty"),
        Undefined,
        &[obj.clone(), Value::str(k), desc],
    )?;
    Ok(())
}
fn dispatch(ctx: &mut Ctx, target: &Value, ev: Value) -> Js {
    invoke(ctx, target, "dispatchEvent", &[ev])
}
fn fire(ctx: &mut Ctx, target: &Value, kind: &str) -> Js {
    let ev = event(ctx, "Event", kind, &[])?;
    dispatch(ctx, target, ev)
}
fn enqueue(ctx: &mut Ctx, target: &Value, ev: Value) -> Js {
    let f = ctx.member_get(target, "dispatchEvent")?;
    schedule(ctx, f, &[target.clone(), ev])?;
    Ok(Undefined)
}
fn current(ctx: &mut Ctx, reg: &Value) -> Js {
    for k in ["active", "waiting", "installing"] {
        let worker = ctx.member_get(reg, k)?;
        if worker.as_obj().is_some() {
            return Ok(worker);
        }
    }
    Ok(Null)
}
pub(super) fn cookie_change(ctx: &mut Ctx, args: &[Value]) -> Js<()> {
    for reg in items(ctx, &registry(ctx))? {
        let store = ctx.member_get(&reg, "__cookies")?;
        if store.as_obj().is_none() {
            continue;
        }
        let subs = ctx.member_get(&store, "__subs")?;
        for sub in items(ctx, &subs)? {
            let name = ctx.member_get(&sub, "name")?;
            if !matches!(name, Undefined) && !ctx.values_strict_equal(&name, arg(args, 0)) {
                continue;
            }
            let sw = current(ctx, &reg)?;
            if sw.as_obj().is_none() {
                break;
            }
            let scope = ctx.member_get(&sw, "__scope")?;
            let init = object(
                ctx,
                &[("changed", args[1].clone()), ("deleted", args[2].clone())],
            )?;
            let ev = ctx.construct_value(
                root(ctx, "service.cookieEvent"),
                &[Value::str("cookiechange"), init],
            )?;
            enqueue(ctx, &scope, ev)?;
            break;
        }
    }
    Ok(())
}
fn ready(ctx: &mut Ctx, container: Value, _: &[Value]) -> Js {
    let p = ctx.member_get(&container, "__ready")?;
    if p.as_obj().is_some() {
        return Ok(p);
    }
    let job = deferred(ctx)?;
    hidden(ctx, &container, "__ready", job.promise.clone())?;
    hidden(ctx, &container, "__resolve", job.resolve)?;
    for reg in items(ctx, &registry(ctx))? {
        let sw = ctx.member_get(&reg, "active")?;
        if sw.as_obj().is_some()
            && field(ctx, &sw, "state")?.as_ref() == "activated"
            && matches_page(ctx, &reg)?
        {
            resolve_ready(ctx, &reg)?;
            break;
        }
    }
    Ok(job.promise)
}
fn resolve_ready(ctx: &mut Ctx, reg: &Value) -> Js<()> {
    let c = container(ctx);
    let resolve = ctx.member_get(&c, "__resolve")?;
    if resolve.is_callable() && matches_page(ctx, reg)? {
        hidden(ctx, &c, "__resolve", Null)?;
        ctx.invoke(resolve, Undefined, std::slice::from_ref(reg))?;
    }
    Ok(())
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    for name in [
        "ServiceWorker",
        "ServiceWorkerRegistration",
        "ServiceWorkerContainer",
        "ServiceWorkerGlobalScope",
    ] {
        api.install(ctx, name, Some("EventTarget"), false)?;
    }
    for name in ["Clients", "Client", "NavigationPreloadManager"] {
        api.install(ctx, name, None, false)?;
    }
    api.install(ctx, "WindowClient", Some("Client"), false)?;
    let regs = ctx.make_array(vec![]);
    ctx.set_realm_value_for_host(&g, "service.registry", regs);
    let c = target(ctx, "ServiceWorkerContainer")?;
    ctx.set_realm_value_for_host(&g, "service.container", c.clone());
    methods(
        ctx,
        &c,
        &[
            ("register", 1),
            ("getRegistration", 1),
            ("getRegistrations", 0),
        ],
        registration::lookup,
    )?;
    noop(ctx, &c, "startMessages")?;
    ctx.member_set(&c, "controller", Null)?;
    ctx.member_set(&c, "oncontrollerchange", Null)?;
    let get = ctx.new_native_fn("get ready", 0, Rc::new(ready));
    ctx.define_accessor_value(&c, "ready", Some(get), None, true);
    let nav = global(ctx, "navigator")?;
    readonly(ctx, &nav, "serviceWorker", c)
}

#[derive(Default)]
struct Scopes(RefCell<Vec<lumen::embed::WeakObject>>);
pub(crate) fn retire_children(ctx: &mut Ctx, parent: &Value) {
    if let Some(scopes) = ctx.realm_resource_for_host::<Scopes>(parent) {
        for scope in scopes.0.take().into_iter().filter_map(|s| s.upgrade()) {
            ctx.retire_realm_for_host(&scope);
        }
    }
}
