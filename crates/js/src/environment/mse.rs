//! Window MediaSource bindings. Realm roots keep object URLs alive until
//! revocation. A separate weak association owns each active attachment.
use super::*;
use collections::root;
use dom::{stream::Stream, NodeId};
use std::sync::{Arc, Mutex};
mod segments;
mod video;

type Shared = Arc<Mutex<Stream>>;

#[derive(PartialEq)]
enum Track {
    Audio,
    Video,
}

// The container label alone does not identify a track. An AAC-only
// initialization segment can also be supplied under video/mp4.
fn track(mime: &str) -> Option<Track> {
    if elements::mp4(mime) {
        return Some(Track::Video);
    }
    let lower = mime.trim().to_ascii_lowercase();
    let (kind, params) = lower.split_once(';')?;
    let (key, value) = params.split_once('=')?;
    if key.trim() != "codecs" {
        return None;
    }
    let value = value.trim();
    let codecs = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    if codecs == "mp4a.40.2" {
        return matches!(kind.trim(), "audio/mp4" | "video/mp4").then_some(Track::Audio);
    }
    let (a, b) = codecs.split_once(',')?;
    let video = match (a.trim(), b.trim()) {
        ("mp4a.40.2", v) | (v, "mp4a.40.2") => v,
        _ => return None,
    };
    (kind.trim() == "video/mp4" && elements::mp4(&format!("video/mp4; codecs={video}")))
        .then_some(Track::Video)
}
fn room(stream: &mut Stream, len: usize, audio: bool) -> bool {
    if audio {
        segments::audio_room(stream, len)
    } else {
        segments::room(stream, len)
    }
}
fn append(stream: &mut Stream, bytes: &[u8], offset: f64, audio: bool) -> Option<()> {
    if audio {
        return segments::append_audio(stream, bytes, offset);
    }
    segments::append(stream, bytes, offset)
}

fn get(ctx: &mut Ctx, key: &Value) -> Js {
    ctx.invoke(
        root(ctx, "collections.get"),
        root(ctx, "mse.records"),
        std::slice::from_ref(key),
    )
}
fn set(ctx: &mut Ctx, key: &Value, record: Value) -> Js<()> {
    ctx.invoke(
        root(ctx, "collections.set"),
        root(ctx, "mse.records"),
        &[key.clone(), record],
    )?;
    Ok(())
}
fn invalid(ctx: &mut Ctx) -> Value {
    exception(ctx, "InvalidStateError", "Media source is not available")
}
fn fire(ctx: &mut Ctx, obj: &Value, kind: &str) -> Js<()> {
    let ev = event(ctx, "Event", kind, &[])?;
    invoke(ctx, obj, "dispatchEvent", &[ev])?;
    Ok(())
}
// Media element tasks are independent of the page's setTimeout function.
fn schedule_media(ctx: &mut Ctx, task: Value, bindings: &[Value]) -> Js<()> {
    let callback = bind(ctx, task, bindings)?;
    crate::timers::queue_media(ctx, callback)
}

fn queue(ctx: &mut Ctx, obj: &Value, kind: &'static str) -> Js<()> {
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |ctx, obj, _| {
            fire(ctx, &obj, kind)?;
            Ok(Undefined)
        }),
    );
    schedule_media(ctx, task, std::slice::from_ref(obj))
}
pub(crate) fn url(ctx: &mut Ctx, obj: &Value) -> Js<Option<Value>> {
    let Some(urls) = ctx.realm_value_for_host(&ctx.global_this(), "mse.urls") else {
        return Ok(None);
    };
    let record = get(ctx, obj)?;
    if matches!(record, Undefined) || !flag(ctx, &record, "source")? {
        return Ok(None);
    }
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| invalid(ctx))?;
    let location = global(ctx, "location")?;
    let origin = field(ctx, &location, "origin")?;
    let key = format!("blob:{origin}/{:032x}", u128::from_be_bytes(bytes));
    ctx.member_set(&urls, &key, obj.clone())?;
    Ok(Some(Value::from_string(key)))
}
pub(crate) fn revoke(ctx: &mut Ctx, args: &[Value]) -> Js {
    let key = ctx.coerce_string(arg(args, 0))?;
    if let Some(urls) = ctx.realm_value_for_host(&ctx.global_this(), "mse.urls") {
        collections::reflect(ctx, "deleteProperty", &[urls, Value::str(&*key)])?;
    }
    Ok(Undefined)
}

