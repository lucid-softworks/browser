//! Web Animations lifecycle, keyframe sampling and view-transition promises.
use super::*;
use collections::root;

fn frames(ctx: &mut Ctx, input: &Value) -> Js {
    if ctx.is_array_value(input)? {
        let obj = global(ctx, "Object")?;
        let mut out = vec![];
        for item in items(ctx, input)? {
            let copy = object(ctx, &[])?;
            out.push(invoke(ctx, &obj, "assign", &[copy, item])?);
        }
        return Ok(ctx.make_array(out));
    }
    if input.as_obj().is_none() {
        return Ok(ctx.make_array(vec![]));
    }
    let a = object(ctx, &[])?;
    let b = object(ctx, &[])?;
    for k in keys(ctx, input)? {
        let v = ctx.member_get(input, &k)?;
        let (from, to) = if ctx.is_array_value(&v)? {
            let last = (number(ctx, &v, "length")? as usize).saturating_sub(1);
            (
                ctx.member_get(&v, "0")?,
                ctx.member_get(&v, &last.to_string())?,
            )
        } else {
            (v.clone(), v)
        };
        ctx.member_set(&a, &k, from)?;
        ctx.member_set(&b, &k, to)?;
    }
    Ok(ctx.make_array(vec![a, b]))
}
fn timing(ctx: &mut Ctx, effect: Value, op: &str, _: &[Value]) -> Js {
    if op == "getKeyframes" {
        let list = ctx.member_get(&effect, "__frames")?;
        return frames(ctx, &list);
    }
    let mut options = vec![];
    for key in ["delay", "duration", "easing", "fill"] {
        options.push((key, ctx.member_get(&effect, key)?));
    }
    options.push(("iterations", Num(1.)));
    if op == "getComputedTiming" {
        let anim = ctx.member_get(&effect, "__animation")?;
        let progress = progress(ctx, &anim, &effect)?;
        options.push(("progress", Num(progress.clamp(0., 1.))));
    }
    object(ctx, &options)
}
fn progress(ctx: &mut Ctx, anim: &Value, effect: &Value) -> Js<f64> {
    let dur = number(ctx, effect, "duration")?;
    if dur == 0. {
        return Ok(1.);
    }
    Ok((number(ctx, anim, "__time")? - number(ctx, effect, "delay")?) / dur)
}
fn ease(easing: &str, p: f64) -> f64 {
    match easing {
        "steps(1, start)" => 1.,
        "steps(1, end)" => 0.,
        _ => {
            if (p - 0.5).abs() < 0.0001 {
                if let Some(s) = easing
                    .strip_prefix("cubic-bezier(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let coords = s
                        .split(',')
                        .map(|s| s.trim().parse::<f64>())
                        .collect::<Result<Vec<_>, _>>();
                    if let Ok(coords) = coords {
                        if let [0., a, 1., b] = coords.as_slice() {
                            return 0.375 * (a + b) + 0.125;
                        }
                    }
                }
            }
            p
        }
    }
}
fn dimension(s: &str) -> Option<(f64, &str)> {
    let s = s.trim();
    let n = s.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    Some((n.parse().ok()?, &s[n.len()..]))
}
/// Keep transition samples out of the author's inline declaration block.
fn sample_transition(ctx: &mut Ctx, el: &Value, name: &str, value: Option<String>) -> Js<()> {
    let raw = ctx.member_get(el, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(());
    };
    let state = host_state(ctx);
    let mut doc = state.doc.borrow_mut();
    let samples = std::sync::Arc::make_mut(&mut doc.transition_samples);
    if let Some(value) = value {
        samples
            .entry(id)
            .or_default()
            .insert(name.to_owned(), value);
    } else if let Some(values) = samples.get_mut(&id) {
        values.shift_remove(name);
        if values.is_empty() {
            samples.shift_remove(&id);
        }
    }
    state.bump_dom_version();
    Ok(())
}

