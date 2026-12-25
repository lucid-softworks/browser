//! Performance and navigation timing are bound after a prepared realm
//! receives the actual document, so warmup time never enters page timings.
use super::*;
use collections::root;
use std::time::Instant;
mod observer;
mod resource;
mod scheduling;
mod user_timing;

const INTERACTIVE: [&str; 3] = [
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
];
const COMPLETE: [&str; 3] = ["domComplete", "loadEventStart", "loadEventEnd"];
const NETWORK: [&str; 7] = [
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "requestStart",
    "responseStart",
];
const GETTERS: &[(&str, usize)] = &[
    ("getEntries", 0),
    ("getEntriesByType", 1),
    ("getEntriesByName", 2),
];

fn prototype(ctx: &mut Ctx, name: &str) -> Js {
    let ctor = global(ctx, name)?;
    ctx.member_get(&ctor, "prototype")
}
fn construct(ctx: &mut Ctx, name: &str) -> Js {
    let p = prototype(ctx, name)?;
    Ok(ctx.new_object_with_proto(&p))
}
fn entries(ctx: &mut Ctx, list: &Value, op: &str, args: &[Value]) -> Js {
    let mut out = vec![];
    for e in items(ctx, list)? {
        let filter = if op == "getEntriesByName" {
            let name = ctx.member_get(&e, "name")?;
            if !ctx.values_strict_equal(&name, arg(args, 0)) {
                continue;
            }
            let ty = arg(args, 1);
            ty.boolean_value(ctx).then_some(ty)
        } else if op == "getEntriesByType" {
            Some(arg(args, 0))
        } else {
            None
        };
        if let Some(ty) = filter {
            let actual = ctx.member_get(&e, "entryType")?;
            if !ctx.values_strict_equal(ty, &actual) {
                continue;
            }
        }
        out.push((number(ctx, &e, "startTime")?, e));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(ctx.make_array(out.into_iter().map(|(_, e)| e).collect()))
}
fn serialize(ctx: &mut Ctx, obj: Value, numbers: bool) -> Js {
    let out = Value::Obj(ctx.new_object());
    let keys = collections::reflect(ctx, "ownKeys", std::slice::from_ref(&obj))?;
    for k in items(ctx, &keys)? {
        let Value::Str(k) = k else { continue };
        let v = ctx.member_get(&obj, &k)?;
        if !v.is_callable() && (!numbers || matches!(v, Num(_))) {
            ctx.member_set(&out, &k, v)?;
        }
    }
    Ok(out)
}
fn json(ctx: &mut Ctx, obj: &Value, numbers: bool) -> Js<()> {
    let f = ctx.new_native_fn(
        "toJSON",
        0,
        Rc::new(move |ctx, obj, _| serialize(ctx, obj, numbers)),
    );
    ctx.member_set(obj, "toJSON", f)
}
fn fields<'a>(
    ctx: &mut Ctx,
    obj: &Value,
    keys: impl IntoIterator<Item = &'a str>,
    n: f64,
) -> Js<()> {
    for key in keys {
        ctx.member_set(obj, key, Num(n))?;
    }
    Ok(())
}
fn common(ctx: &mut Ctx, obj: &Value, name: Value, kind: &str, initiator: Value) -> Js<()> {
    let timing = ctx.make_array(vec![]);
    for (k, v) in [
        ("name", name),
        ("entryType", Value::str(kind)),
        ("initiatorType", initiator),
        ("nextHopProtocol", Value::str("http/1.1")),
        ("responseStatus", Num(200.)),
        ("serverTiming", timing),
    ] {
        ctx.member_set(obj, k, v)?;
    }
    fields(
        ctx,
        obj,
        [
            "duration",
            "workerStart",
            "transferSize",
            "encodedBodySize",
            "decodedBodySize",
        ],
        0.,
    )?;
    json(ctx, obj, false)
}
fn navigation(ctx: &mut Ctx, perf: &Value, origin: f64, href: &str) -> Js<()> {
    let g = ctx.global_this();
    let https = href.starts_with("https:");
    let ty = match global(ctx, "__navType")? {
        Value::Str(v) if !v.is_empty() => v.to_string(),
        _ => "navigate".into(),
    };
    let n = match ty.as_str() {
        "reload" => 1.,
        "back_forward" => 2.,
        _ => 0.,
    };
    let redirects = global(ctx, "__redirectCount")?
        .as_num_opt()
        .unwrap_or_default()
        .trunc();
    let unloaded = n != 0. || matches!(global(ctx, "__hadPreviousDoc")?, Bool(true));
    let nav = construct(ctx, "PerformanceNavigation")?;
    ctx.member_set(&nav, "type", Num(n))?;
    ctx.member_set(&nav, "redirectCount", Num(redirects))?;
    json(ctx, &nav, true)?;
    ctx.member_set(perf, "navigation", nav)?;

    let timing = Value::Obj(ctx.new_object());
    fields(ctx, &timing, NETWORK, origin)?;
    fields(
        ctx,
        &timing,
        ["navigationStart", "domLoading", "responseEnd"],
        origin,
    )?;
    fields(ctx, &timing, INTERACTIVE.into_iter().chain(COMPLETE), 0.)?;
    fields(
        ctx,
        &timing,
        ["secureConnectionStart"],
        if https { origin } else { 0. },
    )?;
    fields(
        ctx,
        &timing,
        ["unloadEventStart", "unloadEventEnd"],
        if unloaded { origin } else { 0. },
    )?;
    fields(
        ctx,
        &timing,
        ["redirectStart", "redirectEnd"],
        if redirects > 0. { origin } else { 0. },
    )?;
    json(ctx, &timing, true)?;
    ctx.member_set(perf, "timing", timing)?;

    // Preserve the loader's synthetic phase offsets until detailed network
    // timings are supplied, including same-origin redirect and TLS phases.
    let entry = construct(ctx, "PerformanceNavigationTiming")?;
    common(
        ctx,
        &entry,
        Value::str(href),
        "navigation",
        Value::str("navigation"),
    )?;
    ctx.member_set(&entry, "type", Value::str(ty))?;
    let offset = if redirects > 0. { 0.2 } else { 0. };
    for (key, value) in [
        ("startTime", 0.),
        ("redirectCount", redirects),
        ("redirectStart", offset / 2.),
        ("redirectEnd", offset),
        (
            "secureConnectionStart",
            if https { offset + 0.15 } else { 0. },
        ),
        ("responseStart", offset + 0.3),
        ("responseEnd", offset + 0.4),
        ("unloadEventStart", if unloaded { 0.001 } else { 0. }),
        ("unloadEventEnd", if unloaded { 0.002 } else { 0. }),
    ] {
        ctx.member_set(&entry, key, Num(value))?;
    }
    fields(
        ctx,
        &entry,
        [
            "fetchStart",
            "domainLookupStart",
            "domainLookupEnd",
            "connectStart",
        ],
        offset + 0.1,
    )?;
    fields(ctx, &entry, ["connectEnd", "requestStart"], offset + 0.2)?;
    fields(ctx, &entry, INTERACTIVE.into_iter().chain(COMPLETE), 0.)?;
    ctx.member_set(&g, "__navEntry", entry.clone())?;
    let list = ctx.make_array(vec![entry]);
    ctx.member_set(&g, "__resourceEntries", list)
}
fn finalize(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let perf = root(ctx, "performance.instance");
    let t = invoke(ctx, &perf, "now", &[])
        .ok()
        .and_then(|v| v.as_num_opt())
        .unwrap_or_default();
    let entry = global(ctx, "__navEntry")?;
    let timing = ctx.member_get(&perf, "timing")?;
    let origin = number(ctx, &perf, "__origin")?;
    let interactive = matches!(arg(args,0),Value::Str(s) if &**s=="interactive");
    let keys = if interactive { INTERACTIVE } else { COMPLETE };
    fields(ctx, &entry, keys, t)?;
    fields(ctx, &timing, keys, t + origin)?;
    if interactive {
        let mut body = global(ctx, "__responseBodySize")?
            .as_num_opt()
            .unwrap_or_default();
        if body == 0. {
            let doc = global(ctx, "document")?;
            let el = ctx.member_get(&doc, "documentElement")?;
            if el.boolean_value(ctx) {
                if let Ok(Value::Str(s)) = ctx.member_get(&el, "outerHTML") {
                    body = primitives::decode_lumen_string(&s).encode_utf16().count() as f64;
                }
            }
        }
        fields(ctx, &entry, ["encodedBodySize", "decodedBodySize"], body)?;
        ctx.member_set(&entry, "transferSize", Num(body + 300.))?;
    } else {
        ctx.member_set(&entry, "duration", Num(t))?;
        observer::notify(ctx, "navigation", entry)?;
    }
    Ok(Undefined)
}
fn check(ctx: &mut Ctx, obj: &Value) -> Js<()> {
    if ctx.has_own_value(obj, &Value::str("__origin"))? {
        Ok(())
    } else {
        Err(ctx.make_error("TypeError", "Illegal invocation"))
    }
}
fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    match op {
        "mark" | "measure" => {
            check(ctx, &obj)?;
            user_timing::record(ctx, op, args)
        }
        "clearResourceTimings" | "clearMarks" | "clearMeasures" => {
            check(ctx, &obj)?;
            let kind = match op {
                "clearMarks" => "mark",
                "clearMeasures" => "measure",
                _ => "resource",
            };
            let name = if kind != "resource" && !matches!(arg(args, 0), Undefined) {
                Some(Value::str(ctx.coerce_string(arg(args, 0))?))
            } else {
                None
            };
            let old = global(ctx, "__resourceEntries")?;
            let mut keep = vec![];
            for entry in items(ctx, &old)? {
                if matches!(ctx.member_get(&entry,"entryType")?,Value::Str(t) if &*t == kind) {
                    let actual = ctx.member_get(&entry, "name")?;
                    if name
                        .as_ref()
                        .is_none_or(|n| ctx.values_strict_equal(n, &actual))
                    {
                        continue;
                    }
                }
                keep.push(entry);
            }
            let list = ctx.make_array(keep);
            ctx.member_set(&ctx.global_this(), "__resourceEntries", list)?;
            Ok(Undefined)
        }
        "toJSON" => {
            let origin = ctx.member_get(&obj, "__origin")?;
            let timing = ctx.member_get(&obj, "timing")?;
            let nav = ctx.member_get(&obj, "navigation")?;
            object(
                ctx,
                &[
                    ("timeOrigin", origin),
                    ("timing", timing),
                    ("navigation", nav),
                ],
            )
        }
        _ => {
            let list = global(ctx, "__resourceEntries")?;
            entries(ctx, &list, op, args)
        }
    }
}
fn clock_now(ctx: &mut Ctx, obj: &Value) -> Js {
    let last = number(ctx, obj, "__last")?;
    let now = (host_state(ctx).clock_origin.get().elapsed().as_secs_f64() * 10000.).floor() / 10.;
    let t = Num(now.max(last));
    ctx.member_set(obj, "__last", t.clone())?;
    Ok(t)
}

