use super::*;

fn includes(ctx: &mut Ctx, list: &Value, v: &Value) -> Js<bool> {
    Ok(invoke(ctx, list, "includes", std::slice::from_ref(v))?.boolean_value(ctx))
}
fn add(ctx: &mut Ctx, list: &Value, v: Value) -> Js<()> {
    if !includes(ctx, list, &v)? {
        invoke(ctx, list, "push", &[v])?;
    }
    Ok(())
}
fn deliver(ctx: &mut Ctx, observer: Value, batch: Vec<Value>) -> Js<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let list = ctx.make_array(batch);
    let view = object(ctx, &[])?;
    for &(op, n) in GETTERS {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, list, args| entries(ctx, &list, op, args)),
        );
        let f = bind(ctx, f, std::slice::from_ref(&list))?;
        ctx.member_set(&view, op, f)?;
    }
    let f = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, obj, args| {
            let _ = invoke(ctx, &obj, "__cb", &[arg(args, 0).clone(), obj.clone()]);
            Ok(Undefined)
        }),
    );
    let cb = bind(ctx, f, &[observer, view])?;
    let p = promise(ctx, Ok(Undefined))?;
    invoke(ctx, &p, "then", &[cb])?;
    Ok(())
}
pub(super) fn notify(ctx: &mut Ctx, kind: &str, entry: Value) -> Js<()> {
    let all = global(ctx, "__perfObservers")?;
    for obj in items(ctx, &all)? {
        let types = ctx.member_get(&obj, "__types")?;
        if includes(ctx, &types, &Value::str(kind))? {
            deliver(ctx, obj, vec![entry.clone()])?;
        }
    }
    Ok(())
}
fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    if op == "takeRecords" {
        return Ok(ctx.make_array(vec![]));
    }
    let all = global(ctx, "__perfObservers")?;
    if op == "disconnect" {
        let i = invoke(ctx, &all, "indexOf", std::slice::from_ref(&obj))?;
        if i.as_num_opt().is_some_and(|n| n >= 0.) {
            invoke(ctx, &all, "splice", &[i, Num(1.)])?;
        }
        let empty = ctx.make_array(vec![]);
        ctx.member_set(&obj, "__types", empty)?;
        return Ok(Undefined);
    }
    let opts = arg(args, 0);
    let types = ctx.member_get(&obj, "__types")?;
    if opts.boolean_value(ctx) {
        let requested = ctx.member_get(opts, "entryTypes")?;
        if requested.boolean_value(ctx) {
            let empty = ctx.make_array(vec![]);
            let flat = invoke(ctx, &empty, "concat", &[requested])?;
            for t in items(ctx, &flat)? {
                add(ctx, &types, t)?;
            }
        } else {
            let t = ctx.member_get(opts, "type")?;
            if t.boolean_value(ctx) {
                add(ctx, &types, t)?;
            }
        }
    }
    add(ctx, &all, obj.clone())?;
    if includes(ctx, &types, &Value::str("resource"))? {
        resource::observe(ctx)?;
    }
    if opts.boolean_value(ctx) && flag(ctx, opts, "buffered")? {
        let list = global(ctx, "__resourceEntries")?;
        let mut batch = vec![];
        for entry in items(ctx, &list)? {
            let t = ctx.member_get(&entry, "entryType")?;
            if includes(ctx, &types, &t)? {
                batch.push(entry);
            }
        }
        deliver(ctx, obj, batch)?;
    }
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let list = ctx.make_array(vec![]);
    set_host_value(ctx, "__perfObservers", list)?;
    let ctor = constructor(ctx, "PerformanceObserver", 1, |ctx, obj, args| {
        let list = ctx.make_array(vec![]);
        ctx.member_set(obj, "__types", list)?;
        ctx.member_set(obj, "__cb", arg(args, 0).clone())?;
        Ok(Undefined)
    })?;
    hidden(ctx, g, "PerformanceObserver", ctor.clone())?;
    let types = ctx.make_array(
        ["resource", "mark", "measure", "navigation", "paint"]
            .into_iter()
            .map(Value::str)
            .collect(),
    );
    ctx.member_set(&ctor, "supportedEntryTypes", types)?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &p,
        &[("observe", 1), ("disconnect", 0), ("takeRecords", 0)],
        operation,
    )
}
