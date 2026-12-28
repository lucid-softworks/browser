//! AudioContext lifetime, sample clock and in-memory PCM buffers.
//! Offline rendering is independent of device output.
mod offline;
use super::*;

const CONTEXTS: &str = "audio.contexts";
const BUFFERS: &str = "audio.buffers";

fn record(ctx: &mut Ctx, key: &str, obj: &Value) -> Js {
    let map = collections::root(ctx, key);
    let data = invoke(ctx, &map, "get", std::slice::from_ref(obj))?;
    if matches!(data, Undefined) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    Ok(data)
}

fn sample_rate(ctx: &mut Ctx, value: &Value) -> Js<f64> {
    let rate = ctx.coerce_number(value)? as f32;
    if !(3000.0..=768000.0).contains(&rate) {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Unsupported sample rate",
        ));
    }
    Ok(rate.into())
}

fn buffer(ctx: &mut Ctx, obj: &Value, channels: &Value, length: &Value, rate: &Value) -> Js {
    let channels = ctx.coerce_number(channels)? as usize;
    let length = ctx.coerce_number(length)? as usize;
    let rate = sample_rate(ctx, rate)?;
    check_size(ctx, channels, length)?;
    let float = global(ctx, "Float32Array")?;
    let data = (0..channels)
        .map(|_| ctx.construct_value(float.clone(), &[Num(length as f64)]))
        .collect::<Js<Vec<_>>>()?;
    let planes = ctx.make_array(data);
    let info = object(
        ctx,
        &[
            ("sampleRate", Num(rate)),
            ("length", Num(length as f64)),
            ("numberOfChannels", Num(channels as f64)),
            ("duration", Num(length as f64 / rate)),
            ("planes", planes),
        ],
    )?;
    let map = collections::root(ctx, BUFFERS);
    invoke(ctx, &map, "set", &[obj.clone(), info])
}

fn check_size(ctx: &mut Ctx, channels: usize, length: usize) -> Js<()> {
    // Bound a single allocation to 64 MiB across all channels.
    if !(1..=32).contains(&channels) || length == 0 || length > (16 << 20) / channels {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Unsupported audio buffer dimensions",
        ));
    }
    Ok(())
}

fn now(ctx: &mut Ctx) -> f64 {
    host_state(ctx).clock_origin.get().elapsed().as_secs_f64()
}

fn time(ctx: &mut Ctx, data: &Value) -> Js<f64> {
    let elapsed = number(ctx, data, "elapsed")?;
    if &*field(ctx, data, "state")? != "running" {
        return Ok(elapsed);
    }
    let start = number(ctx, data, "start")?;
    let rate = number(ctx, data, "sampleRate")?;
    Ok(elapsed + ((now(ctx) - start).max(0.) * rate / 128.).floor() * 128. / rate)
}

fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let data = record(ctx, CONTEXTS, &obj)?;
    if op == "createBuffer" {
        if args.len() < 3 {
            return Err(ctx.make_error("TypeError", "Expected channels, length and sample rate"));
        }
        let proto = prototype(ctx, "AudioBuffer")?;
        let result = ctx.new_object_with_proto(&proto);
        buffer(ctx, &result, &args[0], &args[1], &args[2])?;
        return Ok(result);
    }
    let state = field(ctx, &data, "state")?;
    if &*state == "closed" {
        let err = exception(ctx, "InvalidStateError", "AudioContext is closed");
        return promise(ctx, Err(err));
    }
    let next = match op {
        "suspend" => "suspended",
        "resume" => "running",
        _ => "closed",
    };
    if &*state != next {
        let elapsed = time(ctx, &data)?;
        ctx.member_set(&data, "elapsed", Num(elapsed))?;
        let start = now(ctx);
        ctx.member_set(&data, "start", Num(start))?;
        ctx.member_set(&data, "state", Value::str(next))?;
        let ev = event(ctx, "Event", "statechange", &[])?;
        invoke(ctx, &obj, "dispatchEvent", &[ev])?;
    }
    promise(ctx, Ok(Undefined))
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    for key in [CONTEXTS, BUFFERS] {
        let weak = global(ctx, "WeakMap")?;
        let map = ctx.construct_value(weak, &[])?;
        ctx.set_realm_value_for_host(&g, key, map);
    }
    let ctor = constructor(ctx, "AudioContext", 0, |ctx, obj, args| {
        let rate = match arg(args, 0) {
            Undefined | Null => Undefined,
            options if options.as_obj().is_some() => ctx.member_get(options, "sampleRate")?,
            _ => return Err(ctx.make_error("TypeError", "Expected AudioContextOptions")),
        };
        let rate = if matches!(rate, Undefined) {
            48000.
        } else {
            sample_rate(ctx, &rate)?
        };
        events::handlers::init_listeners(ctx, obj)?;
        let start = now(ctx);
        let data = object(
            ctx,
            &[
                ("sampleRate", Num(rate)),
                ("state", Value::str("running")),
                ("elapsed", Num(0.)),
                ("start", Num(start)),
            ],
        )?;
        let map = collections::root(ctx, CONTEXTS);
        invoke(ctx, &map, "set", &[obj.clone(), data.clone()])?;
        offline::destination(ctx, obj, &data)
    })?;
    hidden(ctx, &g, "AudioContext", ctor)?;
    let buf = constructor(ctx, "AudioBuffer", 1, |ctx, obj, args| {
        let opts = arg(args, 0);
        let mut channels = ctx.member_get(opts, "numberOfChannels")?;
        if matches!(channels, Undefined) {
            channels = Num(1.);
        }
        let length = ctx.member_get(opts, "length")?;
        let rate = ctx.member_get(opts, "sampleRate")?;
        if matches!(length, Undefined) || matches!(rate, Undefined) {
            return Err(ctx.make_error("TypeError", "Expected length and sampleRate"));
        }
        buffer(ctx, obj, &channels, &length, &rate)
    })?;
    hidden(ctx, &g, "AudioBuffer", buf)?;
    let interfaces = wrappers::Interfaces::new(ctx)?;
    interfaces.install(ctx, "AudioContext", Some("EventTarget"), false)?;
    let context = prototype(ctx, "AudioContext")?;
    let audio_buffer = prototype(ctx, "AudioBuffer")?;
    for (proto, key, names) in [
        (
            &context,
            CONTEXTS,
            &["state", "sampleRate", "currentTime", "destination"][..],
        ),
        (
            &audio_buffer,
            BUFFERS,
            &["length", "duration", "numberOfChannels", "sampleRate"][..],
        ),
    ] {
        for &name in names {
            let get = ctx.new_native_fn(
                name,
                0,
                Rc::new(move |ctx, obj, _| {
                    let data = record(ctx, key, &obj)?;
                    if name == "currentTime" {
                        return time(ctx, &data).map(Num);
                    }
                    ctx.member_get(&data, name)
                }),
            );
            ctx.define_accessor_value(proto, name, Some(get), None, true);
        }
    }
    methods(
        ctx,
        &audio_buffer,
        &[("getChannelData", 1)],
        |ctx, obj, _, args| {
            let data = record(ctx, BUFFERS, &obj)?;
            let channel = ctx.coerce_number(arg(args, 0))?.trunc();
            if !(0.0..number(ctx, &data, "numberOfChannels")?).contains(&channel) {
                return Err(exception(ctx, "IndexSizeError", "Invalid audio channel"));
            }
            let planes = ctx.member_get(&data, "planes")?;
            ctx.member_get(&planes, &(channel as usize).to_string())
        },
    )?;
    methods(
        ctx,
        &context,
        &[
            ("suspend", 0),
            ("resume", 0),
            ("close", 0),
            ("createBuffer", 3),
        ],
        operation,
    )?;
    offline::install(ctx)
}
