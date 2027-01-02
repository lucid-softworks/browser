//! Native page bindings for optional, per-browser host services.
use super::*;
pub(crate) mod media;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_WATCH_ID: AtomicU64 = AtomicU64::new(1);

fn page_origin(ctx: &mut Ctx) -> String {
    let url = host_state(ctx).page_url.borrow().clone();
    wurl::Url::parse(&url)
        .map(|u| u.origin())
        .unwrap_or_default()
}
fn map_permission_name(name: &str) -> Option<PermissionKind> {
    match name {
        "geolocation" => Some(PermissionKind::Geolocation),
        "clipboard-read" => Some(PermissionKind::ClipboardRead),
        "clipboard-write" => Some(PermissionKind::ClipboardWrite),
        "idle-detection" => Some(PermissionKind::IdleDetection),
        "camera" => Some(PermissionKind::Camera),
        "microphone" => Some(PermissionKind::Microphone),
        "notifications" => Some(PermissionKind::Notifications),
        _ => None,
    }
}

fn check_permission(ctx: &mut Ctx, kind: PermissionKind, prompt: bool) -> PermissionStatus {
    let origin = page_origin(ctx);
    match host_context::permission_handler() {
        Some(handler) => handler(kind, &origin, prompt),
        None => PermissionStatus::Denied,
    }
}

fn status_str(status: PermissionStatus) -> &'static str {
    match status {
        PermissionStatus::Granted => "granted",
        PermissionStatus::Denied => "denied",
        PermissionStatus::Prompt => "prompt",
    }
}

fn dialog_op(ctx: &mut Ctx, _: Value, name: &'static str, args: &[Value]) -> Js {
    let _host = enter_host(ctx);
    if name == "print" {
        if let Some(handler) = host_context::print_handler() {
            handler();
        }
        return Ok(Undefined);
    }
    let Some(handler) = host_context::dialog_handler() else {
        return Ok(match name {
            "confirm" => Bool(false),
            "prompt" => Null,
            _ => Undefined,
        });
    };
    let msg = if args.is_empty() || matches!(arg(args, 0), Undefined) {
        String::new()
    } else {
        ctx.coerce_string(arg(args, 0))?.to_string()
    };
    match name {
        "alert" => {
            let _ = handler(DialogKind::Alert(msg));
            Ok(Undefined)
        }
        "confirm" => {
            let ans = handler(DialogKind::Confirm(msg));
            Ok(Bool(ans.accept))
        }
        "prompt" => {
            let default_value = if args.len() < 2 || matches!(arg(args, 1), Undefined) {
                String::new()
            } else {
                ctx.coerce_string(arg(args, 1))?.to_string()
            };
            let ans = handler(DialogKind::Prompt {
                message: msg,
                default_value,
            });
            if ans.accept {
                Ok(Value::str(ans.text))
            } else {
                Ok(Null)
            }
        }
        _ => Ok(Undefined),
    }
}

pub(crate) fn fire_beforeunload(ctx: &mut Ctx, is_reload: bool) -> Js<bool> {
    let _host = enter_host(ctx);
    let ev = event(
        ctx,
        "BeforeUnloadEvent",
        "beforeunload",
        &[("bubbles", Bool(false)), ("cancelable", Bool(true))],
    )?;
    let g = ctx.global_this();
    let allowed = invoke(ctx, &g, "dispatchEvent", std::slice::from_ref(&ev))?.boolean_value(ctx);
    let legacy =
        matches!(ctx.member_get(&ev,"returnValue")?,Value::Str(value) if !value.is_empty());
    // Dispatch even on a fresh page. Only sticky activation permits a prompt.
    if (allowed && !legacy) || !navigator::activation(ctx, true)?.boolean_value(ctx) {
        return Ok(true);
    }
    Ok(host_context::dialog_handler()
        .is_none_or(|handler| handler(DialogKind::BeforeUnload { is_reload }).accept))
}
fn install_clipboard_api(ctx: &mut Ctx, nav: &Value) -> Js<()> {
    let clip = ctx.member_get(nav, "clipboard")?;
    if clip.as_obj().is_none() {
        return Ok(());
    }
    let read_text = ctx.new_native_fn(
        "readText",
        0,
        Rc::new(|ctx, _, _| {
            let _host = enter_host(ctx);
            if check_permission(ctx, PermissionKind::ClipboardRead, true)
                != PermissionStatus::Granted
            {
                let err = exception(ctx, "NotAllowedError", "Clipboard permission denied");
                return promise(ctx, Err(err));
            }
            let Some(bridge) = host_context::clipboard_bridge() else {
                let err = exception(ctx, "NotAllowedError", "Clipboard access is unavailable.");
                return promise(ctx, Err(err));
            };
            let text = bridge.read_text().unwrap_or_default();
            promise(ctx, Ok(Value::str(text)))
        }),
    );
    let write_text = ctx.new_native_fn(
        "writeText",
        1,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            if check_permission(ctx, PermissionKind::ClipboardWrite, true)
                != PermissionStatus::Granted
            {
                let err = exception(ctx, "NotAllowedError", "Clipboard permission denied");
                return promise(ctx, Err(err));
            }
            let Some(bridge) = host_context::clipboard_bridge() else {
                let err = exception(ctx, "NotAllowedError", "Clipboard access is unavailable.");
                return promise(ctx, Err(err));
            };
            let text = ctx.coerce_string(arg(args, 0))?;
            bridge.write_text(&text);
            promise(ctx, Ok(Undefined))
        }),
    );
    ctx.member_set(&clip, "readText", read_text)?;
    ctx.member_set(&clip, "writeText", write_text)?;
    Ok(())
}

