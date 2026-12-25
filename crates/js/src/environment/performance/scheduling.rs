use super::*;
fn clock(ctx: &mut Ctx, key: &str) -> Js<f64> {
    Ok(call(ctx, key, &[])?.as_num_opt().unwrap_or_default())
}
fn run_idle(ctx: &mut Ctx, cb: Value, args: &[Value]) -> Js {
    let expired = clock(ctx, "__loopNow")? >= arg(args, 0).as_num_opt().unwrap_or(f64::INFINITY);
    let budget = if expired {
        0.
    } else {
        clock(ctx, "__idleBudget")?
    };
    let start = Instant::now();
    let active = Rc::new(Cell::new(true));
    let live = active.clone();
    let remaining = ctx.new_native_fn(
        "timeRemaining",
        0,
        Rc::new(move |_, _, _| {
            Ok(Num(if live.get() {
                (budget - start.elapsed().as_secs_f64() * 1000.).max(0.)
            } else {
                0.
            }))
        }),
    );
    let deadline = object(
        ctx,
        &[("didTimeout", Bool(expired)), ("timeRemaining", remaining)],
    )?;
    let result = ctx.invoke(cb, Undefined, &[deadline]);
    active.set(false);
    result.map(|_| Undefined)
}
fn request(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let cb = arg(args, 0);
    if !cb.is_callable() {
        return Err(ctx.make_error("TypeError", "Expected a callback"));
    }
    let opts = arg(args, 1);
    let timeout = if opts.boolean_value(ctx) {
        number(ctx, opts, "timeout")?
            .trunc()
            .rem_euclid(4294967296.) as u32
    } else {
        0
    };
    let expires = if timeout == 0 {
        f64::INFINITY
    } else {
        clock(ctx, "__loopNow")? + timeout as f64
    };
    let run = ctx.new_native_fn("", 0, Rc::new(run_idle));
    let task = bind(ctx, run, &[cb.clone(), Num(expires)])?;
    call(ctx, "setTimeout", &[task, Num(1.)])
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "AnimationTimeline", None, false)?;
    let p = prototype(ctx, "AnimationTimeline")?;
    let get = ctx.new_native_fn(
        "get currentTime",
        0,
        Rc::new(|ctx, obj, _| {
            let now = match global(ctx, "__frameTime")? {
                Num(n) => n,
                _ => {
                    let perf = global(ctx, "performance")?;
                    if perf.boolean_value(ctx) {
                        invoke(ctx, &perf, "now", &[])?
                            .as_num_opt()
                            .unwrap_or_default()
                    } else {
                        0.
                    }
                }
            };
            Ok(Num(now
                - ctx
                    .member_get(&obj, "__originTime")?
                    .as_num_opt()
                    .unwrap_or_default()))
        }),
    );
    ctx.define_accessor_value(&p, "currentTime", Some(get), None, true);
    let ctor = constructor(ctx, "DocumentTimeline", 1, |ctx, obj, args| {
        let opts = arg(args, 0);
        let n = if opts.boolean_value(ctx) {
            ctx.member_get(opts, "originTime")?
                .as_num_opt()
                .unwrap_or_default()
        } else {
            0.
        };
        ctx.member_set(obj, "__originTime", Num(n))?;
        Ok(Undefined)
    })?;
    hidden(ctx, g, "DocumentTimeline", ctor.clone())?;
    api.install(ctx, "DocumentTimeline", Some("AnimationTimeline"), false)?;
    let doc = global(ctx, "document")?;
    let timeline = ctx.construct_value(ctor, &[])?;
    ctx.member_set(&doc, "timeline", timeline)?;
    let vp = object(ctx, &[])?;
    for key in ["innerWidth", "innerHeight", "segments"] {
        let get = ctx.new_native_fn(
            key,
            0,
            Rc::new(move |ctx, _, _| {
                if key != "segments" {
                    return global(ctx, key);
                }
                let w = global(ctx, "innerWidth")?;
                let h = global(ctx, "innerHeight")?;
                let s = object(ctx, &[("innerWidth", w), ("innerHeight", h)])?;
                Ok(ctx.make_array(vec![s]))
            }),
        );
        ctx.define_accessor_value(&vp, key, Some(get), None, true);
    }
    hidden(ctx, g, "viewport", vp)?;
    let f = ctx.new_native_fn("requestIdleCallback", 2, Rc::new(request));
    hidden(ctx, g, "requestIdleCallback", f)?;
    let f = ctx.new_native_fn(
        "cancelIdleCallback",
        1,
        Rc::new(|ctx, _, args| call(ctx, "clearTimeout", args)),
    );
    hidden(ctx, g, "cancelIdleCallback", f)
}
