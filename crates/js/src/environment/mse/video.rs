use super::*;

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let p = prototype(ctx, "HTMLVideoElement")?;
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
                if matches!(key, "buffered" | "seekable" | "played") {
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
                    "readyState" => Num(if !s.samples.is_empty() {
                        4.
                    } else if s.width > 0 {
                        1.
                    } else {
                        0.
                    }),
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
                        s.generation += 1;
                    }
                    Ok(Undefined)
                }),
            )
        });
        ctx.define_accessor_value(&p, key, Some(get), set, true);
    }
    Ok(())
}