// Permissions API (navigator.permissions.query)

fn install_permissions_api(ctx: &mut Ctx, nav: &Value) -> Js<()> {
    let perms = Value::Obj(ctx.new_object());
    let query = ctx.new_native_fn(
        "query",
        1,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            let desc = arg(args, 0);
            if desc.as_obj().is_none() {
                let err = ctx.make_error("TypeError", "Expected a PermissionDescriptor object");
                return promise(ctx, Err(err));
            }
            let raw_name = ctx.member_get(desc, "name")?;
            let name = ctx.coerce_string(&raw_name)?;
            let Some(kind) = map_permission_name(&name) else {
                let err =
                    ctx.make_error("TypeError", format!("Unsupported permission name: {name}"));
                return promise(ctx, Err(err));
            };
            let state = status_str(check_permission(ctx, kind, false));
            let obj = object(
                ctx,
                &[
                    ("name", Value::str(&*name)),
                    ("state", Value::str(state)),
                    ("onchange", Null),
                ],
            )?;
            noop(ctx, &obj, "addEventListener removeEventListener")?;
            promise(ctx, Ok(obj))
        }),
    );
    ctx.member_set(&perms, "query", query)?;
    ctx.member_set(nav, "permissions", perms)
}

// Geolocation API (navigator.geolocation)

fn make_geo_error(ctx: &mut Ctx, code: u32, message: &str) -> Js {
    object(
        ctx,
        &[
            ("code", Num(f64::from(code))),
            ("message", Value::str(message)),
            ("PERMISSION_DENIED", Num(1.)),
            ("POSITION_UNAVAILABLE", Num(2.)),
            ("TIMEOUT", Num(3.)),
        ],
    )
}

fn deliver_geolocation(ctx: &mut Ctx, ok_cb: &Value, err_cb: &Value) -> Js<()> {
    let status = check_permission(ctx, PermissionKind::Geolocation, true);
    if status != PermissionStatus::Granted {
        if err_cb.is_callable() {
            let err = make_geo_error(ctx, 1, "User denied Geolocation")?;
            let _ = ctx.invoke(err_cb.clone(), Undefined, &[err]);
        }
        return Ok(());
    }
    let Some(fix) = host_context::geolocation_fix() else {
        if err_cb.is_callable() {
            let err = make_geo_error(ctx, 2, "Geolocation position unavailable")?;
            let _ = ctx.invoke(err_cb.clone(), Undefined, &[err]);
        }
        return Ok(());
    };
    let opt_num = |v: Option<f64>| v.map_or(Null, Num);
    let coords = object(
        ctx,
        &[
            ("latitude", Num(fix.latitude)),
            ("longitude", Num(fix.longitude)),
            ("accuracy", Num(fix.accuracy)),
            ("altitude", opt_num(fix.altitude)),
            ("altitudeAccuracy", opt_num(fix.altitude_accuracy)),
            ("heading", opt_num(fix.heading)),
            ("speed", opt_num(fix.speed)),
        ],
    )?;
    let pos = object(
        ctx,
        &[("coords", coords), ("timestamp", Num(fix.timestamp_ms))],
    )?;
    if ok_cb.is_callable() {
        let _ = ctx.invoke(ok_cb.clone(), Undefined, &[pos]);
    }
    Ok(())
}

