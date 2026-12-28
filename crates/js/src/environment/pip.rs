//! Video Picture-in-Picture. Keep promises and wrappers in traced realm storage.
//! Only the node and request generation cross the desktop thread boundary.
use super::*;

const SLOT: &str = "browser.pictureInPicture";

fn reject(ctx: &mut Ctx, name: &str, message: &str) -> Js {
    let error = exception(ctx, name, message);
    promise(ctx, Err(error))
}

fn request(ctx: &mut Ctx, video: Value, _: &[Value]) -> Js {
    let state = host_state(ctx);
    let raw = ctx.member_get(&video, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Err(ctx.make_error("TypeError", "Expected a video element"));
    };
    let ready = {
        let doc = state.doc.borrow();
        doc.media_playing.contains_key(&id)
            && matches!(&doc.get(id).data,
            dom::NodeData::Element(el) if el.tag == "video" && !el.attrs.contains_key("disablepictureinpicture"))
    };
    if !ready {
        return reject(ctx, "InvalidStateError", "Video is unavailable or disabled");
    }
    let current = state.doc.borrow().picture_in_picture;
    if let Some((selected, _)) = current {
        if selected == id {
            let record = collections::root(ctx, SLOT);
            return ctx.member_get(&record, "promise");
        }
        return reject(ctx, "InvalidStateError", "Another video is presenting");
    }
    if !state.pip_activation.replace(false) {
        return reject(ctx, "NotAllowedError", "A user gesture is required");
    }
    let pending = deferred(ctx)?;
    let record = ctx.new_object_with_proto(&Null);
    for (key, value) in [
        ("video", video),
        ("promise", pending.promise.clone()),
        ("resolve", pending.resolve),
        ("reject", pending.reject),
        ("window", Null),
    ] {
        ctx.member_set(&record, key, value)?;
    }
    ctx.set_realm_value_for_host(&ctx.global_this(), SLOT, record);
    let sequence = state.pip_sequence.get().wrapping_add(1);
    state.pip_sequence.set(sequence);
    state.doc.borrow_mut().picture_in_picture = Some((id, sequence));
    state.bump_dom_version();
    Ok(pending.promise)
}

fn notify(ctx: &mut Ctx, video: &Value, window: Value, kind: &str) -> Js {
    let ev = event(ctx, "Event", kind, &[])?;
    readonly(ctx, &ev, "pictureInPictureWindow", window)?;
    invoke(ctx, video, "dispatchEvent", &[ev])
}

pub(crate) fn update(ctx: &mut Ctx, sequence: u64, size: Option<(u32, u32)>) -> Js {
    let state = host_state(ctx);
    if state.doc.borrow().picture_in_picture.map(|(_, s)| s) != Some(sequence) {
        return Ok(Undefined);
    }
    let record = collections::root(ctx, SLOT);
    let video = ctx.member_get(&record, "video")?;
    let window = ctx.member_get(&record, "window")?;
    let pending = matches!(window, Null);
    let Some((width, height)) = size else {
        state.doc.borrow_mut().picture_in_picture = None;
        state.bump_dom_version();
        ctx.set_realm_value_for_host(&ctx.global_this(), SLOT, Null);
        if pending {
            let error = exception(
                ctx,
                "InvalidStateError",
                "No video frame or window available",
            );
            return invoke(ctx, &record, "reject", &[error]);
        }
        return notify(ctx, &video, window, "leavepictureinpicture");
    };
    let window = if pending {
        let obj = instance(ctx, "PictureInPictureWindow")?;
        events::handlers::init_listeners(ctx, &obj)?;
        ctx.member_set(&record, "window", obj.clone())?;
        obj
    } else {
        window
    };
    readonly(ctx, &window, "width", Num(width.into()))?;
    readonly(ctx, &window, "height", Num(height.into()))?;
    if pending {
        invoke(ctx, &record, "resolve", std::slice::from_ref(&window))?;
        notify(ctx, &video, window, "enterpictureinpicture")
    } else {
        let ev = event(ctx, "Event", "resize", &[])?;
        invoke(ctx, &window, "dispatchEvent", &[ev])
    }
}

fn element(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let record = collections::root(ctx, SLOT);
    if matches!(record, Null) || matches!(ctx.member_get(&record, "window")?, Null) {
        return Ok(Null);
    }
    ctx.member_get(&record, "video")
}

fn exit(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    if matches!(element(ctx, Undefined, &[])?, Null) {
        return reject(ctx, "InvalidStateError", "No video is presenting");
    }
    let sequence = host_state(ctx).pip_sequence.get();
    update(ctx, sequence, None)?;
    promise(ctx, Ok(Undefined))
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    if !host_state(ctx).doc.borrow().picture_in_picture_enabled {
        return Ok(());
    }
    ctx.set_realm_value_for_host(&ctx.global_this(), SLOT, Null);
    wrappers::Interfaces::new(ctx)?.install(
        ctx,
        "PictureInPictureWindow",
        Some("EventTarget"),
        true,
    )?;
    let doc = prototype(ctx, "Document")?;
    let video = prototype(ctx, "HTMLVideoElement")?;
    let enabled = ctx.new_native_fn(
        "get pictureInPictureEnabled",
        0,
        Rc::new(|_, _, _| Ok(Bool(true))),
    );
    ctx.define_accessor_value(&doc, "pictureInPictureEnabled", Some(enabled), None, true);
    let get = ctx.new_native_fn("get pictureInPictureElement", 0, Rc::new(element));
    ctx.define_accessor_value(&doc, "pictureInPictureElement", Some(get), None, true);
    let enter = ctx.new_native_fn("requestPictureInPicture", 0, Rc::new(request));
    hidden(ctx, &video, "requestPictureInPicture", enter)?;
    let leave = ctx.new_native_fn("exitPictureInPicture", 0, Rc::new(exit));
    hidden(ctx, &doc, "exitPictureInPicture", leave)
}
