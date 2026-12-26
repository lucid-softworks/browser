use super::*;

pub(super) fn time_ranges(ctx: &mut Ctx, ranges: Vec<(f64, f64)>) -> Js {
    let result = instance(ctx, "TimeRanges")?;
    readonly(ctx, &result, "length", Num(ranges.len() as f64))?;
    for key in ["start", "end"] {
        let ranges = ranges.clone();
        let f = ctx.new_native_fn(
            key,
            1,
            Rc::new(move |ctx, _, args| {
                let i = ctx.coerce_number(arg(args, 0))? as i64;
                let Some((start, end)) = ranges.get(i as usize) else {
                    return Err(exception(ctx, "IndexSizeError", "No such time range"));
                };
                Ok(Num(if key == "start" { *start } else { *end }))
            }),
        );
        hidden(ctx, &result, key, f)?;
    }
    Ok(result)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    wrappers::Interfaces::new(ctx)?.install(ctx, "TimeRanges", None, true)?;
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
                let s = shared.as_ref().map(|s| s.lock().unwrap());
                let empty = Stream::default();
                let s = s.as_deref().unwrap_or(&empty);
                let end = s.ranges.last().map_or(0., |r| r.1);
                Ok(match key {
                    "currentTime" => Num(s.position),
                    "buffered" | "seekable" => return time_ranges(ctx, s.ranges.clone()),
                    "played" => return time_ranges(ctx, s.played.clone()),
                    "videoWidth" => Num(s.width as f64),
                    "videoHeight" => Num(s.height as f64),
                    "duration" => Num(if s.ended {
                        end
                    } else if s.width > 0 {
                        f64::INFINITY
                    } else {
                        f64::NAN
                    }),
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