fn install_geolocation_api(ctx: &mut Ctx, nav: &Value) -> Js<()> {
    let geo = ctx.member_get(nav, "geolocation")?;
    if geo.as_obj().is_none() {
        return Ok(());
    }
    let pending = Rc::new(RefCell::new(std::collections::HashSet::new()));
    for name in ["getCurrentPosition", "watchPosition"] {
        let watches = pending.clone();
        let request = ctx.new_native_fn(
            name,
            1,
            Rc::new(move |ctx, _, args| {
                let success = arg(args, 0);
                if !success.is_callable() {
                    return Err(ctx.make_error("TypeError", "Expected a success callback"));
                }
                let id = (name == "watchPosition")
                    .then(|| NEXT_WATCH_ID.fetch_add(1, Ordering::Relaxed));
                let queued = watches.clone();
                let task = ctx.new_native_fn(
                    "deliverGeolocation",
                    2,
                    Rc::new(move |ctx, _, callbacks| {
                        let _host = enter_host(ctx);
                        if id.is_none_or(|id| queued.borrow_mut().remove(&id)) {
                            deliver_geolocation(ctx, arg(callbacks, 0), arg(callbacks, 1))?;
                        }
                        Ok(Undefined)
                    }),
                );
                // Keep both callbacks in the traced task queue until delivery.
                let task = bind(
                    ctx,
                    task,
                    &[Undefined, success.clone(), arg(args, 1).clone()],
                )?;
                crate::timers::queue_task(ctx, task)?;
                if let Some(id) = id {
                    watches.borrow_mut().insert(id);
                    return Ok(Num(id as f64));
                }
                Ok(Undefined)
            }),
        );
        ctx.member_set(&geo, name, request)?;
    }
    let clear = ctx.new_native_fn(
        "clearWatch",
        1,
        Rc::new(move |ctx, _, args| {
            let id = ctx.coerce_number(arg(args, 0))? as u64;
            pending.borrow_mut().remove(&id);
            Ok(Undefined)
        }),
    );
    ctx.member_set(&geo, "clearWatch", clear)
}

// Fullscreen API (Element.requestFullscreen, document.exitFullscreen, fullscreenElement)

/// Update the shell synchronously, but deliver DOM events after promise reactions.
/// Recheck the original target at delivery in case it has since been detached.
fn queue_fullscreen_change(ctx: &mut Ctx, target: Option<dom::NodeId>) -> Js<()> {
    let task = ctx.new_native_fn(
        "fullscreenchange",
        0,
        Rc::new(move |ctx, _, _| {
            let target = match target {
                Some(id) if host_state(ctx).doc.borrow().in_document(id) => {
                    creation::document::wrap(ctx, id)?
                }
                _ => global(ctx, "document")?,
            };
            let ev = event(
                ctx,
                "Event",
                "fullscreenchange",
                &[("bubbles", Bool(true)), ("cancelable", Bool(false))],
            )?;
            let _ = invoke(ctx, &target, "dispatchEvent", &[ev]);
            Ok(Undefined)
        }),
    );
    crate::timers::queue_task(ctx, task)
}

/// Release the shell even when the old realm can no longer run script.
pub(crate) fn clear_fullscreen(state: &HostState) -> bool {
    if state.fullscreen_element.take().is_none() {
        return false;
    }
    if let Some(handler) = host_context::fullscreen_handler() {
        handler(false);
    }
    true
}

/// Check after the mutation so replacing children preserves a fullscreen
/// container and any shadow tree that remains attached to it.
pub(crate) fn exit_if_detached(ctx: &mut Ctx, state: &HostState) {
    let Some(target) = state.fullscreen_element.get() else {
        return;
    };
    if state.doc.borrow().in_document(target) {
        return;
    }
    clear_fullscreen(state);
    let _ = queue_fullscreen_change(ctx, None);
}

pub(crate) fn exit_fullscreen(ctx: &mut Ctx) -> Js {
    let _host = enter_host(ctx);
    if clear_fullscreen(&host_state(ctx)) {
        queue_fullscreen_change(ctx, None)?;
    }
    Ok(Undefined)
}

