use super::*;

fn truncate(ctx: &mut Ctx, el: &Value) -> Js {
    let list = ctx.member_get(el, "__history")?;
    let end = number(ctx, el, "__histIndex")? + 1.;
    let next = invoke(ctx, &list, "slice", &[Num(0.), Num(end)])?;
    hidden(ctx, el, "__history", next.clone())?;
    Ok(next)
}

pub(super) fn begin_load(ctx: &mut Ctx, el: &Value) -> Js<f64> {
    let generation = ctx
        .member_get(el, "__frameLoadGeneration")?
        .as_num_opt()
        .unwrap_or_default()
        + 1.;
    hidden(ctx, el, "__frameLoadGeneration", Num(generation))?;
    Ok(generation)
}

pub(super) fn load(ctx: &mut Ctx, el: &Value, nav: &str, sync: bool) -> Js<()> {
    load_inner(ctx, el, nav, sync, true)
}

pub(super) fn load_inner(
    ctx: &mut Ctx,
    el: &Value,
    nav: &str,
    sync: bool,
    allow_lazy: bool,
) -> Js<()> {
    if el.as_obj().is_none() {
        return Ok(());
    }
    let id = ctx.member_get(el, "__node")?;
    let Some(node) = wrappers::node_id(ctx, &id) else {
        return Ok(());
    };
    let srcdoc = attr(ctx, el, "srcdoc")?;
    let mut raw = attr(ctx, el, "src")?;
    if matches!(raw, Null | Undefined) {
        raw = attr(ctx, el, "data")?
    }
    let url = if raw.boolean_value(ctx) {
        let location = global(ctx, "location")?;
        let base = ctx.member_get(&location, "href")?;
        resolve(ctx, &raw, &base).map(Value::str).unwrap_or(raw)
    } else if matches!(srcdoc, Null | Undefined) {
        Value::str("about:blank")
    } else {
        Value::str("")
    };
    let key = match &srcdoc {
        Value::Str(s) => Value::str(format!("srcdoc:{s}")),
        _ => url.clone(),
    };
    let prev = ctx.member_get(el, "__frameLoadedKey")?;
    if nav != "reload" && ctx.values_strict_equal(&key, &prev) {
        observers::cancel_frame(ctx, node)?;
        return Ok(());
    }
    if allow_lazy
        && nav == "navigate"
        && (!matches!(&url, Value::Str(s) if s.as_ref() == "about:blank")
            || !matches!(srcdoc, Null | Undefined))
        && matches!(attr(ctx, el, "loading")?, Value::Str(s) if s.eq_ignore_ascii_case("lazy"))
        && matches!(&host_state(ctx).doc.borrow().get(node).data, dom::NodeData::Element(e) if e.tag == "iframe")
    {
        // Keep the initial empty browsing context accessible and let normal
        // subtree removal discard the pending observation with the frame.
        if !flag(ctx, el, "__history")? {
            proxy::content(ctx, el, "contentWindow")?;
        }
        begin_load(ctx, el)?;
        return observers::defer_frame(ctx, el, node);
    }
    observers::cancel_frame(ctx, node)?;
    hidden(ctx, el, "__frameLoadedKey", key.clone())?;
    hidden(ctx, el, "__cdocWrap", Undefined)?;
    let generation = begin_load(ctx, el)?;
    let initial = !flag(ctx, el, "__history")?;
    if initial {
        let empty = ctx.make_array(vec![]);
        hidden(ctx, el, "__history", empty)?;
        hidden(ctx, el, "__histIndex", Num(-1.))?;
    }
    if !matches!(nav, "back_forward" | "reload") {
        let list = truncate(ctx, el)?;
        let n = invoke(ctx, &list, "push", &[key])?;
        let i = ctx.coerce_number(&n)? - 1.;
        hidden(ctx, el, "__histIndex", Num(i))?;
    }
    let map = global(ctx, "__framesByNode")?;
    let index = ctx.coerce_string(&id)?;
    ctx.member_set(&map, &index, el.clone())?;
    // External navigations initiated by script belong to a later task. Running
    // child scripts here would drain the shared microtask queue before the
    // parent script returns, resuming its async functions in the child realm.
    let remote = matches!(&url, Value::Str(s) if s.starts_with("https:") || s.starts_with("http:"));
    if !sync && remote && matches!(srcdoc, Null | Undefined) {
        // Most initial about:blank documents are never accessed. Defer the
        // realm and its bindings until the proxy needs them or navigation commits.
        if initial || matches!(prev, Undefined) {
            host_state(ctx)
                .pending_blank_frames
                .borrow_mut()
                .insert(node);
        }
        let navigate = ctx.new_native_fn(
            "navigateFrame",
            0,
            Rc::new(move |ctx, el, args| {
                if number(ctx, &el, "__frameLoadGeneration")? == generation
                    && flag(ctx, &el, "isConnected")?
                {
                    commit(ctx, &el, args, generation, true)?;
                }
                Ok(Undefined)
            }),
        );
        let task = bind(
            ctx,
            navigate,
            &[el.clone(), id, url, srcdoc, Value::str(nav)],
        )?;
        crate::timers::queue_task(ctx, task)?;
        return Ok(());
    }
    commit(
        ctx,
        el,
        &[id, url, srcdoc, Value::str(nav)],
        generation,
        sync,
    )
}

