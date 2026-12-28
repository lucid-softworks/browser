//! Local RTCPeerConnection lifecycle. There is no transport backend yet,
//! so negotiation fails explicitly before any network activity.
use super::*;
mod candidate;

const STATES: &str = "peer.closed";

fn closed(ctx: &mut Ctx, obj: &Value) -> Js<bool> {
    let states = collections::root(ctx, STATES);
    match invoke(ctx, &states, "get", std::slice::from_ref(obj))? {
        Bool(value) => Ok(value),
        _ => Err(ctx.make_error("TypeError", "Illegal invocation")),
    }
}

fn operation(ctx: &mut Ctx, obj: Value, op: &str, _: &[Value]) -> Js {
    let is_closed = closed(ctx, &obj)?;
    match op {
        "close" => {
            let states = collections::root(ctx, STATES);
            invoke(ctx, &states, "set", &[obj, Bool(true)])?;
            Ok(Undefined)
        }
        "getSenders" | "getReceivers" | "getTransceivers" => Ok(ctx.make_array(vec![])),
        _ => {
            let error = if is_closed || op == "createAnswer" {
                exception(
                    ctx,
                    "InvalidStateError",
                    "Cannot negotiate in this signaling state",
                )
            } else {
                exception(ctx, "NotSupportedError", "WebRTC transport is unavailable")
            };
            promise(ctx, Err(error))
        }
    }
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    candidate::install(ctx)?;
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let states = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, STATES, states);
    let ctor = constructor(ctx, "RTCPeerConnection", 0, |ctx, obj, args| {
        let config = arg(args, 0);
        if !matches!(config, Null | Undefined) && config.as_obj().is_none() {
            return Err(ctx.make_error("TypeError", "Expected an RTCConfiguration dictionary"));
        }
        events::handlers::init_listeners(ctx, obj)?;
        let states = collections::root(ctx, STATES);
        invoke(ctx, &states, "set", &[obj.clone(), Bool(false)])
    })?;
    hidden(ctx, &g, "RTCPeerConnection", ctor.clone())?;
    wrappers::Interfaces::new(ctx)?.install(
        ctx,
        "RTCPeerConnection",
        Some("EventTarget"),
        false,
    )?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    for (name, initial, final_state) in [
        ("signalingState", "stable", "closed"),
        ("connectionState", "new", "closed"),
        ("iceConnectionState", "new", "closed"),
        ("iceGatheringState", "new", "new"),
    ] {
        let get = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |ctx, obj, _| {
                Ok(Value::str(if closed(ctx, &obj)? {
                    final_state
                } else {
                    initial
                }))
            }),
        );
        ctx.define_accessor_value(&proto, name, Some(get), None, true);
    }
    methods(
        ctx,
        &proto,
        &[
            ("close", 0),
            ("getSenders", 0),
            ("getReceivers", 0),
            ("getTransceivers", 0),
            ("createOffer", 0),
            ("createAnswer", 0),
        ],
        operation,
    )
}