fn install_fullscreen_api(ctx: &mut Ctx) -> Js<()> {
    let el_proto = prototype(ctx, "Element")?;
    let req_fs = ctx.new_native_fn(
        "requestFullscreen",
        0,
        Rc::new(|ctx, this, _| {
            let _host = enter_host(ctx);
            let state = host_state(ctx);
            let connected = nodes::check(ctx, &this).ok().flatten().filter(|&id| {
                let doc = state.doc.borrow();
                id.0 < doc.len()
                    && matches!(doc.get(id).data, dom::NodeData::Element(_))
                    && doc.in_document(id)
            });
            let Some(id) = connected else {
                let err = ctx.make_error("TypeError", "Expected an element in the active document");
                return promise(ctx, Err(err));
            };
            if !navigator::consume_activation(ctx)? {
                let err = ctx.make_error("TypeError", "Fullscreen requires user activation");
                return promise(ctx, Err(err));
            }
            let previous = state.fullscreen_element.replace(Some(id));
            if previous.is_none() {
                if let Some(handler) = host_context::fullscreen_handler() {
                    handler(true);
                }
            }
            if previous != Some(id) {
                queue_fullscreen_change(ctx, Some(id))?;
            }
            promise(ctx, Ok(Undefined))
        }),
    );
    hidden(ctx, &el_proto, "requestFullscreen", req_fs)?;

    let doc = global(ctx, "document")?;
    if doc.as_obj().is_some() {
        let get_el = ctx.new_native_fn(
            "get fullscreenElement",
            0,
            Rc::new(|ctx, _, _| match host_state(ctx).fullscreen_element.get() {
                Some(id) => creation::document::wrap(ctx, id),
                None => Ok(Null),
            }),
        );
        ctx.define_accessor_value(&doc, "fullscreenElement", Some(get_el), None, true);
        let get_enabled = ctx.new_native_fn(
            "get fullscreenEnabled",
            0,
            Rc::new(|_, _, _| Ok(Bool(true))),
        );
        ctx.define_accessor_value(&doc, "fullscreenEnabled", Some(get_enabled), None, true);
        let exit_fs = ctx.new_native_fn(
            "exitFullscreen",
            0,
            Rc::new(|ctx, _, _| {
                exit_fullscreen(ctx)?;
                promise(ctx, Ok(Undefined))
            }),
        );
        ctx.member_set(&doc, "exitFullscreen", exit_fs)?;
    }
    Ok(())
}

fn install_idle(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let idle_ctor = constructor(ctx, "IdleDetector", 0, |ctx, obj, _| {
        let get_user = ctx.new_native_fn(
            "get userState",
            0,
            Rc::new(|ctx, _, _| {
                let _host = enter_host(ctx);
                if check_permission(ctx, PermissionKind::IdleDetection, false)
                    != PermissionStatus::Granted
                {
                    return Ok(Null);
                }
                let (active, _) = host_context::idle_state().unwrap_or_default();
                Ok(Value::str(if active { "active" } else { "idle" }))
            }),
        );
        let get_screen = ctx.new_native_fn(
            "get screenState",
            0,
            Rc::new(|ctx, _, _| {
                let _host = enter_host(ctx);
                if check_permission(ctx, PermissionKind::IdleDetection, false)
                    != PermissionStatus::Granted
                {
                    return Ok(Null);
                }
                let (_, unlocked) = host_context::idle_state().unwrap_or_default();
                Ok(Value::str(if unlocked { "unlocked" } else { "locked" }))
            }),
        );
        ctx.define_accessor_value(obj, "userState", Some(get_user), None, true);
        ctx.define_accessor_value(obj, "screenState", Some(get_screen), None, true);
        let start = ctx.new_native_fn(
            "start",
            0,
            Rc::new(|ctx, _, _| {
                let _host = enter_host(ctx);
                if check_permission(ctx, PermissionKind::IdleDetection, false)
                    != PermissionStatus::Granted
                {
                    let err = exception(ctx, "NotAllowedError", "Idle detection permission denied");
                    return promise(ctx, Err(err));
                }
                promise(ctx, Ok(Undefined))
            }),
        );
        ctx.member_set(obj, "start", start)?;
        noop(ctx, obj, "addEventListener removeEventListener")?;
        Ok(Undefined)
    })?;
    let req_perm = ctx.new_native_fn(
        "requestPermission",
        0,
        Rc::new(|ctx, _, _| {
            let _host = enter_host(ctx);
            let state = check_permission(ctx, PermissionKind::IdleDetection, true);
            promise(ctx, Ok(Value::str(status_str(state))))
        }),
    );
    ctx.member_set(&idle_ctor, "requestPermission", req_perm)?;
    hidden(ctx, g, "IdleDetector", idle_ctor)?;
    Ok(())
}

