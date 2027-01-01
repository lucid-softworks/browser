//! Per-page notification objects, media controls and capture leases.
use super::*;
use std::sync::Arc;
static NEXT_NOTIF_ID: AtomicU64 = AtomicU64::new(1);
const NOTIF_MAP: &str = "remote.notifications";
const MEDIA_ACTIONS: &str = "remote.mediaActions";
const MEDIA_STATE: &str = "remote.mediaState";
const MEDIA_META: &str = "remote.mediaMetadata";
fn notif_permission_str(status: PermissionStatus) -> &'static str {
    match status {
        PermissionStatus::Granted => "granted",
        PermissionStatus::Denied => "denied",
        PermissionStatus::Prompt => "default",
    }
}

fn notif_init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let _host = enter_host(ctx);
    let title = ctx.coerce_string(arg(args, 0))?.to_string();
    let opts = arg(args, 1);
    let read_opt_str = |ctx: &mut Ctx, key: &str| -> Js<String> {
        if opts.as_obj().is_none() {
            return Ok(String::new());
        }
        let v = ctx.member_get(opts, key)?;
        if matches!(v, Undefined | Null) {
            Ok(String::new())
        } else {
            Ok(ctx.coerce_string(&v)?.to_string())
        }
    };
    let read_opt_bool = |ctx: &mut Ctx, key: &str| -> Js<bool> {
        if opts.as_obj().is_none() {
            return Ok(false);
        }
        flag(ctx, opts, key)
    };
    let body = read_opt_str(ctx, "body")?;
    let tag = read_opt_str(ctx, "tag")?;
    let icon = read_opt_str(ctx, "icon")?;
    let silent = read_opt_bool(ctx, "silent")?;
    let require_interaction = read_opt_bool(ctx, "requireInteraction")?;

    let id = NEXT_NOTIF_ID.fetch_add(1, Ordering::Relaxed);
    let close = ctx.new_native_fn(
        "close",
        0,
        Rc::new(move |ctx, receiver, _| {
            let _host = enter_host(ctx);
            let map = collections::root(ctx, NOTIF_MAP);
            let key = id.to_string();
            let owner = ctx.member_get(&map, &key)?;
            if owner.as_obj().is_some() && ctx.values_strict_equal(&owner, &receiver) {
                ctx.member_set(&map, &key, Undefined)?;
                if let Some(send) = host_context::page_bridge_handler() {
                    send(PageEvent::CloseNotification(id));
                }
            }
            Ok(Undefined)
        }),
    );
    hidden(ctx, obj, "close", close)?;
    ctx.member_set(obj, "title", Value::str(&title))?;
    ctx.member_set(obj, "body", Value::str(&body))?;
    ctx.member_set(obj, "tag", Value::str(&tag))?;
    ctx.member_set(obj, "icon", Value::str(&icon))?;
    ctx.member_set(obj, "silent", Bool(silent))?;
    ctx.member_set(obj, "requireInteraction", Bool(require_interaction))?;
    ctx.member_set(obj, "onclick", Null)?;
    ctx.member_set(obj, "onclose", Null)?;
    ctx.member_set(obj, "onshow", Null)?;
    ctx.member_set(obj, "onerror", Null)?;
    events::handlers::init_listeners(ctx, obj)?;

    let status = check_permission(ctx, PermissionKind::Notifications, false);
    if status == PermissionStatus::Granted {
        let map = collections::root(ctx, NOTIF_MAP);
        ctx.member_set(&map, &id.to_string(), obj.clone())?;
        let origin = page_origin(ctx);
        if let Some(send) = host_context::page_bridge_handler() {
            send(PageEvent::Notification {
                id,
                origin,
                title,
                body,
                tag,
                icon,
                silent,
                require_interaction,
            });
        }
    }
    Ok(Undefined)
}