// A later buffered range cannot supply the next frame across a gap.
// Before initial playback the clock is advanced to the first sample's PTS.
fn playable(s: &Stream) -> bool {
    s.ranges.iter().any(|&(start, end)| {
        (start <= s.position || (s.position == 0. && s.played.is_empty())) && s.position < end
    })
}

pub(super) fn mpeg_type(value: &str) -> bool {
    let mime = value.split(';').next().unwrap_or_default().trim();
    mime.eq_ignore_ascii_case("audio/mpeg") || mime.eq_ignore_ascii_case("audio/mp3")
}

pub(super) fn prepare_audio(ctx: &mut Ctx, el: &Value, id: NodeId) -> Js<()> {
    let state = host_state(ctx);
    let src = {
        let doc = state.doc.borrow();
        let node = doc.get(id);
        let dom::NodeData::Element(audio) = &node.data else {
            return Ok(());
        };
        audio
            .attrs
            .get("src")
            .or_else(|| {
                node.children.iter().find_map(|child| {
                    let dom::NodeData::Element(e) = &doc.get(*child).data else {
                        return None;
                    };
                    if e.tag != "source"
                        || e.attrs
                            .get("type")
                            .is_some_and(|t| !t.is_empty() && !mpeg_type(t))
                    {
                        return None;
                    }
                    e.attrs.get("src").filter(|src| !src.trim().is_empty())
                })
            })
            .cloned()
    };
    let Some(src) = src.filter(|url| !url.trim().is_empty()) else {
        return Ok(());
    };
    if let Some(shared) = stream(ctx, el)? {
        let mut s = shared.lock().unwrap();
        if s.progressive_audio.as_deref() == Some(&src) {
            if s.reported_end {
                s.position = 0.;
                s.generation += 1;
                s.reported_end = false;
            }
            return Ok(());
        }
    }
    let s = Stream {
        progressive_audio: Some(src.into()),
        volume: Some(number(ctx, el, "volume")? as f32),
        muted: flag(ctx, el, "muted")?,
        ..Stream::default()
    };
    Arc::make_mut(&mut state.doc.borrow_mut().media_streams).insert(id, Arc::new(Mutex::new(s)));
    state.bump_dom_version();
    Ok(())
}

pub(super) fn playback_changed(ctx: &mut Ctx, video: &Value, playing: bool) -> Js<()> {
    if !playing {
        queue(ctx, video, "timeupdate")?;
        return queue(ctx, video, "pause");
    }
    queue(ctx, video, "play")?;
    if let Some(shared) = stream(ctx, video)? {
        let ready = {
            let mut s = shared.lock().unwrap();
            s.waiting = !playable(&s);
            !s.waiting
        };
        queue(ctx, video, if ready { "playing" } else { "waiting" })?;
    }
    Ok(())
}