// Let Intl read each option in its usual order with the original receiver.
// A separate target also permits a default for a frozen, undefined timeZone.
fn timezone_options(ctx: &mut Ctx, options: &Value, zone: String) -> Js {
    let target = ctx.new_object_with_proto(&Null);
    if matches!(options, Undefined) {
        readonly(ctx, &target, "timeZone", Value::str(zone))?;
        return Ok(target);
    }
    let get = ctx.new_native_fn(
        "get",
        3,
        Rc::new(move |ctx, options, args| {
            let Value::Str(key) = arg(args, 1) else {
                return Ok(Undefined);
            };
            let value = ctx.member_get(&options, key)?;
            if &**key == "timeZone" && matches!(value, Undefined) {
                return Ok(Value::str(zone.clone()));
            }
            Ok(value)
        }),
    );
    let get = bind(ctx, get, std::slice::from_ref(options))?;
    let handler = ctx.new_object_with_proto(&Null);
    ctx.member_set(&handler, "get", get)?;
    ctx.construct_value(
        collections::root(ctx, "collections.proxy"),
        &[target, handler],
    )
}

// Apply defaults at construction so formatting and resolvedOptions agree.
fn install_timezone(ctx: &mut Ctx) -> Js<()> {
    let intl = global(ctx, "Intl")?;
    let original = ctx.member_get(&intl, "DateTimeFormat")?;
    let handler = ctx.new_object_with_proto(&Null);
    for trap in ["construct", "apply"] {
        let callback = ctx.new_native_fn(
            trap,
            3,
            Rc::new(move |ctx, _, args| {
                let _host = enter_host(ctx);
                let mut params = items(ctx, arg(args, if trap == "construct" { 1 } else { 2 }))?;
                if let Some(zone) = host_context::configured_timezone() {
                    let options = arg(&params, 1);
                    if matches!(options, Undefined) || options.as_obj().is_some() {
                        let defaults = timezone_options(ctx, options, zone)?;
                        if params.len() < 2 {
                            params.resize(2, Undefined);
                        }
                        params[1] = defaults;
                    }
                }
                if trap == "construct" {
                    let params = ctx.make_array(params);
                    collections::reflect(
                        ctx,
                        "construct",
                        &[arg(args, 0).clone(), params, arg(args, 2).clone()],
                    )
                } else {
                    ctx.invoke(arg(args, 0).clone(), arg(args, 1).clone(), &params)
                }
            }),
        );
        ctx.member_set(&handler, trap, callback)?;
    }
    let wrapped = ctx.construct_value(
        collections::root(ctx, "collections.proxy"),
        &[original, handler],
    )?;
    ctx.member_set(&intl, "DateTimeFormat", wrapped)
}

pub(crate) fn install(ctx: &mut Ctx, url: &str) -> Js<()> {
    if host_state(ctx).frame_owner.get().is_some() {
        return Ok(());
    }
    let g = ctx.global_this();
    let nav = global(ctx, "navigator")?;
    if host_context::dialog_handler().is_some() || host_context::print_handler().is_some() {
        methods(
            ctx,
            &g,
            &[("alert", 0), ("confirm", 0), ("prompt", 0), ("print", 0)],
            dialog_op,
        )?;
    }
    if host_context::fullscreen_handler().is_some() {
        install_fullscreen_api(ctx)?;
    }
    let languages = host_context::configured_languages();
    if let Some(first) = languages.first() {
        ctx.member_set(&nav, "language", Value::str(first))?;
        let values = ctx.make_array(languages.into_iter().map(Value::str).collect());
        ctx.member_set(&nav, "languages", values)?;
    }
    if host_context::configured_timezone().is_some() {
        install_timezone(ctx)?;
    }
    let secure = wurl::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            || u.scheme() == "http"
                && matches!(u.hostname().as_str(), "localhost" | "127.0.0.1" | "[::1]")
    });
    if !secure {
        return Ok(());
    }
    media::install(ctx, &g, &nav)?;
    if host_context::clipboard_bridge().is_some() {
        install_clipboard_api(ctx, &nav)?;
    }
    if host_context::permission_handler().is_some() {
        install_permissions_api(ctx, &nav)?;
        install_geolocation_api(ctx, &nav)?;
    }
    if host_context::idle_state().is_some() {
        install_idle(ctx, &g)?;
    }
    Ok(())
}
