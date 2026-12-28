//! Offline contexts render connected inputs in blocks, including a short final block.
use super::*;
mod render;
const NODES: &str = "audio.nodes";
const SOURCES: &[&str] = &[
    "OscillatorNode",
    "ConstantSourceNode",
    "AudioBufferSourceNode",
];

fn option(ctx: &mut Ctx, opts: &Value, key: &str, default: Value) -> Js {
    if matches!(opts, Undefined | Null) {
        return Ok(default);
    }
    match ctx.member_get(opts, key)? {
        Undefined => Ok(default),
        v => Ok(v),
    }
}

fn context(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let (channels, length, rate, hint) = if args.len() == 1 && args[0].as_obj().is_some() {
        let opts = &args[0];
        (
            option(ctx, opts, "numberOfChannels", Num(1.))?,
            ctx.member_get(opts, "length")?,
            ctx.member_get(opts, "sampleRate")?,
            ctx.member_get(opts, "renderSizeHint")?,
        )
    } else if args.len() >= 3 {
        (args[0].clone(), args[1].clone(), args[2].clone(), Undefined)
    } else {
        return Err(ctx.make_error(
            "TypeError",
            "Expected OfflineAudioContext options or channels, length and rate",
        ));
    };
    if matches!(length, Undefined) || matches!(rate, Undefined) {
        return Err(ctx.make_error("TypeError", "Expected length and sampleRate"));
    }
    let rate = sample_rate(ctx, &rate)?;
    let channels = ctx.coerce_number(&channels)? as usize;
    let length = ctx.coerce_number(&length)? as usize;
    check_size(ctx, channels, length)?;
    let quantum = match hint {
        Undefined => 128.,
        Value::Str(ref s) if matches!(&**s, "default" | "hardware") => 128.,
        Num(n) => n.trunc(),
        _ => return Err(ctx.make_error("TypeError", "Invalid renderSizeHint")),
    };
    if !(1.0..=(rate * 6.).floor()).contains(&quantum) {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Unsupported render quantum",
        ));
    }
    events::handlers::init_listeners(ctx, obj)?;
    let data = object(
        ctx,
        &[
            ("sampleRate", Num(rate)),
            ("length", Num(length as f64)),
            ("channels", Num(channels as f64)),
            ("renderQuantumSize", Num(quantum)),
            ("state", Value::str("suspended")),
            ("currentTime", Num(0.)),
        ],
    )?;
    let map = collections::root(ctx, CONTEXTS);
    invoke(ctx, &map, "set", &[obj.clone(), data.clone()])?;
    destination(ctx, obj, &data)
}

pub(super) fn destination(ctx: &mut Ctx, obj: &Value, data: &Value) -> Js {
    let dest = instance(ctx, "AudioDestinationNode")?;
    node(
        ctx,
        &dest,
        "AudioDestinationNode",
        std::slice::from_ref(obj),
    )?;
    ctx.member_set(data, "destination", dest)?;
    Ok(Undefined)
}

