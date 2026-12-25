//! Each stage is a separate task. Recheck ownership after yielding to page
//! code so an unregistered or superseded worker cannot become active.
use super::*;
fn state(ctx: &mut Ctx, sw: &Value, name: &str) -> Js<()> {
    readonly(ctx, sw, "state", Value::str(name))?;
    fire(ctx, sw, "statechange")?;
    Ok(())
}
pub(super) fn retire(ctx: &mut Ctx, sw: &Value) -> Js<()> {
    if sw.as_obj().is_none() || field(ctx, sw, "state")?.as_ref() == "redundant" {
        return Ok(());
    }
    let c = container(ctx);
    let controller = ctx.member_get(&c, "controller")?;
    if ctx.values_strict_equal(&controller, sw) {
        ctx.member_set(&c, "controller", Null)?;
    }
    let scope = ctx.member_get(sw, "__scope")?;
    if scope.as_obj().is_some() {
        hidden(ctx, sw, "__scope", Null)?;
        ctx.retire_realm_for_host(&scope);
    }
    state(ctx, sw, "redundant")
}
pub(super) fn queue(ctx: &mut Ctx, sw: &Value, stage: &'static str) -> Js<()> {
    let f = ctx.new_native_fn("", 0, Rc::new(move |ctx, sw, _| step(ctx, sw, stage)));
    schedule(ctx, f, std::slice::from_ref(sw))
}
fn step(ctx: &mut Ctx, sw: Value, stage: &'static str) -> Js {
    let reg = ctx.member_get(&sw, "__registration")?;
    let slot = match stage {
        "activate" => "waiting",
        "activated" => "active",
        _ => "installing",
    };
    let owner = ctx.member_get(&reg, slot)?;
    if !ctx.values_strict_equal(&owner, &sw) {
        return Ok(Undefined);
    }
    match stage {
        "updatefound" => {
            fire(ctx, &reg, "updatefound")?;
            queue(ctx, &sw, "install")?;
        }
        "install" => extend(ctx, &sw, "install", "installed")?,
        "installed" => {
            let prior = ctx.member_get(&reg, "waiting")?;
            retire(ctx, &prior)?;
            readonly(ctx, &reg, "installing", Null)?;
            readonly(ctx, &reg, "waiting", sw.clone())?;
            state(ctx, &sw, "installed")?;
            if !flag(ctx, &reg, "active")?
                || flag(ctx, &sw, "__skipWaiting")?
                || !matches_page(ctx, &reg)?
            {
                queue(ctx, &sw, "activate")?;
            }
        }
        "activate" => {
            let old = ctx.member_get(&reg, "active")?;
            readonly(ctx, &reg, "waiting", Null)?;
            readonly(ctx, &reg, "active", sw.clone())?;
            retire(ctx, &old)?;
            state(ctx, &sw, "activating")?;
            extend(ctx, &sw, "activate", "activated")?;
        }
        "activated" => {
            state(ctx, &sw, "activated")?;
            resolve_ready(ctx, &reg)?;
        }
        _ => unreachable!(),
    }
    Ok(Undefined)
}
fn extend(ctx: &mut Ctx, sw: &Value, kind: &str, next: &'static str) -> Js<()> {
    let scope = ctx.member_get(sw, "__scope")?;
    if scope.as_obj().is_none() {
        return Ok(());
    }
    let ev = event(ctx, "ExtendableEvent", kind, &[])?;
    let bag = events::storage(ctx, &ev)?;
    dispatch(ctx, &scope, ev)?;
    let pending = ctx.member_get(&bag, "__extend")?;
    let p = if pending.as_obj().is_some() {
        let ctor = global(ctx, "Promise")?;
        invoke(ctx, &ctor, "all", &[pending])?
    } else {
        promise(ctx, Ok(Undefined))?
    };
    let done = ctx.new_native_fn("", 0, Rc::new(move |ctx, sw, _| step(ctx, sw, next)));
    let done = bind(ctx, done, std::slice::from_ref(sw))?;
    invoke(ctx, &p, "then", &[done.clone(), done])?;
    Ok(())
}
