use super::*;

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let p = prototype(ctx, "HTMLVideoElement")?;
    let media = prototype(ctx, "HTMLMediaElement")?;
    for (key, storage) in [("volume", "__mediaVolume"), ("muted", "__mediaMuted")] {
        let get = ctx.new_native_fn(
            "get",
            0,
            Rc::new(move |ctx, video, _| {
                let value = ctx.member_get(&video, storage)?;
                if !matches!(value, Undefined) {
                    return Ok(value);
                }
                if key == "volume" {
                    Ok(Num(1.))
                } else {
                    Ok(Bool(flag(ctx, &video, "defaultMuted")?))
                }
            }),
        );
        let set = ctx.new_native_fn(
            "set",
            1,
            Rc::new(move |ctx, video, args| {
                let value = if key == "volume" {
                    let n = ctx.coerce_number(arg(args, 0))?;
                    if !n.is_finite() {
                        return Err(ctx.make_error("TypeError", "Invalid volume"));
                    }
                    if !(0.0..=1.0).contains(&n) {
                        return Err(exception(ctx, "IndexSizeError", "Invalid volume"));
                    }
                    Num(n)
                } else {
                    Bool(arg(args, 0).boolean_value(ctx))
                };
                let old = ctx.member_get(&video, key)?;
                let changed = !ctx.values_strict_equal(&old, &value);
                hidden(ctx, &video, storage, value.clone())?;
                if let Some(shared) = stream(ctx, &video)? {
                    let mut s = shared.lock().unwrap();
                    match value {
                        Num(n) => s.volume = Some(n as f32),
                        Bool(m) => s.muted = m,
                        _ => unreachable!(),
                    }
                }
                if changed {
                    queue(ctx, &video, "volumechange")?;
                }
                Ok(Undefined)
            }),
        );
        // Both audio and video follow the muted attribute until the first
        // assignment, even one that sets the same effective value.
        let prototype = &media;
        ctx.define_accessor_value(prototype, key, Some(get), Some(set), true);
    }
    for key in [
        "currentTime",
        "buffered",
        "played",
        "seekable",
        "videoWidth",
        "videoHeight",
        "duration",
        "readyState",
        "paused",
        "seeking",
        "ended",
    ] {
        let get = ctx.new_native_fn(
            "get",
            0,
            Rc::new(move |ctx, video, _| {
                if key == "paused" {
                    let raw = ctx.member_get(&video, "__node")?;
                    let id = wrappers::node_id(ctx, &raw).ok_or_else(|| invalid(ctx))?;
                    return Ok(Bool(
                        host_state(ctx).doc.borrow().media_playing.get(&id) != Some(&true),
                    ));
                }
                let shared = stream(ctx, &video)?;
                if shared.is_none() && matches!(key, "videoWidth" | "videoHeight" | "readyState") {
                    let raw = ctx.member_get(&video, "__node")?;
                    let id = wrappers::node_id(ctx, &raw).ok_or_else(|| invalid(ctx))?;
                    let state = host_state(ctx);
                    if state.image_readbacks.borrow().contains_key(&id.0) {
                        if let Some(&(w, h)) = state.image_natural.borrow().get(&id.0) {
                            return Ok(Num(match key {
                                "videoWidth" => w as f64,
                                "videoHeight" => h as f64,
                                _ => 4.,
                            }));
                        }
                    }
                }
                if key == "seekable" {
                    let Some(shared) = shared else {
                        return time_ranges(ctx, vec![]);
                    };
                    let record = get(ctx, &video)?;
                    let source = ctx.member_get(&record, "owner")?;
                    let duration = number(ctx, &source, "duration")?;
                    let ranges = seekable(duration, &shared.lock().unwrap());
                    return time_ranges(ctx, ranges);
                }
                if matches!(key, "buffered" | "played") {
                    let ranges = shared
                        .map(|s| {
                            let s = s.lock().unwrap();
                            if key == "played" {
                                s.played.clone()
                            } else {
                                s.ranges.clone()
                            }
                        })
                        .unwrap_or_default();
                    return time_ranges(ctx, ranges);
                }
                if key == "duration" && shared.is_some() {
                    if let Some(s) = &shared {
                        let s = s.lock().unwrap();
                        if s.progressive_audio.is_some() {
                            return Ok(Num(s.progressive_duration.unwrap_or(f64::NAN)));
                        }
                    }
                    let record = get(ctx, &video)?;
                    let source = ctx.member_get(&record, "owner")?;
                    return ctx.member_get(&source, "duration");
                }
                let s = shared.as_ref().map(|s| s.lock().unwrap());
                let empty = Stream::default();
                let s = s.as_deref().unwrap_or(&empty);
                let end = s.ranges.last().map_or(0., |r| r.1);
                Ok(match key {
                    "currentTime" => Num(s.position),
                    "videoWidth" => Num(s.width as f64),
                    "videoHeight" => Num(s.height as f64),
                    "duration" => Num(f64::NAN),
                    "seeking" => Bool(s.seeking),
                    "readyState" => Num(
                        if playable(s) || (!s.ranges.is_empty() && s.ended && s.position == end) {
                            4.
                        } else if s.width > 0 || !s.audio.init.is_empty() {
                            1.
                        } else {
                            0.
                        },
                    ),
                    _ => Bool(s.ended && s.position >= end),
                })
            }),
        );
        let set = (key == "currentTime").then(|| {
            ctx.new_native_fn(
                "set currentTime",
                1,
                Rc::new(|ctx, video, args| {
                    let value = ctx.coerce_number(arg(args, 0))?;
                    if !value.is_finite() {
                        return Err(ctx.make_error("TypeError", "Invalid time"));
                    }
                    if let Some(shared) = stream(ctx, &video)? {
                        let mut s = shared.lock().unwrap();
                        s.position = value.max(0.);
                        s.seeking = true;
                        s.seek_announced = false;
                        s.generation += 1;
                    }
                    Ok(Undefined)
                }),
            )
        });
        let prototype = if matches!(
            key,
            "paused"
                | "currentTime"
                | "played"
                | "buffered"
                | "ended"
                | "readyState"
                | "seeking"
                | "duration"
        ) {
            &media
        } else {
            &p
        };
        ctx.define_accessor_value(prototype, key, Some(get), set, true);
    }
    Ok(())
}

// MSE extends the HTML seekable algorithm for an unbounded presentation.
// Seekable spans gaps even though buffered must preserve them.
fn seekable(duration: f64, stream: &Stream) -> Vec<(f64, f64)> {
    if duration.is_nan() {
        return vec![];
    }
    if duration != f64::INFINITY {
        return vec![(0., duration)];
    }
    match (
        stream.live_seekable,
        stream.ranges.first(),
        stream.ranges.last(),
    ) {
        (Some((a, b)), Some(first), Some(last)) => vec![(a.min(first.0), b.max(last.1))],
        (Some(range), _, _) => vec![range],
        (None, _, Some(last)) => vec![(0., last.1)],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn infinite_seekable_spans_disjoint_buffered_ranges() {
        let mut s = Stream {
            ranges: vec![(12., 13.), (15., 17.)],
            ..Default::default()
        };
        assert_eq!(seekable(f64::INFINITY, &s), vec![(0., 17.)]);
        s.live_seekable = Some((20., 22.));
        assert_eq!(seekable(f64::INFINITY, &s), vec![(12., 22.)]);
        s.live_seekable = Some((1., 3.));
        assert_eq!(seekable(f64::INFINITY, &s), vec![(1., 17.)]);
        assert_eq!(s.ranges.len(), 2);
    }
}