fn install_clock(ctx: &mut Ctx, g: &Value) -> Js {
    let p = prototype(ctx, "Performance")?;

    let now = ctx.new_native_fn(
        "now",
        0,
        Rc::new(move |ctx, obj, _| {
            check(ctx, &obj)?;
            clock_now(ctx, &obj)
        }),
    );
    ctx.member_set(&p, "now", now)?;
    let get = ctx.new_native_fn(
        "get timeOrigin",
        0,
        Rc::new(|ctx, obj, _| {
            check(ctx, &obj)?;
            ctx.member_get(&obj, "__origin")
        }),
    );
    ctx.define_accessor_value(&p, "timeOrigin", Some(get), None, true);
    methods(ctx, &p, GETTERS, operation)?;
    methods(
        ctx,
        &p,
        &[
            ("mark", 1),
            ("measure", 1),
            ("clearMeasures", 0),
            ("clearMarks", 0),
            ("clearResourceTimings", 0),
            ("toJSON", 0),
        ],
        operation,
    )?;
    noop(ctx, &p, "setResourceTimingBufferSize")?;
    let perf = ctx.new_object_with_proto(&p);
    ctx.set_realm_value_for_host(g, "performance.instance", perf.clone());
    let get = ctx.new_native_fn(
        "get performance",
        0,
        Rc::new(|ctx, _, _| {
            Ok(ctx
                .realm_value_for_host(&ctx.global_this(), "performance.override")
                .filter(|v| !matches!(v, Undefined))
                .unwrap_or_else(|| root(ctx, "performance.instance")))
        }),
    );
    let set = ctx.new_native_fn(
        "set performance",
        1,
        Rc::new(|ctx, _, args| {
            ctx.set_realm_value_for_host(
                &ctx.global_this(),
                "performance.override",
                arg(args, 0).clone(),
            );
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(g, "performance", Some(get), Some(set), true);
    events::handlers::target(ctx, &perf)?;
    Ok(perf)
}
pub(crate) fn bind_page(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let loc = global(ctx, "location")?;
    let href = field(ctx, &loc, "href")?;
    let scheme = field(ctx, &loc, "protocol")?;
    let hostname = field(ctx, &loc, "hostname")?;
    let secure = matches!(&*scheme, "https:" | "wss:" | "file:")
        || &*scheme == "http:" && matches!(&*hostname, "localhost" | "127.0.0.1" | "[::1]");
    hidden(ctx, &g, "isSecureContext", Bool(secure))?;
    hidden(
        ctx,
        &g,
        "crossOriginIsolated",
        Bool(cross_origin_isolated()),
    )?;
    host_state(ctx).clock_origin.set(Instant::now());
    let perf = root(ctx, "performance.instance");
    let date = global(ctx, "Date")?;
    let origin = invoke(ctx, &date, "now", &[])?
        .as_num_opt()
        .unwrap_or_default();
    ctx.member_set(&perf, "__origin", Num(origin))?;
    ctx.member_set(&perf, "__last", Num(0.))?;
    navigation(ctx, &perf, origin, &href)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    for (k, p) in [
        ("Performance", Some("EventTarget")),
        ("PerformanceNavigation", None),
        ("PerformanceEntry", None),
        ("PerformanceMeasure", Some("PerformanceEntry")),
        ("PerformanceResourceTiming", Some("PerformanceEntry")),
        (
            "PerformanceNavigationTiming",
            Some("PerformanceResourceTiming"),
        ),
    ] {
        api.install(ctx, k, p, false)?;
    }
    let ctor = global(ctx, "PerformanceNavigation")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    for (k, n) in [
        ("TYPE_NAVIGATE", 0.),
        ("TYPE_RELOAD", 1.),
        ("TYPE_BACK_FORWARD", 2.),
        ("TYPE_RESERVED", 255.),
    ] {
        ctx.member_set(&ctor, k, Num(n))?;
        ctx.member_set(&proto, k, Num(n))?;
    }
    user_timing::install(ctx, &g)?;
    let perf = install_clock(ctx, &g)?;
    let memory = object(
        ctx,
        &[
            ("usedJSHeapSize", Num(0.)),
            ("totalJSHeapSize", Num(0.)),
            ("jsHeapSizeLimit", Num(0.)),
        ],
    )?;
    ctx.member_set(&perf, "memory", memory)?;

    let f = ctx.new_native_fn("__finalizeNavTiming", 1, Rc::new(finalize));
    ctx.member_set(&g, "__finalizeNavTiming", f)?;
    observer::install(ctx, &g)?;
    resource::install(ctx, &g)?;
    scheduling::install(ctx, &g)
}