pub(crate) fn dispatch_notification_event(ctx: &mut Ctx, id: u64, kind: &str) -> Js {
    let _host = enter_host(ctx);
    let map = collections::root(ctx, NOTIF_MAP);
    if map.as_obj().is_none() {
        return Ok(Undefined);
    }
    let key = id.to_string();
    let obj = ctx.member_get(&map, &key)?;
    if obj.as_obj().is_none() {
        return Ok(Undefined);
    }
    if kind == "close" {
        ctx.member_set(&map, &key, Undefined)?;
    }
    let ev = event(ctx, "Event", kind, &[])?;
    let _ = invoke(ctx, &obj, "dispatchEvent", &[ev]);
    Ok(Undefined)
}

fn install_notification_api(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let map = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(g, NOTIF_MAP, map);
    let ctor = constructor(ctx, "Notification", 1, notif_init)?;
    let get_perm = ctx.new_native_fn(
        "get permission",
        0,
        Rc::new(|ctx, _, _| {
            let _host = enter_host(ctx);
            let s =
                notif_permission_str(check_permission(ctx, PermissionKind::Notifications, false));
            Ok(Value::str(s))
        }),
    );
    ctx.define_accessor_value(&ctor, "permission", Some(get_perm), None, true);
    let req_perm = ctx.new_native_fn(
        "requestPermission",
        0,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            let status = check_permission(ctx, PermissionKind::Notifications, true);
            let s = Value::str(notif_permission_str(status));
            let cb = arg(args, 0);
            if cb.is_callable() {
                let _ = ctx.invoke(cb.clone(), Undefined, std::slice::from_ref(&s));
            }
            promise(ctx, Ok(s))
        }),
    );
    ctx.member_set(&ctor, "requestPermission", req_perm)?;

    let proto = ctx.member_get(&ctor, "prototype")?;
    let et_proto = prototype(ctx, "EventTarget")?;
    for name in ["addEventListener", "removeEventListener", "dispatchEvent"] {
        if let Ok(f) = ctx.member_get(&et_proto, name) {
            hidden(ctx, &proto, name, f)?;
        }
    }
    hidden(ctx, g, "Notification", ctor)
}

// Media Session API (navigator.mediaSession + MediaMetadata)

const MEDIA_ACTION_NAMES: &[&str] = &[
    "play",
    "pause",
    "seekbackward",
    "seekforward",
    "previoustrack",
    "nexttrack",
    "stop",
];