pub(super) fn start_transition(
    ctx: &mut Ctx,
    id: Value,
    name: &str,
    from: &str,
    to: &str,
    (duration, delay, easing, allow_discrete): (f64, f64, String, bool),
) -> Js<()> {
    if !allow_discrete && style::interpolate_css(name, from, to, 0., 16.).is_none() {
        return Ok(());
    }
    let target = wrappers::wrap(ctx, Undefined, &[id, Undefined])?;
    if !flag(ctx, &target, "isConnected")? {
        return Ok(());
    }
    let active = root(ctx, "animation.active");
    for old in items(ctx, &active)? {
        if field(ctx, &old, "transitionProperty")?.as_ref() == name {
            let effect = ctx.member_get(&old, "effect")?;
            let el = ctx.member_get(&effect, "target")?;
            if ctx.values_strict_equal(&el, &target) {
                control(ctx, old, "cancel", &[])?;
            }
        }
    }
    let a = object(ctx, &[(name, Value::str(from))])?;
    let b = object(ctx, &[(name, Value::str(to))])?;
    let frames = ctx.make_array(vec![a, b]);
    let opts = object(
        ctx,
        &[
            ("duration", Num(duration)),
            ("delay", Num(delay)),
            ("easing", Value::str(easing)),
        ],
    )?;
    let anim = create_animation(ctx, target, &[frames, opts], Some(name))?;
    apply(ctx, &anim)
}

// Keep a single pending frame per transition. A seek replaces the local time,
// and pause leaves that value in the cascade until play resumes.
fn queue_transition_frame(ctx: &mut Ctx, anim: &Value) -> Js<()> {
    if flag(ctx, anim, "__framePending")? {
        return Ok(());
    }
    hidden(ctx, anim, "__framePending", Bool(true))?;
    let now = timers::timeline_ms(ctx);
    let callback = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, anim, _| {
            hidden(ctx, &anim, "__framePending", Bool(false))?;
            if field(ctx, &anim, "playState")?.as_ref() != "running" {
                return Ok(Undefined);
            }
            let time = number(ctx, &anim, "__time")?
                + (timers::timeline_ms(ctx) - now).max(0.) * number(ctx, &anim, "playbackRate")?;
            if time >= number(ctx, &anim, "__end")? {
                return control(ctx, anim, "finish", &[]);
            }
            ctx.member_set(&anim, "currentTime", Num(time))?;
            queue_transition_frame(ctx, &anim)?;
            Ok(Undefined)
        }),
    );
    let callback = bind(ctx, callback, std::slice::from_ref(anim))?;
    call(ctx, "requestAnimationFrame", &[callback])?;
    Ok(())
}