fn stream(ctx: &mut Ctx, video: &Value) -> Js<Option<Shared>> {
    let raw = ctx.member_get(video, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(None);
    };
    Ok(host_state(ctx).doc.borrow().media_streams.get(&id).cloned())
}
pub(crate) fn attach(ctx: &mut Ctx, video: &Value, id: NodeId, src: &str) -> Js<()> {
    let state = host_state(ctx);
    let is_video = match &state.doc.borrow().get(id).data {
        dom::NodeData::Element(e) if e.tag == "video" => true,
        dom::NodeData::Element(e) if e.tag == "audio" => false,
        _ => return Ok(()),
    };
    // An empty data URL cannot provide a playable resource. Queue failure
    // independently of playback flags, and ignore superseded source loads.
    let url = src.split('#').next().unwrap_or_default().trim();
    if url
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
        && url
            .split_once(',')
            .is_none_or(|(_, data)| data.trim().is_empty())
    {
        let task = ctx.new_native_fn(
            "",
            0,
            Rc::new(|ctx, el, args| {
                let current = activation::attr(ctx, &el, "src")?;
                if ctx.values_strict_equal(&current, arg(args, 0)) {
                    fire(ctx, &el, "error")?;
                }
                Ok(Undefined)
            }),
        );
        schedule_media(ctx, task, &[video.clone(), Value::str(src)])?;
    }
    if !is_video {
        return Ok(());
    }
    let Some(urls) = ctx.realm_value_for_host(&ctx.global_this(), "mse.urls") else {
        return Ok(());
    };
    let old = get(ctx, video)?;
    if !matches!(old, Undefined) {
        let source = ctx.member_get(&old, "owner")?;
        set(ctx, video, Undefined)?;
        Arc::make_mut(&mut state.doc.borrow_mut().media_streams).shift_remove(&id);
        let record = get(ctx, &source)?;
        ctx.member_set(&record, "video", Null)?;
        readonly(ctx, &source, "readyState", Value::str("closed"))?;
        ctx.member_set(&source, "duration", Num(f64::NAN))?;
        let list = ctx.member_get(&source, "sourceBuffers")?;
        ctx.member_set(&list, "length", Num(0.))?;
        queue(ctx, &source, "sourceclose")?;
    }
    if !src.starts_with("blob:") {
        return Ok(());
    }
    let source = ctx.member_get(&urls, src)?;
    if matches!(source, Undefined) {
        return Ok(());
    }
    let record = get(ctx, &source)?;
    if flag(ctx, &record, "video")? {
        return Ok(());
    }
    ctx.member_set(&record, "video", video.clone())?;
    let attached = object(ctx, &[("owner", source.clone())])?;
    set(ctx, video, attached)?;
    let stream = Stream {
        muted: flag(ctx, video, "muted")?,
        volume: Some(number(ctx, video, "volume")? as f32),
        ..Default::default()
    };
    Arc::make_mut(&mut state.doc.borrow_mut().media_streams)
        .insert(id, Arc::new(Mutex::new(stream)));
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, source, args| {
            let record = get(ctx, &source)?;
            let video = ctx.member_get(&record, "video")?;
            if ctx.values_strict_equal(&video, arg(args, 0))
                && &*field(ctx, &source, "readyState")? == "closed"
            {
                readonly(ctx, &source, "readyState", Value::str("open"))?;
                fire(ctx, &source, "sourceopen")?;
            }
            Ok(Undefined)
        }),
    );
    schedule_media(ctx, task, &[source, video.clone()])
}

