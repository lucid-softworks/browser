//! Native media constructors, playback ranges and image decode callbacks.
use super::*;
// Retain the element until the decoder publishes its first frame. The
// promise reaction may immediately upload it, including for detached video.
pub(crate) struct Play {
    element: Value,
    job: Deferred,
}
impl Play {
    pub(crate) fn finish(self, ctx: &mut Ctx, id: dom::NodeId, ready: bool) -> Js {
        let state = host_state(ctx);
        let playing = state.doc.borrow().media_playing.get(&id) == Some(&true);
        let ready = ready && state.image_readbacks.borrow().contains_key(&id.0);
        if playing && ready {
            let event = event(ctx, "Event", "playing", &[])?;
            invoke(ctx, &self.element, "dispatchEvent", &[event])?;
            ctx.invoke(self.job.resolve, Undefined, &[])
        } else {
            let error = if playing {
                exception(ctx, "NotSupportedError", "Video could not be decoded")
            } else {
                exception(ctx, "AbortError", "Playback interrupted")
            };
            ctx.invoke(self.job.reject, Undefined, &[error])
        }
    }
}
pub(super) fn play(ctx: &mut Ctx, element: &Value, id: dom::NodeId) -> Js {
    let state = host_state(ctx);
    if state.image_readbacks.borrow().contains_key(&id.0) {
        return promise(ctx, Ok(Undefined));
    }
    if let Some(pending) = state.pending_video_plays.borrow().get(&id) {
        return Ok(pending.job.promise.clone());
    }
    let job = deferred(ctx)?;
    let result = job.promise.clone();
    state.pending_video_plays.borrow_mut().insert(
        id,
        Play {
            element: element.clone(),
            job,
        },
    );
    Ok(result)
}

fn error(ctx: &mut Ctx) -> Value {
    exception(ctx, "EncodingError", "Image decoding failed")
}
fn size(ctx: &mut Ctx, img: &Value) -> Js {
    let id = ctx.member_get(img, "__node")?;
    call(ctx, "__naturalSize", &[id])
}
fn current_src(ctx: &mut Ctx, img: Value, _: &[Value]) -> Js {
    let raw = ctx.member_get(&img, "__node")?;
    let id = wrappers::node_id(ctx, &raw)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected an image"))?;
    let _host = enter_host(ctx);
    let state = host_state(ctx);
    // currentSrc can run before a style query has installed this window's
    // viewport and color preference on the script thread.
    crate::host_context::sync_style_context(&state);
    let page = host_get(ctx, "__pageURL").to_rust_string_lossy(ctx);
    let doc = state.doc.borrow();
    let dom::NodeData::Element(el) = &doc.get(id).data else {
        return Err(ctx.make_error("TypeError", "Expected an image"));
    };
    if el.tag != "img" {
        return Err(ctx.make_error("TypeError", "Expected an image"));
    }
    let Some(source) = style::selected_image_source(&doc, id) else {
        return Ok(Value::str(""));
    };
    let base = primitives::document_base_url(&doc, &page);
    Ok(primitives::js_str(
        ctx,
        &wurl::resolve(source, &base).unwrap_or_default(),
    ))
}