fn emit_media_session(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let state = ctx
        .realm_value_for_host(&g, MEDIA_STATE)
        .and_then(|v| ctx.coerce_string(&v).ok().map(|s| s.to_string()))
        .unwrap_or_else(|| "none".to_string());
    let meta = ctx.realm_value_for_host(&g, MEDIA_META).unwrap_or(Null);
    let field = |ctx: &mut Ctx, obj: &Value, key: &str| -> Js<String> {
        if obj.as_obj().is_none() {
            return Ok(String::new());
        }
        match ctx.member_get(obj, key)? {
            Undefined | Null => Ok(String::new()),
            value => Ok(ctx.coerce_string(&value)?.to_string()),
        }
    };
    let title = field(ctx, &meta, "title")?;
    let artist = field(ctx, &meta, "artist")?;
    let album = field(ctx, &meta, "album")?;
    let artwork_url = if meta.as_obj().is_some() {
        let art = ctx.member_get(&meta, "artwork")?;
        if art.as_obj().is_some() {
            let first = ctx.member_get(&art, "0")?;
            field(ctx, &first, "src")?
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let actions_map = collections::root(ctx, MEDIA_ACTIONS);
    let mut actions = Vec::new();
    for &name in MEDIA_ACTION_NAMES {
        if ctx
            .member_get(&actions_map, name)
            .is_ok_and(|v| v.is_callable())
        {
            actions.push(name);
        }
    }
    if let Some(send) = host_context::page_bridge_handler() {
        send(PageEvent::MediaSession {
            state,
            title,
            artist,
            album,
            artwork_url,
            actions,
        });
    }
    Ok(())
}

pub(crate) fn notify_media_playback(ctx: &mut Ctx, playing: bool) {
    let _host = enter_host(ctx);
    let g = ctx.global_this();
    if ctx.realm_value_for_host(&g, MEDIA_STATE).is_none() {
        return;
    }
    let next = if playing { "playing" } else { "paused" };
    ctx.set_realm_value_for_host(&g, MEDIA_STATE, Value::str(next));
    let _ = emit_media_session(ctx);
}

pub(crate) fn dispatch_media_action(ctx: &mut Ctx, action: &str) -> Js {
    let _host = enter_host(ctx);
    let actions_map = collections::root(ctx, MEDIA_ACTIONS);
    if actions_map.as_obj().is_none() || !MEDIA_ACTION_NAMES.contains(&action) {
        return Ok(Undefined);
    }
    if let Ok(handler) = ctx.member_get(&actions_map, action) {
        if handler.is_callable() {
            let details = object(ctx, &[("action", Value::str(action))])?;
            let _ = ctx.invoke(handler, Undefined, &[details]);
            return Ok(Undefined);
        }
    }
    // Fallback to controlling active <audio>/<video> elements directly.
    if let Ok(els) = query(ctx, "video,audio") {
        for el in els {
            match action {
                "play" => {
                    let _ = invoke(ctx, &el, "play", &[]);
                }
                "pause" | "stop" => {
                    let _ = invoke(ctx, &el, "pause", &[]);
                }
                _ => {}
            }
        }
    }
    Ok(Undefined)
}

fn install_media_session_api(ctx: &mut Ctx, g: &Value, nav: &Value) -> Js<()> {
    ctx.set_realm_value_for_host(g, MEDIA_STATE, Value::str("none"));
    ctx.set_realm_value_for_host(g, MEDIA_META, Null);
    let actions = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(g, MEDIA_ACTIONS, actions);

    let meta_ctor = constructor(ctx, "MediaMetadata", 0, |ctx, obj, args| {
        let init = arg(args, 0);
        for key in ["title", "artist", "album"] {
            let val = if init.as_obj().is_some() {
                match ctx.member_get(init, key)? {
                    Undefined | Null => Value::str(""),
                    v => Value::str(ctx.coerce_string(&v)?),
                }
            } else {
                Value::str("")
            };
            ctx.member_set(obj, key, val)?;
        }
        let artwork = if init.as_obj().is_some() {
            let a = ctx.member_get(init, "artwork")?;
            if a.as_obj().is_some() {
                a
            } else {
                ctx.make_array(vec![])
            }
        } else {
            ctx.make_array(vec![])
        };
        ctx.member_set(obj, "artwork", artwork)?;
        Ok(Undefined)
    })?;
    hidden(ctx, g, "MediaMetadata", meta_ctor)?;

    let ms = Value::Obj(ctx.new_object());
    let get_meta = ctx.new_native_fn(
        "get metadata",
        0,
        Rc::new(|ctx, _, _| {
            Ok(ctx
                .realm_value_for_host(&ctx.global_this(), MEDIA_META)
                .unwrap_or(Null))
        }),
    );
    let set_meta = ctx.new_native_fn(
        "set metadata",
        1,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            let v = arg(args, 0).clone();
            let g = ctx.global_this();
            ctx.set_realm_value_for_host(&g, MEDIA_META, v);
            emit_media_session(ctx)?;
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(&ms, "metadata", Some(get_meta), Some(set_meta), true);

    let get_state = ctx.new_native_fn(
        "get playbackState",
        0,
        Rc::new(|ctx, _, _| {
            Ok(ctx
                .realm_value_for_host(&ctx.global_this(), MEDIA_STATE)
                .unwrap_or_else(|| Value::str("none")))
        }),
    );
    let set_state = ctx.new_native_fn(
        "set playbackState",
        1,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            let s = ctx.coerce_string(arg(args, 0))?;
            if matches!(&*s, "none" | "paused" | "playing") {
                let g = ctx.global_this();
                ctx.set_realm_value_for_host(&g, MEDIA_STATE, Value::str(&*s));
                emit_media_session(ctx)?;
            }
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(&ms, "playbackState", Some(get_state), Some(set_state), true);

    let set_action = ctx.new_native_fn(
        "setActionHandler",
        2,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            let action = ctx.coerce_string(arg(args, 0))?;
            if !MEDIA_ACTION_NAMES.contains(&action.as_ref()) {
                return Err(exception(ctx, "NotSupportedError", "Unknown media action"));
            }
            let handler = arg(args, 1).clone();
            let map = collections::root(ctx, MEDIA_ACTIONS);
            if handler.is_callable() {
                ctx.member_set(&map, &action, handler)?;
            } else {
                ctx.member_set(&map, &action, Null)?;
            }
            emit_media_session(ctx)?;
            Ok(Undefined)
        }),
    );
    ctx.member_set(&ms, "setActionHandler", set_action)?;
    let set_pos = ctx.new_native_fn("setPositionState", 0, Rc::new(|_, _, _| Ok(Undefined)));
    ctx.member_set(&ms, "setPositionState", set_pos)?;
    ctx.member_set(nav, "mediaSession", ms)
}

// Remote Media Devices (navigator.mediaDevices.getUserMedia / enumerateDevices)

// Each track owns one reference to the original grant. Stop the bridge once,
// after the final track ends or the page releases its native callbacks.
struct Capture {
    bridge: Arc<dyn MediaDeviceBridge>,
    id: u64,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.bridge.stop_stream(self.id);
    }
}
fn make_track(ctx: &mut Ctx, kind: &str, label: &str, capture: Rc<Capture>) -> Js {
    let stream_id = capture.id;
    let track = object(
        ctx,
        &[
            ("kind", Value::str(kind)),
            ("label", Value::str(label)),
            ("id", Value::str(format!("{kind}-{stream_id}"))),
            ("enabled", Bool(true)),
            ("muted", Bool(false)),
        ],
    )?;
    let lease = Rc::new(RefCell::new(Some(capture)));
    let state = lease.clone();
    let get = ctx.new_native_fn(
        "get readyState",
        0,
        Rc::new(move |_, _, _| {
            Ok(Value::str(if state.borrow().is_some() {
                "live"
            } else {
                "ended"
            }))
        }),
    );
    ctx.define_accessor_value(&track, "readyState", Some(get), None, true);
    let stop = ctx.new_native_fn(
        "stop",
        0,
        Rc::new(move |_, _, _| {
            lease.borrow_mut().take();
            Ok(Undefined)
        }),
    );
    ctx.member_set(&track, "stop", stop)?;
    Ok(track)
}
fn install_media_devices_api(ctx: &mut Ctx, nav: &Value) -> Js<()> {
    let devices = Value::Obj(ctx.new_object());
    let get_user_media = ctx.new_native_fn(
        "getUserMedia",
        1,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            let constraints = arg(args, 0);
            let video =
                constraints.as_obj().is_some() && flag(ctx, constraints, "video").unwrap_or(false);
            let audio =
                constraints.as_obj().is_some() && flag(ctx, constraints, "audio").unwrap_or(false);
            if !video && !audio {
                let err = ctx.make_error(
                    "TypeError",
                    "At least one of audio and video must be requested",
                );
                return promise(ctx, Err(err));
            }
            let Some(bridge) = host_context::media_device_bridge() else {
                let err = exception(ctx, "NotAllowedError", "Media capture is unavailable.");
                return promise(ctx, Err(err));
            };
            let origin = page_origin(ctx);
            if (video
                && check_permission(ctx, PermissionKind::Camera, true) != PermissionStatus::Granted)
                || (audio
                    && check_permission(ctx, PermissionKind::Microphone, true)
                        != PermissionStatus::Granted)
            {
                let err = exception(ctx, "NotAllowedError", "Capture permission denied");
                return promise(ctx, Err(err));
            }
            let grant = match bridge.open_stream(&origin, video, audio) {
                Ok(g) => g,
                Err(msg) => {
                    let err = exception(ctx, "NotAllowedError", &msg);
                    return promise(ctx, Err(err));
                }
            };
            let capture = Rc::new(Capture {
                bridge,
                id: grant.stream_id,
            });
            if grant.video != video || grant.audio != audio {
                let err = exception(ctx, "NotFoundError", "Requested tracks unavailable");
                return promise(ctx, Err(err));
            }
            let mut video_tracks = Vec::new();
            let mut audio_tracks = Vec::new();
            if grant.video {
                video_tracks.push(make_track(
                    ctx,
                    "video",
                    &grant.video_label,
                    capture.clone(),
                )?);
            }
            if grant.audio {
                audio_tracks.push(make_track(
                    ctx,
                    "audio",
                    &grant.audio_label,
                    capture.clone(),
                )?);
            }
            let mut all_tracks = Vec::with_capacity(video_tracks.len() + audio_tracks.len());
            all_tracks.extend(video_tracks.iter().cloned());
            all_tracks.extend(audio_tracks.iter().cloned());
            let all_arr = ctx.make_array(all_tracks);
            let vid_arr = ctx.make_array(video_tracks);
            let aud_arr = ctx.make_array(audio_tracks);
            let stream = object(
                ctx,
                &[("id", Value::str(format!("stream-{}", grant.stream_id)))],
            )?;
            let weak = Rc::downgrade(&capture);
            let get = ctx.new_native_fn(
                "get active",
                0,
                Rc::new(move |_, _, _| Ok(Bool(weak.strong_count() > 0))),
            );
            ctx.define_accessor_value(&stream, "active", Some(get), None, true);
            hidden(ctx, &stream, "__allTracks", all_arr)?;
            hidden(ctx, &stream, "__videoTracks", vid_arr)?;
            hidden(ctx, &stream, "__audioTracks", aud_arr)?;
            for (method, field_key) in [
                ("getTracks", "__allTracks"),
                ("getVideoTracks", "__videoTracks"),
                ("getAudioTracks", "__audioTracks"),
            ] {
                let f = ctx.new_native_fn(
                    method,
                    0,
                    Rc::new(move |ctx, this, _| {
                        let arr = ctx.member_get(&this, field_key)?;
                        invoke(ctx, &arr, "slice", &[])
                    }),
                );
                ctx.member_set(&stream, method, f)?;
            }
            noop(ctx, &stream, "addEventListener removeEventListener")?;
            promise(ctx, Ok(stream))
        }),
    );
    let enumerate = ctx.new_native_fn(
        "enumerateDevices",
        0,
        Rc::new(|ctx, _, _| {
            let _host = enter_host(ctx);
            let list = host_context::media_device_bridge()
                .map(|b| b.enumerate_devices())
                .unwrap_or_default();
            let mut out = Vec::with_capacity(list.len());
            for (kind, device_id, label) in list {
                let category = match kind.as_str() {
                    "videoinput" => PermissionKind::Camera,
                    "audioinput" => PermissionKind::Microphone,
                    _ => continue,
                };
                if check_permission(ctx, category, false) != PermissionStatus::Granted {
                    continue;
                }
                out.push(object(
                    ctx,
                    &[
                        ("kind", Value::str(kind)),
                        ("deviceId", Value::str(device_id)),
                        ("label", Value::str(label)),
                        ("groupId", Value::str("")),
                    ],
                )?);
            }
            promise(ctx, Ok(ctx.make_array(out)))
        }),
    );
    ctx.member_set(&devices, "getUserMedia", get_user_media)?;
    ctx.member_set(&devices, "enumerateDevices", enumerate)?;
    noop(ctx, &devices, "addEventListener removeEventListener")?;
    ctx.member_set(nav, "mediaDevices", devices)
}

pub(super) fn install(ctx: &mut Ctx, g: &Value, nav: &Value) -> Js<()> {
    if host_context::page_bridge_handler().is_some() {
        install_notification_api(ctx, g)?;
        install_media_session_api(ctx, g, nav)?;
    }
    if host_context::media_device_bridge().is_some() {
        install_media_devices_api(ctx, nav)?;
    }
    Ok(())
}