fn source_method(ctx: &mut Ctx, source: Value, op: &str, args: &[Value]) -> Js {
    let record = get(ctx, &source)?;
    if matches!(record, Undefined) || !flag(ctx, &record, "source")? {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    if matches!(op, "setLiveSeekableRange" | "clearLiveSeekableRange") {
        let range = if op == "setLiveSeekableRange" {
            let start = ctx.coerce_number(arg(args, 0))?;
            let end = ctx.coerce_number(arg(args, 1))?;
            if !start.is_finite() || !end.is_finite() {
                return Err(ctx.make_error("TypeError", "Expected finite times"));
            }
            Some((start, end))
        } else {
            None
        };
        if &*field(ctx, &source, "readyState")? != "open" {
            return Err(invalid(ctx));
        }
        if range.is_some_and(|(start, end)| start < 0. || end < start) {
            return Err(ctx.make_error("TypeError", "Invalid live seekable range"));
        }
        let video = ctx.member_get(&record, "video")?;
        let shared = stream(ctx, &video)?.ok_or_else(|| invalid(ctx))?;
        shared.lock().unwrap().live_seekable = range;
        return Ok(Undefined);
    }
    let video = ctx.member_get(&record, "video")?;
    if !video.boolean_value(ctx) {
        return Err(invalid(ctx));
    }
    let shared = stream(ctx, &video)?.ok_or_else(|| invalid(ctx))?;
    let list = ctx.member_get(&source, "sourceBuffers")?;
    let buffers = items(ctx, &list)?;
    match op {
        "addSourceBuffer" => {
            let mime = ctx.coerce_string(arg(args, 0))?;
            if mime.is_empty() {
                return Err(ctx.make_error("TypeError", "Empty media type"));
            }
            let Some(kind) = track(&mime) else {
                return Err(exception(
                    ctx,
                    "NotSupportedError",
                    "Unsupported media type",
                ));
            };
            if &*field(ctx, &source, "readyState")? != "open" {
                return Err(invalid(ctx));
            }
            let audio = kind == Track::Audio;
            for b in buffers {
                let info = get(ctx, &b)?;
                if flag(ctx, &info, "audio")? == audio {
                    return Err(exception(ctx, "QuotaExceededError", "Track already exists"));
                }
            }
            let b = instance(ctx, "SourceBuffer")?;
            events::handlers::init_listeners(ctx, &b)?;
            let info = object(
                ctx,
                &[
                    ("owner", source),
                    ("audio", Bool(audio)),
                    ("serial", Num(0.)),
                ],
            )?;
            set(ctx, &b, info)?;
            readonly(ctx, &b, "updating", Bool(false))?;
            ctx.member_set(&b, "timestampOffset", Num(0.))?;
            ctx.member_set(&b, "mode", Value::str("segments"))?;
            invoke(ctx, &list, "push", std::slice::from_ref(&b))?;
            Ok(b)
        }
        "removeSourceBuffer" => {
            let b = arg(args, 0);
            let Some(index) = buffers.iter().position(|v| ctx.values_strict_equal(v, b)) else {
                return Err(exception(ctx, "NotFoundError", "Unknown SourceBuffer"));
            };
            invoke(ctx, &list, "splice", &[Num(index as f64), Num(1.)])?;
            let info = get(ctx, b)?;
            let audio = flag(ctx, &info, "audio")?;
            set(ctx, b, Undefined)?;
            let mut s = shared.lock().unwrap();
            *s.input(audio) = Default::default();
            if audio || s.muxed {
                s.audio_samples.clear();
            }
            if !audio {
                s.samples.clear();
                s.muxed = false;
            }
            s.rebuild_ranges();
            s.generation += 1;
            Ok(Undefined)
        }
        _ => {
            if &*field(ctx, &source, "readyState")? != "open" {
                return Err(invalid(ctx));
            }
            for b in buffers {
                if flag(ctx, &b, "updating")? {
                    return Err(invalid(ctx));
                }
            }
            let end = {
                let mut s = shared.lock().unwrap();
                s.ended = true;
                s.ranges.last().map_or(0., |r| r.1)
            };
            ctx.member_set(&source, "duration", Num(end))?;
            readonly(ctx, &source, "readyState", Value::str("ended"))?;
            queue(ctx, &source, "sourceended")?;
            Ok(Undefined)
        }
    }
}
fn attached(ctx: &mut Ctx, b: &Value) -> Js<(Value, Value, Shared)> {
    let info = get(ctx, b)?;
    if matches!(info, Undefined) {
        return Err(invalid(ctx));
    }
    let source = ctx.member_get(&info, "owner")?;
    if matches!(source, Undefined) {
        return Err(invalid(ctx));
    }
    let record = get(ctx, &source)?;
    let video = ctx.member_get(&record, "video")?;
    if !video.boolean_value(ctx) {
        return Err(invalid(ctx));
    }
    let list = ctx.member_get(&source, "sourceBuffers")?;
    if !items(ctx, &list)?
        .iter()
        .any(|v| ctx.values_strict_equal(v, b))
    {
        return Err(invalid(ctx));
    }
    let shared = stream(ctx, &video)?.ok_or_else(|| invalid(ctx))?;
    Ok((info, video, shared))
}
fn buffer_method(ctx: &mut Ctx, b: Value, op: &str, args: &[Value]) -> Js {
    let (info, video, shared) = attached(ctx, &b)?;
    let audio = flag(ctx, &info, "audio")?;
    let serial = number(ctx, &info, "serial")? + 1.;
    let updating = flag(ctx, &b, "updating")?;
    if op == "abort" {
        ctx.member_set(&info, "serial", Num(serial))?;
        shared.lock().unwrap().input(audio).pending.clear();
        if updating {
            readonly(ctx, &b, "updating", Bool(false))?;
            queue(ctx, &b, "abort")?;
            queue(ctx, &b, "updateend")?;
        }
        return Ok(Undefined);
    }
    if updating || shared.lock().unwrap().failed {
        return Err(invalid(ctx));
    }
    let source = ctx.member_get(&info, "owner")?;
    let offset = number(ctx, &b, "timestampOffset")?;
    if !offset.is_finite() {
        return Err(ctx.make_error("TypeError", "Invalid timestamp offset"));
    }
    let mut removal = None;
    let bytes = if op == "remove" {
        let start = ctx.coerce_number(arg(args, 0))?;
        let end = ctx.coerce_number(arg(args, 1))?;
        if !start.is_finite() || start < 0. || end.is_nan() || end <= start {
            return Err(ctx.make_error("TypeError", "Invalid time range"));
        }
        removal = Some((start, end));
        Vec::new()
    } else {
        let bytes = encoding::bytes(ctx, arg(args, 0))?;
        if !room(&mut shared.lock().unwrap(), bytes.len(), audio) {
            return Err(exception(ctx, "QuotaExceededError", "SourceBuffer is full"));
        }
        bytes
    };
    if shared.lock().unwrap().ended {
        shared.lock().unwrap().ended = false;
        readonly(ctx, &source, "readyState", Value::str("open"))?;
        queue(ctx, &source, "sourceopen")?;
    }
    ctx.member_set(&info, "serial", Num(serial))?;
    readonly(ctx, &b, "updating", Bool(true))?;
    let payload = std::cell::RefCell::new(bytes);
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |ctx, b, args| {
            let bytes = payload.take();
            let Ok((info, _, shared)) = attached(ctx, &b) else {
                return Ok(Undefined);
            };
            if number(ctx, &info, "serial")? != serial {
                return Ok(Undefined);
            }
            fire(ctx, &b, "updatestart")?;
            if number(ctx, &info, "serial")? != serial || attached(ctx, &b).is_err() {
                return Ok(Undefined);
            }
            let video = arg(args, 0);
            let (ok, metadata, loaded, can_play) = {
                let mut s = shared.lock().unwrap();
                let empty = s.ranges.is_empty();
                let was_playable = playable(&s);
                let initial = s.width == 0 && s.audio.init.is_empty();
                let ok = if let Some((start, end)) = removal {
                    if !audio {
                        s.samples.retain(|f| f.pts < start || f.pts >= end);
                    }
                    if audio || s.muxed {
                        s.audio_samples.retain(|f| f.pts < start || f.pts >= end);
                    }
                    s.rebuild_ranges();
                    s.generation += 1;
                    true
                } else {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        append(&mut s, &bytes, offset, audio)
                    }))
                    .ok()
                    .flatten()
                    .is_some()
                };
                if !ok {
                    s.input(audio).pending.clear();
                    s.failed = true;
                    s.reported_error = true;
                }
                (
                    ok,
                    initial && (s.width > 0 || !s.audio.init.is_empty()),
                    empty && !s.ranges.is_empty(),
                    !was_playable && playable(&s),
                )
            };
            readonly(ctx, &b, "updating", Bool(false))?;
            if metadata {
                let source = ctx.member_get(&info, "owner")?;
                if number(ctx, &source, "duration")?.is_nan() {
                    ctx.member_set(&source, "duration", Num(f64::INFINITY))?;
                }
                queue(ctx, video, "loadedmetadata")?;
            }
            if loaded {
                queue(ctx, video, "loadeddata")?;
            }
            if can_play {
                queue(ctx, video, "canplay")?;
                if flag(ctx, video, "paused")? {
                    if loaded && flag(ctx, video, "autoplay")? {
                        invoke(ctx, video, "play", &[])?;
                    }
                } else {
                    // Queue playing after canplay, before the next tick can
                    // report the same transition from the decoder clock.
                    shared.lock().unwrap().waiting = false;
                    queue(ctx, video, "playing")?;
                }
            }
            if !ok {
                let source = ctx.member_get(&info, "owner")?;
                shared.lock().unwrap().ended = true;
                readonly(ctx, &source, "readyState", Value::str("ended"))?;
                queue(ctx, &source, "sourceended")?;
                queue(ctx, video, "error")?;
            }
            fire(ctx, &b, if ok { "update" } else { "error" })?;
            fire(ctx, &b, "updateend")?;
            Ok(Undefined)
        }),
    );
    schedule_media(ctx, task, &[b, video])?;
    Ok(Undefined)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let records = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "mse.records", records);
    let urls = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "mse.urls", urls);
    let ctor = constructor(ctx, "MediaSource", 0, |ctx, obj, _| {
        events::handlers::init_listeners(ctx, obj)?;
        let record = object(ctx, &[("source", Bool(true)), ("video", Null)])?;
        set(ctx, obj, record)?;
        let list = ctx.make_array(vec![]);
        readonly(ctx, obj, "sourceBuffers", list.clone())?;
        readonly(ctx, obj, "activeSourceBuffers", list)?;
        readonly(ctx, obj, "readyState", Value::str("closed"))?;
        ctx.member_set(obj, "duration", Num(f64::NAN))?;
        Ok(Undefined)
    })?;
    let p = ctx.member_get(&ctor, "prototype")?;
    let parent = prototype(ctx, "EventTarget")?;
    collections::reflect(ctx, "setPrototypeOf", &[p.clone(), parent])?;
    let query = ctx.new_native_fn(
        "isTypeSupported",
        1,
        Rc::new(|ctx, _, args| {
            if args.is_empty() {
                return Err(ctx.make_error("TypeError", "Missing media type"));
            }
            Ok(Bool(track(&ctx.coerce_string(&args[0])?).is_some()))
        }),
    );
    hidden(ctx, &ctor, "isTypeSupported", query)?;
    readonly(ctx, &ctor, "canConstructInDedicatedWorker", Bool(false))?;
    hidden(ctx, &g, "MediaSource", ctor)?;
    methods(
        ctx,
        &p,
        &[
            ("addSourceBuffer", 1),
            ("removeSourceBuffer", 1),
            ("endOfStream", 0),
            ("setLiveSeekableRange", 2),
            ("clearLiveSeekableRange", 0),
        ],
        source_method,
    )?;
    wrappers::Interfaces::new(ctx)?.install(ctx, "SourceBuffer", Some("EventTarget"), true)?;
    let p = prototype(ctx, "SourceBuffer")?;
    methods(
        ctx,
        &p,
        &[("appendBuffer", 1), ("abort", 0), ("remove", 2)],
        buffer_method,
    )?;
    let get = ctx.new_native_fn(
        "get buffered",
        0,
        Rc::new(|ctx, b, _| {
            let (info, _, shared) = attached(ctx, &b)?;
            let audio = flag(ctx, &info, "audio")?;
            let ranges = {
                let s = shared.lock().unwrap();
                if audio {
                    &s.audio_ranges
                } else if s.muxed {
                    &s.ranges
                } else {
                    &s.video_ranges
                }
                .clone()
            };
            time_ranges(ctx, ranges)
        }),
    );
    ctx.define_accessor_value(&p, "buffered", Some(get), None, true);
    video::install(ctx)
}