fn complete(ctx: &mut Ctx, img: Value, _: &[Value]) -> Js {
    let src = current_src(ctx, img.clone(), &[])?;
    if !src.boolean_value(ctx) {
        return Ok(Bool(true));
    }
    let raw = ctx.member_get(&img, "__node")?;
    let id = wrappers::node_id(ctx, &raw)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected an image"))?;
    let state = host_state(ctx);
    if !state.doc.borrow().constructed_images.contains_key(&id) {
        return Ok(Bool(
            state.image_natural.borrow().contains_key(&id.0)
                || state.failed_images.borrow().contains(&id.0),
        ));
    }
    let size = size(ctx, &img)?;
    Ok(Bool(
        number(ctx, &img, "__finished")? == number(ctx, &size, "request")?,
    ))
}
fn decode(ctx: &mut Ctx, img: Value, _: &[Value]) -> Js {
    let info = size(ctx, &img)?;
    if flag(ctx, &img, "complete")? {
        let result = if flag(ctx, &info, "w")? {
            Ok(Undefined)
        } else {
            Err(error(ctx))
        };
        return promise(ctx, result);
    }
    // Parser-created images can also be used as canvas texture sources.
    // Enrol a pending request once so repeated decode calls share its revision.
    let info = if ctx.member_get(&info, "request")?.as_num_opt().is_none() {
        let raw = ctx.member_get(&img, "__node")?;
        let id = wrappers::node_id(ctx, &raw)
            .ok_or_else(|| ctx.make_error("TypeError", "Expected an image"))?;
        init_image(ctx, &img)?;
        let state = host_state(ctx);
        state.bump_dom_version();
        crate::style_query::update_image_request(&state, id, "src");
        size(ctx, &img)?
    } else {
        info
    };
    let waiting = ctx.member_get(&img, "__decodes")?;
    let job = deferred(ctx)?;
    let request = ctx.member_get(&info, "request")?;
    let record = object(
        ctx,
        &[
            ("request", request),
            ("resolve", job.resolve),
            ("reject", job.reject),
        ],
    )?;
    invoke(ctx, &waiting, "push", &[record])?;
    Ok(job.promise)
}
fn image(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    if !ctx.is_constructing() {
        return Err(ctx.make_error("TypeError", "Image requires new"));
    }
    let img = creation::create(ctx, &[Value::str("img")], false)?;
    for (key, v) in ["width", "height"].into_iter().zip(args) {
        if !matches!(v, Undefined) {
            ctx.member_set(&img, key, v.clone())?;
        }
    }
    Ok(img)
}