fn parameter(ctx: &mut Ctx, context: &Value, value: Value) -> Js {
    let obj = instance(ctx, "AudioParam")?;
    let initial = ctx.coerce_number(&value)?;
    readonly(ctx, &obj, "defaultValue", Num(initial))?;
    let timeline = Rc::new(RefCell::new(vec![(0., initial)]));
    let clock = lumen::embed::WeakObject::new(context).unwrap();
    let events = timeline.clone();
    let get = ctx.new_native_fn(
        "get value",
        0,
        Rc::new(move |ctx, _, _| {
            let t = match clock.upgrade() {
                Some(context) => number(ctx, &context, "currentTime")?,
                None => 0.,
            };
            let events = events.borrow();
            Ok(Num(events
                .iter()
                .rev()
                .find(|e| e.0 <= t)
                .unwrap_or(&events[0])
                .1))
        }),
    );
    let events = timeline.clone();
    let set = ctx.new_native_fn(
        "set value",
        1,
        Rc::new(move |ctx, _, args| {
            let v = ctx.coerce_number(arg(args, 0))?;
            if !v.is_finite() {
                return Err(ctx.make_error("TypeError", "Expected a finite value"));
            }
            events.borrow_mut()[0].1 = v;
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(&obj, "value", Some(get), Some(set), true);
    let schedule = ctx.new_native_fn(
        "setValueAtTime",
        2,
        Rc::new(move |ctx, obj, args| {
            let value = ctx.coerce_number(arg(args, 0))?;
            let time = ctx.coerce_number(arg(args, 1))?;
            if !value.is_finite() || !time.is_finite() {
                return Err(ctx.make_error("TypeError", "Expected finite value and time"));
            }
            if time < 0. {
                return Err(ctx.make_error("RangeError", "Negative event time"));
            }
            let mut events = timeline.borrow_mut();
            let i = events.partition_point(|e| e.0 < time);
            if events.get(i).is_some_and(|e| e.0 == time) {
                events[i].1 = value;
            } else {
                events.insert(i, (time, value));
            }
            Ok(obj)
        }),
    );
    hidden(ctx, &obj, "setValueAtTime", schedule)?;
    Ok(obj)
}

fn node(ctx: &mut Ctx, obj: &Value, kind: &str, args: &[Value]) -> Js {
    let context = arg(args, 0);
    let context_data = record(ctx, CONTEXTS, context)?;
    let inputs = ctx.make_array(vec![]);
    let data = object(
        ctx,
        &[
            ("kind", Value::str(kind)),
            ("inputs", inputs),
            ("context", context_data),
        ],
    )?;
    let options = arg(args, 1);
    readonly(ctx, obj, "context", context.clone())?;
    let mut inputs = if SOURCES.contains(&kind) { 0. } else { 1. };
    let mut outputs = if kind == "AudioDestinationNode" {
        0.
    } else {
        1.
    };
    if matches!(kind, "ChannelMergerNode" | "ChannelSplitterNode") {
        let merger = kind == "ChannelMergerNode";
        let key = if merger {
            "numberOfInputs"
        } else {
            "numberOfOutputs"
        };
        let count = option(ctx, options, key, Num(6.))?;
        let count = ctx.coerce_number(&count)?.trunc();
        if !(1. ..=32.).contains(&count) {
            return Err(exception(ctx, "IndexSizeError", "Invalid channel count"));
        }
        if merger {
            inputs = count;
        } else {
            outputs = count;
        }
    }
    readonly(ctx, obj, "numberOfInputs", Num(inputs))?;
    readonly(ctx, obj, "numberOfOutputs", Num(outputs))?;
    let param = match kind {
        "OscillatorNode" => Some(("frequency", 440.)),
        "ConstantSourceNode" => Some(("offset", 1.)),
        "GainNode" => Some(("gain", 1.)),
        "DelayNode" => Some(("delayTime", 0.)),
        "StereoPannerNode" => Some(("pan", 0.)),
        "BiquadFilterNode" => Some(("frequency", 350.)),
        _ => None,
    };
    if let Some((name, default)) = param {
        let value = option(ctx, options, name, Num(default))?;
        let param = parameter(ctx, context, value)?;
        readonly(ctx, obj, name, param.clone())?;
        ctx.member_set(&data, "param", param)?;
    }
    if kind == "BiquadFilterNode" {
        let ty = option(ctx, options, "type", Value::str("lowpass"))?;
        ctx.member_set(obj, "type", ty)?;
        for (key, default) in [("Q", 1.), ("gain", 0.), ("detune", 0.)] {
            let value = option(ctx, options, key, Num(default))?;
            let param = parameter(ctx, context, value)?;
            readonly(ctx, obj, key, param)?;
        }
    }
    if matches!(kind, "AudioBufferSourceNode" | "ConvolverNode") {
        let buf = option(ctx, options, "buffer", Null)?;
        ctx.member_set(obj, "buffer", buf)?;
    }
    if kind == "IIRFilterNode" {
        for key in ["feedforward", "feedback"] {
            let values = option(ctx, options, key, Undefined)?;
            if matches!(values, Undefined) {
                return Err(ctx.make_error("TypeError", "Missing IIR coefficients"));
            }
            let len = number(ctx, &values, "length")?;
            if !(1.0..=20.).contains(&len) {
                return Err(exception(
                    ctx,
                    "NotSupportedError",
                    "Invalid IIR coefficient count",
                ));
            }
            let mut coeff = vec![];
            for i in 0..len as usize {
                coeff.push(Num(number(ctx, &values, &i.to_string())?));
            }
            let coeff = ctx.make_array(coeff);
            ctx.member_set(&data, key, coeff)?;
        }
    }
    let map = collections::root(ctx, NODES);
    invoke(ctx, &map, "set", &[obj.clone(), data])
}
fn connect(ctx: &mut Ctx, source: Value, _: &str, args: &[Value]) -> Js {
    let dest = arg(args, 0);
    let data = record(ctx, NODES, dest)?;
    let from = record(ctx, NODES, &source)?;
    let a = ctx.member_get(&data, "context")?;
    let b = ctx.member_get(&from, "context")?;
    if !Rc::ptr_eq(a.as_obj().unwrap(), b.as_obj().unwrap()) {
        return Err(exception(
            ctx,
            "InvalidAccessError",
            "Mismatched audio contexts",
        ));
    }
    let inputs = ctx.member_get(&data, "inputs")?;
    if !invoke(ctx, &inputs, "includes", std::slice::from_ref(&source))?.boolean_value(ctx) {
        invoke(ctx, &inputs, "push", &[source])?;
    }
    Ok(dest.clone())
}
fn start(ctx: &mut Ctx, obj: Value, _: &str, args: &[Value]) -> Js {
    let data = record(ctx, NODES, &obj)?;
    if !matches!(ctx.member_get(&data, "when")?, Undefined) {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "Source already started",
        ));
    }
    let when = if matches!(arg(args, 0), Undefined) {
        0.
    } else {
        ctx.coerce_number(arg(args, 0))?
    };
    if !when.is_finite() || when < 0. {
        return Err(ctx.make_error("RangeError", "Invalid start time"));
    }
    ctx.member_set(&data, "when", Num(when))?;
    Ok(Undefined)
}
fn run(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    if op == "createBuffer" {
        return operation(ctx, obj, op, args);
    }
    let data = record(ctx, CONTEXTS, &obj)?;
    if &*field(ctx, &data, "state")? != "suspended" {
        let err = exception(ctx, "InvalidStateError", "Rendering already started");
        return promise(ctx, Err(err));
    }
    ctx.member_set(&data, "state", Value::str("running"))?;
    let result = render::output(ctx, &data);
    ctx.member_set(&data, "state", Value::str("closed"))?;
    promise(ctx, result)
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, NODES, map);
    let ctor = constructor(ctx, "OfflineAudioContext", 1, context)?;
    hidden(ctx, &g, "OfflineAudioContext", ctor)?;
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "OfflineAudioContext", Some("EventTarget"), false)?;
    let proto = prototype(ctx, "OfflineAudioContext")?;
    for key in [
        "length",
        "sampleRate",
        "renderQuantumSize",
        "state",
        "currentTime",
        "destination",
    ] {
        let get = ctx.new_native_fn(
            key,
            0,
            Rc::new(move |ctx, obj, _| {
                let data = record(ctx, CONTEXTS, &obj)?;
                ctx.member_get(&data, key)
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    methods(
        ctx,
        &proto,
        &[("startRendering", 0), ("createBuffer", 3)],
        run,
    )?;
    api.install(ctx, "AudioParam", None, true)?;
    api.install(ctx, "AudioNode", Some("EventTarget"), true)?;
    let proto = prototype(ctx, "AudioNode")?;
    methods(ctx, &proto, &[("connect", 1)], connect)?;
    api.install(ctx, "AudioDestinationNode", Some("AudioNode"), true)?;
    for &name in SOURCES.iter().chain(&[
        "GainNode",
        "BiquadFilterNode",
        "DelayNode",
        "DynamicsCompressorNode",
        "WaveShaperNode",
        "PannerNode",
        "StereoPannerNode",
        "AnalyserNode",
        "IIRFilterNode",
        "ConvolverNode",
        "ChannelMergerNode",
        "ChannelSplitterNode",
    ]) {
        let ctor = constructor(
            ctx,
            name,
            if name == "IIRFilterNode" { 2 } else { 1 },
            move |ctx, obj, args| node(ctx, obj, name, args),
        )?;
        hidden(ctx, &g, name, ctor)?;
        api.install(ctx, name, Some("AudioNode"), false)?;
        if SOURCES.contains(&name) {
            let proto = prototype(ctx, name)?;
            methods(ctx, &proto, &[("start", 0)], start)?;
        }
    }
    // Both types of context build the same graph, with distinct destinations.
    for context in ["AudioContext", "OfflineAudioContext"] {
        let prototype = prototype(ctx, context)?;
        for (method, kind) in [
            ("createBiquadFilter", "BiquadFilterNode"),
            ("createGain", "GainNode"),
            ("createBufferSource", "AudioBufferSourceNode"),
            ("createOscillator", "OscillatorNode"),
            ("createConstantSource", "ConstantSourceNode"),
            ("createAnalyser", "AnalyserNode"),
            ("createChannelMerger", "ChannelMergerNode"),
            ("createChannelSplitter", "ChannelSplitterNode"),
        ] {
            let factory = ctx.new_native_fn(
                method,
                0,
                Rc::new(move |ctx, obj, args| {
                    let result = instance(ctx, kind)?;
                    let options = match kind {
                        "ChannelMergerNode" => {
                            object(ctx, &[("numberOfInputs", arg(args, 0).clone())])?
                        }
                        "ChannelSplitterNode" => {
                            object(ctx, &[("numberOfOutputs", arg(args, 0).clone())])?
                        }
                        _ => Undefined,
                    };
                    node(ctx, &result, kind, &[obj, options])?;
                    Ok(result)
                }),
            );
            hidden(ctx, &prototype, method, factory)?;
        }
    }
    Ok(())
}