fn commit(ctx: &mut Ctx, el: &Value, request: &[Value], generation: f64, sync: bool) -> Js<()> {
    if let Some(id) = wrappers::node_id(ctx, &request[0]) {
        host_state(ctx)
            .pending_blank_frames
            .borrow_mut()
            .remove(&id);
    }
    if flag(ctx, el, "__initialBlank")? {
        hidden(ctx, el, "__initialBlank", Undefined)?;
        hidden(ctx, el, "__cdocWrap", Undefined)?;
        hidden(ctx, el, "__cdoc", Undefined)?;
    }
    let ok = call(ctx, "__iframeLoad", request).is_ok_and(|v| v.boolean_value(ctx));
    if finish_load(ctx, el, generation, ok, sync)? && ok && matches!(request[2], Null | Undefined) {
        let _ = refresh(ctx, el, &request[1], generation);
    }
    Ok(())
}

/// Return false if a newer load superseded this one.
pub(super) fn finish_load(
    ctx: &mut Ctx,
    el: &Value,
    generation: f64,
    ok: bool,
    sync: bool,
) -> Js<bool> {
    if number(ctx, el, "__frameLoadGeneration")? != generation {
        return Ok(false);
    }
    let timer = ctx.member_get(el, "__pendingLoadTimer")?;
    if !matches!(timer, Null | Undefined) {
        call(ctx, "clearTimeout", &[timer])?;
    }
    let fire = ctx.new_native_fn(
        "frameLoad",
        0,
        Rc::new(move |ctx, el, _| {
            if number(ctx, &el, "__frameLoadGeneration")? == generation {
                hidden(ctx, &el, "__pendingLoadTimer", Null)?;
                let ev = event(ctx, "Event", if ok { "load" } else { "error" }, &[])?;
                let _ = invoke(ctx, &el, "dispatchEvent", &[ev]);
            }
            Ok(Undefined)
        }),
    );
    if sync {
        ctx.invoke(fire, el.clone(), &[])?;
    } else {
        let task = bind(ctx, fire, std::slice::from_ref(el))?;
        let timer = call(ctx, "setTimeout", &[task, Num(0.)])?;
        hidden(ctx, el, "__pendingLoadTimer", timer)?;
    }
    Ok(true)
}