fn apply(ctx: &mut Ctx, anim: &Value) -> Js<()> {
    let effect = ctx.member_get(anim, "effect")?;
    let el = ctx.member_get(&effect, "target")?;
    let list = ctx.member_get(&effect, "__frames")?;
    let n = number(ctx, &list, "length")? as usize;
    if n == 0 || !el.boolean_value(ctx) {
        return Ok(());
    }
    let style = ctx.member_get(&el, "style")?;
    if !style.boolean_value(ctx) {
        return Ok(());
    }
    let mut a = ctx.member_get(&list, "0")?;
    let mut b = ctx.member_get(&list, &(n - 1).to_string())?;
    if n == 1 {
        if matches!(ctx.member_get(&a, "offset")?, Num(0.)) {
            b = object(ctx, &[])?;
        } else {
            a = object(ctx, &[])?;
        }
    }
    let transition = matches!(ctx.member_get(anim, "transitionProperty")?, Value::Str(_));
    let p = if transition {
        style::animation_ease(
            progress(ctx, anim, &effect)?.clamp(0., 1.) as f32,
            &field(ctx, &effect, "easing")?,
        ) as f64
    } else {
        ease(
            &field(ctx, &effect, "easing")?,
            progress(ctx, anim, &effect)?,
        )
    };
    let mut props = indexmap::IndexSet::new();
    props.extend(keys(ctx, &a)?);
    props.extend(keys(ctx, &b)?);
    for k in props {
        if matches!(k.as_str(), "offset" | "easing" | "composite") {
            continue;
        }
        let property = crate::computed::kebab(&k);
        if !transition
            && matches!(
                property.as_str(),
                "grid-template-columns" | "grid-template-rows" | "fit-tolerance"
            )
        {
            let raw = ctx.member_get(&el, "__node")?;
            let Some(id) = wrappers::node_id(ctx, &raw) else {
                continue;
            };
            let endpoint = |ctx: &mut Ctx, frame: &Value| -> Js<Option<String>> {
                match ctx.member_get(frame, &k)? {
                    Null | Undefined => Ok(None),
                    v => Ok(Some(ctx.coerce_string(&v)?.to_string())),
                }
            };
            let endpoints = [endpoint(ctx, &a)?, endpoint(ctx, &b)?];
            let additive = |ctx: &mut Ctx, frame: &Value| -> Js<bool> {
                Ok(matches!(
                    field(ctx, frame, "composite")?.as_ref(),
                    "add" | "accumulate"
                ))
            };
            let additive = [additive(ctx, &a)?, additive(ctx, &b)?];
            let cancelled = matches!(ctx.member_get(anim, "__time")?, Null);
            let state = host_state(ctx);
            let mut doc = state.doc.borrow_mut();
            let samples = std::sync::Arc::make_mut(&mut doc.keyframe_samples);
            if cancelled {
                if let Some(values) = samples.get_mut(&id) {
                    values.shift_remove(&property);
                }
            } else {
                samples.entry(id).or_default().insert(
                    property,
                    dom::KeyframeSample {
                        endpoints,
                        additive,
                        progress: p as f32,
                    },
                );
            }
            state.bump_dom_version();
            continue;
        }
        let endpoint = |ctx: &mut Ctx, frame: &Value| -> Js {
            match ctx.member_get(frame, &k)? {
                Null | Undefined => ctx.member_get(&style, &k),
                v => Ok(v),
            }
        };
        let from = endpoint(ctx, &a)?;
        let to = endpoint(ctx, &b)?;
        let av = ctx.coerce_string(&from)?;
        let bv = ctx.coerce_string(&to)?;
        if matches!(k.as_str(), "line-height" | "lineHeight") {
            let raw = ctx.member_get(&el, "__node")?;
            if let Some(id) = wrappers::node_id(ctx, &raw) {
                let state = host_state(ctx);
                let (font_size, underlying) =
                    crate::style_query::with_computed_style(&state, id, |s| {
                        s.map(|cs| (cs.font_size, cs.animation_line_height()))
                            .unwrap_or((16., "normal".into()))
                    });
                let resolve = |v: &str| match v {
                    "" => underlying.clone(),
                    "initial" => "normal".into(),
                    "inherit" | "unset" => {
                        let parent = state.doc.borrow().get(id).parent;
                        parent
                            .and_then(|p| {
                                crate::style_query::with_computed_style(&state, p, |s| {
                                    s.map(style::ComputedStyle::animation_line_height)
                                })
                            })
                            .unwrap_or_else(|| "normal".into())
                    }
                    _ => v.to_owned(),
                };
                let value = style::interpolate_css(
                    "line-height",
                    &resolve(&av),
                    &resolve(&bv),
                    p as f32,
                    font_size,
                );
                if transition {
                    let done = flag(ctx, anim, "__done")?;
                    sample_transition(ctx, &el, "line-height", if done { None } else { value })?;
                } else if let Some(v) = value {
                    ctx.member_set(&style, &k, Value::str(v))?;
                }
                continue;
            }
        }
        if transition {
            let value = if flag(ctx, anim, "__done")? {
                None
            } else {
                style::interpolate_css(&k, &av, &bv, p as f32, 16.).or_else(|| {
                    Some(if p < 0.5 {
                        av.to_string()
                    } else {
                        bv.to_string()
                    })
                })
            };
            sample_transition(ctx, &el, &k, value)?;
            continue;
        }
        if k == "visibility" {
            if let Some(value) = style::interpolate_css(&k, &av, &bv, p as f32, 16.) {
                ctx.member_set(&style, &k, Value::str(value))?;
                continue;
            }
        }
        let value = match (dimension(&av), dimension(&bv)) {
            (Some((x, unit)), Some((y, u))) if unit == u => {
                Value::str(format!("{}{unit}", x + (y - x) * p))
            }
            _ if p < 0.5 => from,
            _ => to,
        };
        let _ = ctx.member_set(&style, &k, value);
    }
    Ok(())
}
fn control(ctx: &mut Ctx, anim: Value, op: &str, _: &[Value]) -> Js {
    let state = match op {
        "play" => "running",
        "pause" => "paused",
        "finish" => "finished",
        _ => "idle",
    };
    let complete = matches!(op, "finish" | "cancel");
    if complete {
        if flag(ctx, &anim, "__done")? {
            return Ok(Undefined);
        }
        hidden(ctx, &anim, "__done", Bool(true))?;
    }
    ctx.member_set(&anim, "playState", Value::str(state))?;
    if op == "play" && matches!(ctx.member_get(&anim, "transitionProperty")?, Value::Str(_)) {
        queue_transition_frame(ctx, &anim)?;
    }
    if complete {
        let t = if op == "finish" {
            ctx.member_get(&anim, "__end")?
        } else {
            Null
        };
        ctx.member_set(&anim, "currentTime", t)?;
        invoke(ctx, &anim, "__resolve", std::slice::from_ref(&anim))?;
        let ev = event(ctx, "Event", op, &[])?;
        invoke(ctx, &anim, "dispatchEvent", &[ev])?;
        let list = root(ctx, "animation.active");
        let i = invoke(ctx, &list, "indexOf", &[anim])?;
        if i.as_num_opt().is_some_and(|n| n >= 0.) {
            invoke(ctx, &list, "splice", &[i, Num(1.)])?;
        }
    }
    Ok(Undefined)
}
fn animate(ctx: &mut Ctx, target: Value, args: &[Value]) -> Js {
    create_animation(ctx, target, args, None)
}
fn create_animation(ctx: &mut Ctx, target: Value, args: &[Value], property: Option<&str>) -> Js {
    let opts = arg(args, 1);
    let time = |ctx: &mut Ctx, key: &str| -> Js<f64> {
        let n = if opts.as_obj().is_some() {
            number(ctx, opts, key)?
        } else if key == "duration" {
            opts.as_num_opt().unwrap_or_default()
        } else {
            0.
        };
        Ok(if n.is_finite() {
            if key == "delay" {
                n
            } else {
                n.max(0.)
            }
        } else {
            0.
        })
    };
    let dur = time(ctx, "duration")?;
    let delay = time(ctx, "delay")?;
    let effect = instance(ctx, "KeyframeEffect")?;
    let anim = instance(ctx, "Animation")?;
    let list = frames(ctx, arg(args, 0))?;
    hidden(ctx, &effect, "__frames", list)?;
    hidden(ctx, &effect, "__animation", anim.clone())?;
    ctx.member_set(&effect, "target", target)?;
    hidden(ctx, &effect, "duration", Num(dur))?;
    hidden(ctx, &effect, "delay", Num(delay))?;
    for (k, default) in [("easing", "linear"), ("fill", "auto")] {
        let v = if opts.as_obj().is_some() {
            ctx.member_get(opts, k)?
        } else {
            Undefined
        };
        let value = if v.boolean_value(ctx) {
            v
        } else {
            Value::str(default)
        };
        hidden(ctx, &effect, k, value)?;
    }
    methods(
        ctx,
        &effect,
        &[
            ("getKeyframes", 0),
            ("getTiming", 0),
            ("getComputedTiming", 0),
        ],
        timing,
    )?;
    events::handlers::target(ctx, &anim)?;
    let done = deferred(ctx)?;
    let end = Num(dur + delay);
    hidden(ctx, &anim, "__end", end.clone())?;
    hidden(ctx, &anim, "__time", Num(0.))?;
    hidden(ctx, &anim, "__resolve", done.resolve)?;
    let ready = promise(ctx, Ok(anim.clone()))?;
    for (k, v) in [
        ("playState", Value::str("running")),
        ("startTime", Null),
        ("playbackRate", Num(1.)),
        ("id", Value::str("")),
        ("timeline", Null),
        ("pending", Bool(false)),
        ("onfinish", Null),
        ("oncancel", Null),
        ("effect", effect),
        ("finished", done.promise),
        ("ready", ready),
    ] {
        ctx.member_set(&anim, k, v)?;
    }
    let get = ctx.new_native_fn(
        "get currentTime",
        0,
        Rc::new(|ctx, obj, _| ctx.member_get(&obj, "__time")),
    );
    let set = ctx.new_native_fn(
        "set currentTime",
        1,
        Rc::new(|ctx, obj, args| {
            let v = match arg(args, 0) {
                Null | Undefined => Null,
                v => Num(ctx.coerce_number(v)?),
            };
            ctx.member_set(&obj, "__time", v)?;
            apply(ctx, &obj)?;
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(&anim, "currentTime", Some(get), Some(set), true);
    methods(
        ctx,
        &anim,
        &[("play", 0), ("pause", 0), ("finish", 0), ("cancel", 0)],
        control,
    )?;
    noop(
        ctx,
        &anim,
        "reverse updatePlaybackRate commitStyles persist",
    )?;
    let list = root(ctx, "animation.active");
    invoke(ctx, &list, "push", std::slice::from_ref(&anim))?;
    if let Some(name) = property {
        hidden(ctx, &anim, "transitionProperty", Value::str(name))?;
        queue_transition_frame(ctx, &anim)?;
        return Ok(anim);
    }
    let f = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, anim, _| {
            if field(ctx, &anim, "playState")?.as_ref() == "running" {
                control(ctx, anim, "finish", &[])
            } else {
                Ok(Undefined)
            }
        }),
    );
    let f = bind(ctx, f, std::slice::from_ref(&anim))?;
    call(ctx, "setTimeout", &[f, end])?;
    Ok(anim)
}
fn transition(ctx: &mut Ctx, doc: Value, args: &[Value]) -> Js {
    let skipped = deferred(ctx)?;
    let p = promise(ctx, Ok(Undefined))?;
    let cb = arg(args, 0);
    let update = invoke(
        ctx,
        &p,
        "then",
        if cb.is_callable() {
            std::slice::from_ref(cb)
        } else {
            &[]
        },
    )?;
    let noop = root(ctx, "window.noop");
    let updated = invoke(ctx, &update, "then", std::slice::from_ref(&noop))?;
    let promises = ctx.make_array(vec![updated, skipped.promise]);
    let ctor = global(ctx, "Promise")?;
    let ready = invoke(ctx, &ctor, "race", &[promises])?;
    invoke(ctx, &ready, "catch", &[noop])?;
    let skip = ctx.new_native_fn(
        "skipTransition",
        0,
        Rc::new(|ctx, reject, _| {
            let err = exception(ctx, "AbortError", "View transition skipped.");
            ctx.invoke(reject, Undefined, &[err])
        }),
    );
    let skip = bind(ctx, skip, &[skipped.reject])?;
    let frame = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, _, _| {
            let finish = deferred(ctx)?;
            let f = ctx.new_native_fn(
                "",
                0,
                Rc::new(|ctx, resolve, _| ctx.invoke(resolve, Undefined, &[])),
            );
            let f = bind(ctx, f, &[finish.resolve])?;
            call(ctx, "requestAnimationFrame", &[f])?;
            Ok(finish.promise)
        }),
    );
    let finished = invoke(ctx, &update, "then", &[frame])?;
    let set = global(ctx, "Set")?;
    let types = ctx.construct_value(set, &[])?;
    let obj = object(
        ctx,
        &[
            ("ready", ready),
            ("finished", finished.clone()),
            ("updateCallbackDone", update),
            ("types", types),
            ("skipTransition", skip),
        ],
    )?;
    ctx.member_set(&doc, "__activeViewTransition", obj.clone())?;
    let cleanup = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, doc, args| {
            let current = ctx.member_get(&doc, "__activeViewTransition")?;
            if ctx.values_strict_equal(&current, arg(args, 0)) {
                ctx.member_set(&doc, "__activeViewTransition", Null)?;
            }
            Ok(Undefined)
        }),
    );
    let f = bind(ctx, cleanup, &[doc, obj.clone()])?;
    invoke(ctx, &finished, "then", &[f])?;
    Ok(obj)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let doc = global(ctx, "document")?;
    let ctor = global(ctx, "Element")?;
    let p = ctx.member_get(&ctor, "prototype")?;
    let list = ctx.make_array(vec![]);
    ctx.set_realm_value_for_host(&g, "animation.active", list);
    for (obj, all) in [(&p, false), (&doc, true)] {
        let f = ctx.new_native_fn(
            "getAnimations",
            0,
            Rc::new(move |ctx, target, _| {
                let mut out = vec![];
                let list = root(ctx, "animation.active");
                for a in items(ctx, &list)? {
                    let effect = ctx.member_get(&a, "effect")?;
                    let el = ctx.member_get(&effect, "target")?;
                    if all || ctx.values_strict_equal(&el, &target) {
                        out.push(a);
                    }
                }
                Ok(ctx.make_array(out))
            }),
        );
        hidden(ctx, obj, "getAnimations", f)?;
    }
    let f = ctx.new_native_fn("animate", 2, Rc::new(animate));
    hidden(ctx, &p, "animate", f)?;
    let f = ctx.new_native_fn("startViewTransition", 1, Rc::new(transition));
    hidden(ctx, &doc, "startViewTransition", f)?;
    editing::install(ctx, &doc)
}
