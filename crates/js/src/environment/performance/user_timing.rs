//! User Timing marks and measures share the performance timeline with navigation and resources.
use super::*;

fn initialize(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let Some(name) = args.first() else {
        return Err(ctx.make_error("TypeError", "Expected a mark name"));
    };
    let name = ctx.coerce_string(name)?;
    let options = arg(args, 1);
    let (detail, start) = match options {
        Undefined | Null => (Undefined, Undefined),
        _ if options.as_obj().is_some() => (
            ctx.member_get(options, "detail")?,
            ctx.member_get(options, "startTime")?,
        ),
        _ => return Err(ctx.make_error("TypeError", "Expected mark options")),
    };
    let start = if matches!(start, Undefined) {
        clock_now(ctx, &root(ctx, "performance.instance"))?
    } else {
        let time = ctx.coerce_number(&start)?;
        if !time.is_finite() || time < 0. {
            return Err(ctx.make_error("TypeError", "Invalid mark start time"));
        }
        Num(time)
    };
    if reserved(&name) {
        return Err(exception(
            ctx,
            "SyntaxError",
            "Reserved navigation timing name",
        ));
    }
    populate(ctx, obj, Value::str(name), "mark", start, 0., detail)
}

fn reserved(name: &str) -> bool {
    NETWORK
        .iter()
        .chain(INTERACTIVE.iter())
        .chain(COMPLETE.iter())
        .any(|s| *s == name)
        || matches!(
            name,
            "navigationStart"
                | "unloadEventStart"
                | "unloadEventEnd"
                | "redirectStart"
                | "redirectEnd"
                | "secureConnectionStart"
                | "responseEnd"
                | "domLoading"
        )
}

fn populate(
    ctx: &mut Ctx,
    obj: &Value,
    name: Value,
    kind: &str,
    start: Value,
    duration: f64,
    detail: Value,
) -> Js {
    let detail = if matches!(detail, Undefined) {
        Null
    } else {
        super::super::clone::clone(ctx, Undefined, &[detail])?
    };
    for (key, value) in [
        ("name", name),
        ("entryType", Value::str(kind)),
        ("startTime", start),
        ("duration", Num(duration)),
        ("detail", detail),
    ] {
        readonly(ctx, obj, key, value)?;
    }
    json(ctx, obj, false)?;
    Ok(Undefined)
}

fn timestamp(ctx: &mut Ctx, value: &Value) -> Js<f64> {
    if let Num(n) = value {
        if !n.is_finite() || *n < 0. {
            return Err(ctx.make_error("TypeError", "Invalid timestamp"));
        }
        return Ok(*n);
    }
    let name = ctx.coerce_string(value)?;
    if reserved(&name) {
        let perf = root(ctx, "performance.instance");
        let timing = ctx.member_get(&perf, "timing")?;
        let time = number(ctx, &timing, &name)?;
        if time == 0. {
            return Err(exception(
                ctx,
                "InvalidAccessError",
                "Timing is not available",
            ));
        }
        return Ok(time - number(ctx, &timing, "navigationStart")?);
    }
    let list = global(ctx, "__resourceEntries")?;
    for entry in items(ctx, &list)?.into_iter().rev() {
        if matches!(ctx.member_get(&entry,"entryType")?,Value::Str(t) if &*t=="mark")
            && matches!(ctx.member_get(&entry,"name")?,Value::Str(n) if *n == *name)
        {
            return number(ctx, &entry, "startTime");
        }
    }
    Err(exception(ctx, "SyntaxError", "Unknown performance mark"))
}

fn measure(ctx: &mut Ctx, args: &[Value]) -> Js {
    if args.is_empty() {
        return Err(ctx.make_error("TypeError", "Expected a measure name"));
    }
    let name = Value::str(ctx.coerce_string(&args[0])?);
    let opts = arg(args, 1);
    let (start, end, duration, detail) = if opts.as_obj().is_some() {
        let detail = ctx.member_get(opts, "detail")?;
        let duration = ctx.member_get(opts, "duration")?;
        let end = ctx.member_get(opts, "end")?;
        let start = ctx.member_get(opts, "start")?;
        if !matches!(arg(args, 2), Undefined)
            || (matches!(start, Undefined)
                && matches!(end, Undefined)
                && (!matches!(detail, Undefined) || !matches!(duration, Undefined)))
            || (!matches!(start, Undefined)
                && !matches!(end, Undefined)
                && !matches!(duration, Undefined))
        {
            return Err(ctx.make_error("TypeError", "Invalid measure options"));
        }
        (start, end, duration, detail)
    } else {
        let mut mark = |v: &Value| {
            if matches!(v, Undefined | Null) {
                Ok(Undefined)
            } else {
                ctx.coerce_string(v).map(Value::str)
            }
        };
        (mark(opts)?, mark(arg(args, 2))?, Undefined, Undefined)
    };
    let duration = if matches!(duration, Undefined) {
        None
    } else {
        let n = ctx.coerce_number(&duration)?;
        if !n.is_finite() || n < 0. {
            return Err(ctx.make_error("TypeError", "Invalid duration"));
        }
        Some(n)
    };
    let start = if matches!(start, Undefined) {
        None
    } else {
        Some(timestamp(ctx, &start)?)
    };
    let end = if !matches!(end, Undefined) {
        timestamp(ctx, &end)?
    } else if let (Some(t), Some(d)) = (start, duration) {
        t + d
    } else {
        clock_now(ctx, &root(ctx, "performance.instance"))?
            .as_num_opt()
            .unwrap_or_default()
    };
    let start = start.or_else(|| duration.map(|d| end - d)).unwrap_or(0.);
    let entry = construct(ctx, "PerformanceMeasure")?;
    populate(
        ctx,
        &entry,
        name,
        "measure",
        Num(start),
        end - start,
        detail,
    )?;
    Ok(entry)
}

pub(super) fn record(ctx: &mut Ctx, kind: &str, args: &[Value]) -> Js {
    let entry = if kind == "mark" {
        let proto = root(ctx, "performance.markPrototype");
        let entry = ctx.new_object_with_proto(&proto);
        initialize(ctx, &entry, args)?;
        entry
    } else {
        measure(ctx, args)?
    };
    let list = global(ctx, "__resourceEntries")?;
    invoke(ctx, &list, "push", std::slice::from_ref(&entry))?;
    observer::notify(ctx, kind, entry.clone())?;
    Ok(entry)
}

pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let ctor = constructor(ctx, "PerformanceMark", 1, initialize)?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    let base = global(ctx, "PerformanceEntry")?;
    let parent = ctx.member_get(&base, "prototype")?;
    collections::reflect(ctx, "setPrototypeOf", &[proto.clone(), parent])?;
    collections::reflect(ctx, "setPrototypeOf", &[ctor.clone(), base])?;
    ctx.set_realm_value_for_host(g, "performance.markPrototype", proto);
    hidden(ctx, g, "PerformanceMark", ctor)
}