pub(crate) fn init_image(ctx: &mut Ctx, img: &Value) -> Js<()> {
    let id = ctx.member_get(img, "__node")?;
    call(ctx, "__registerImage", &[id])?;
    hidden(ctx, img, "__finished", Num(0.))?;
    let waiting = ctx.make_array(vec![]);
    hidden(ctx, img, "__decodes", waiting)
}
fn finish(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let img = call(ctx, "__nodeById", args)?;
    if img.as_obj().is_none() {
        return Ok(Undefined);
    }
    let waiting = ctx.member_get(&img, "__decodes")?;
    if waiting.as_obj().is_none() {
        return Ok(Undefined);
    }
    let info = size(ctx, &img)?;
    let request = ctx.member_get(&info, "request")?;
    let ok = flag(ctx, &info, "w")?;
    hidden(ctx, &img, "__finished", request.clone())?;
    let empty = ctx.make_array(vec![]);
    hidden(ctx, &img, "__decodes", empty)?;
    for job in items(ctx, &waiting)? {
        let id = ctx.member_get(&job, "request")?;
        if ok && ctx.values_strict_equal(&id, &request) {
            invoke(ctx, &job, "resolve", &[])?;
        } else {
            let err = error(ctx);
            invoke(ctx, &job, "reject", &[err])?;
        }
    }
    if current_src(ctx, img.clone(), &[])?.boolean_value(ctx) {
        let ev = event(ctx, "Event", if ok { "load" } else { "error" }, &[])?;
        invoke(ctx, &img, "dispatchEvent", &[ev])?;
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    install_time_ranges(ctx)?;
    let g = ctx.global_this();
    let ctor = ctx.new_native_fn("Image", 2, Rc::new(image));
    let html = global(ctx, "HTMLImageElement")?;
    let proto = ctx.member_get(&html, "prototype")?;
    let getter = ctx.new_native_fn("get currentSrc", 0, Rc::new(current_src));
    ctx.define_accessor_value(&proto, "currentSrc", Some(getter), None, true);
    let get = ctx.new_native_fn("get complete", 0, Rc::new(complete));
    ctx.define_accessor_value(&proto, "complete", Some(get), None, true);
    let f = ctx.new_native_fn("decode", 0, Rc::new(decode));
    hidden(ctx, &proto, "decode", f)?;
    ctx.set_constructor_prototype(&ctor, &proto);
    hidden(ctx, &g, "Image", ctor)?;
    let f = ctx.new_native_fn("__finishImage", 1, Rc::new(finish));
    set_host_value(ctx, "__finishImage", f)?;
    let ctor = ctx.new_native_fn("Audio", 0, Rc::new(audio));
    let proto = prototype(ctx, "HTMLAudioElement")?;
    ctx.set_constructor_prototype(&ctor, &proto);
    hidden(ctx, &g, "Audio", ctor)
}

fn audio(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    if !ctx.is_constructing() {
        return Err(ctx.make_error("TypeError", "Audio requires new"));
    }
    let el = creation::create(ctx, &[Value::str("audio")], false)?;
    ctx.member_set(&el, "preload", Value::str("auto"))?;
    if let Some(src) = args.first().filter(|v| !matches!(v, Undefined)) {
        ctx.member_set(&el, "src", src.clone())?;
    }
    Ok(el)
}

const SNAPSHOTS: &str = "media.timeRanges";

/// Store a snapshot of normalized intervals, independent of subsequent playback.
pub(crate) fn time_ranges(ctx: &mut Ctx, ranges: Vec<(f64, f64)>) -> Js {
    let obj = instance(ctx, "TimeRanges")?;
    let endpoints = ctx.make_array(
        ranges
            .into_iter()
            .flat_map(|(start, end)| [Num(start), Num(end)])
            .collect(),
    );
    let snapshots = collections::root(ctx, SNAPSHOTS);
    invoke(ctx, &snapshots, "set", &[obj.clone(), endpoints])?;
    Ok(obj)
}

fn range_member(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let snapshots = collections::root(ctx, SNAPSHOTS);
    let data = invoke(ctx, &snapshots, "get", &[obj])?;
    if matches!(data, Undefined) {
        return Err(ctx.make_error("TypeError", "Expected a TimeRanges object"));
    }
    let len = number(ctx, &data, "length")? / 2.;
    if op == "length" {
        return Ok(Num(len));
    }
    let Some(raw) = args.first() else {
        return Err(ctx.make_error("TypeError", "A range index is required"));
    };
    let index = ctx.coerce_number(raw)?.trunc().rem_euclid(4294967296.) as u32;
    if f64::from(index) >= len {
        return Err(exception(
            ctx,
            "IndexSizeError",
            "Range index out of bounds",
        ));
    }
    let offset = index * 2 + u32::from(op == "end");
    ctx.member_get(&data, &offset.to_string())
}

fn install_time_ranges(ctx: &mut Ctx) -> Js<()> {
    let weak = global(ctx, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&ctx.global_this(), SNAPSHOTS, map);
    let proto = prototype(ctx, "TimeRanges")?;
    let length = ctx.new_native_fn(
        "get length",
        0,
        Rc::new(|ctx, obj, args| range_member(ctx, obj, "length", args)),
    );
    ctx.define_accessor_value(&proto, "length", Some(length), None, true);
    methods(ctx, &proto, &[("start", 1), ("end", 1)], range_member)?;
    let media = prototype(ctx, "HTMLMediaElement")?;
    for name in ["buffered", "played", "seekable"] {
        let getter = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(|ctx, el, _| {
                if !matches!(activation::tag(ctx, &el).as_str(), "audio" | "video") {
                    return Err(ctx.make_error("TypeError", "Expected a media element"));
                }
                super::time_ranges(ctx, Vec::new())
            }),
        );
        ctx.define_accessor_value(&media, name, Some(getter), None, true);
    }
    Ok(())
}