/// Collect playback transitions without holding the document or stream lock
/// while handlers run. A handler can remove or replace a later video.
pub(crate) fn notifications(doc: &dom::Document) -> Vec<(NodeId, Shared, &'static str)> {
    let mut output = vec![];
    for (&id, shared) in doc.media_streams.iter() {
        let mut s = shared.lock().unwrap();
        let mut notify = |kind| output.push((id, shared.clone(), kind));
        // Seeking is independent of play/pause. A new seek supersedes the
        // previous target, and an unbuffered seek waits for a later append.
        if s.seeking {
            if !s.seek_announced {
                s.seek_announced = true;
                notify("seeking");
            } else if playable(&s)
                || (s.ended && s.ranges.last().is_some_and(|r| r.1 == s.position))
            {
                s.seeking = false;
                s.last_update = s.position;
                notify("timeupdate");
                notify("seeked");
            }
        }
        if doc.media_playing.get(&id) != Some(&true) {
            continue;
        }
        if s.failed {
            if !s.reported_error {
                notify("error");
                s.reported_error = true;
            }
            continue;
        }
        let Some(&(_, end)) = s.ranges.last() else {
            continue;
        };
        let finished = s.ended && s.position >= end;
        if (s.position - s.last_update).abs() >= 0.25 || (finished && !s.reported_end) {
            s.last_update = s.position;
            notify("timeupdate");
        }
        if finished
            && s.progressive_audio.is_some()
            && matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.attrs.contains_key("loop"))
        {
            s.position = 0.;
            s.generation += 1;
            s.last_update = 0.;
            continue;
        }
        if finished && !s.reported_end {
            notify("ended");
        }
        s.reported_end = finished;
        let stalled = !finished && !playable(&s);
        if stalled != s.waiting && !finished {
            notify(if stalled { "waiting" } else { "playing" });
        }
        s.waiting = stalled;
    }
    output
}

pub(crate) fn notify(ctx: &mut Ctx, id: NodeId, shared: Shared, kind: &str) -> Js {
    if host_state(ctx)
        .doc
        .borrow()
        .media_streams
        .get(&id)
        .is_some_and(|s| Arc::ptr_eq(s, &shared))
    {
        let raw = Num(id.0 as f64);
        let video = call(ctx, "__nodeById", std::slice::from_ref(&raw))?;
        if kind == "seeked" && shared.lock().unwrap().seeking {
            return Ok(Undefined);
        }
        if kind == "ended"
            || (kind == "error" && shared.lock().unwrap().progressive_audio.is_some())
        {
            call(ctx, "__mediaPlaying", &[raw, Bool(false)])?;
        }
        fire(ctx, &video, kind)?;
    }
    Ok(Undefined)
}