fn refresh(ctx: &mut Ctx, el: &Value, url: &Value, generation: f64) -> Js<()> {
    let doc = frame_get(ctx, el, "document")?;
    if doc.as_obj().is_none() {
        return Ok(());
    }
    for meta in by_tag(ctx, &doc, "meta")? {
        let eq = attr(ctx, &meta, "http-equiv")?;
        if !ctx.coerce_string(&eq)?.eq_ignore_ascii_case("refresh") {
            continue;
        }
        let c = attr(ctx, &meta, "content")?;
        let c = ctx.coerce_string(&c)?;
        let Some((seconds, dest)) = c.split_once(';') else {
            break;
        };
        let Some((key, value)) = dest.split_once('=') else {
            break;
        };
        let Ok(delay) = seconds.trim().parse::<f64>() else {
            break;
        };
        if !key.trim().eq_ignore_ascii_case("url") || !delay.is_finite() || delay < 0. {
            break;
        }
        let raw = Value::str(value.trim().trim_matches(['\'', '"']));
        let target = resolve(ctx, &raw, url).map(Value::str).unwrap_or(raw);
        let task = ctx.new_native_fn(
            "refresh",
            0,
            Rc::new(move |ctx, el, args| {
                if number(ctx, &el, "__frameLoadGeneration")? == generation {
                    navigate(ctx, &el, arg(args, 0), "navigate")?;
                }
                Ok(Undefined)
            }),
        );
        let task = bind(ctx, task, &[el.clone(), target])?;
        call(ctx, "setTimeout", &[task, Num(delay * 1000.)])?;
        break;
    }
    Ok(())
}
fn navigate(ctx: &mut Ctx, el: &Value, url: &Value, nav: &str) -> Js<()> {
    invoke(ctx, el, "setAttribute", &[Value::str("src"), url.clone()])?;
    hidden(ctx, el, "__frameLoadedKey", Undefined)?;
    hidden(ctx, el, "__cwinReal", Undefined)?;
    load(ctx, el, nav, false)
}
pub(super) fn assign(ctx: &mut Ctx, el: &Value, v: &Value, window: bool) -> Js {
    let loc = frame_get(ctx, el, "location")?;
    let base = if loc.as_obj().is_some() {
        ctx.member_get(&loc, "href")?
    } else {
        Value::str("about:blank")
    };
    let raw = ctx.coerce_string(v)?;
    let Ok(abs) = resolve(ctx, &Value::str(raw.as_ref()), &base) else {
        let msg =
            format!("Failed to set the 'href' property on 'Location': '{raw}' is not a valid URL.");
        if window {
            let ctor = frame_get(ctx, el, "DOMException")?;
            if ctor.is_callable() {
                return Err(
                    ctx.construct_value(ctor, &[Value::str(&msg), Value::str("SyntaxError")])?
                );
            }
        }
        return Err(exception(ctx, "SyntaxError", &msg));
    };
    navigate(ctx, el, &Value::str(abs), "navigate")?;
    Ok(Undefined)
}
pub(super) fn history(ctx: &mut Ctx, el: &Value) -> Js {
    let obj = object(
        ctx,
        &[("state", Null), ("scrollRestoration", Value::str("auto"))],
    )?;
    let get = ctx.new_native_fn(
        "get length",
        0,
        Rc::new(|ctx, el, _| {
            let list = ctx.member_get(&el, "__history")?;
            ctx.member_get(&list, "length")
        }),
    );
    let get = bind(ctx, get, std::slice::from_ref(el))?;
    ctx.define_accessor_value(&obj, "length", Some(get), None, true);
    for op in ["go", "back", "forward", "pushState", "replaceState"] {
        let f = ctx.new_native_fn(
            op,
            1,
            Rc::new(move |ctx, el, args| {
                let delta = match op {
                    "back" => -1,
                    "forward" => 1,
                    "pushState" => {
                        truncate(ctx, &el)?;
                        return Ok(Undefined);
                    }
                    "replaceState" => return Ok(Undefined),
                    _ => ctx.coerce_number(arg(args, 0))? as i32,
                };
                let list = ctx.member_get(&el, "__history")?;
                let i = number(ctx, &el, "__histIndex")? + f64::from(delta);
                if delta != 0 && i >= 0. && i < number(ctx, &list, "length")? {
                    let target = ctx.member_get(&list, &i.to_string())?;
                    hidden(ctx, &el, "__histIndex", Num(i))?;
                    if !ctx.coerce_string(&target)?.starts_with("srcdoc:") {
                        navigate(ctx, &el, &target, "back_forward")?;
                    }
                }
                Ok(Undefined)
            }),
        );
        let f = bind(ctx, f, std::slice::from_ref(el))?;
        hidden(ctx, &obj, op, f)?;
    }
    Ok(obj)
}
