//! Document-local Web Audio. Render to the desktop or a silent sink, with a bounded mono
//! mix for each active tab capture. There is no machine-wide audio input.
use crate::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value as Json};
use std::{
    collections::VecDeque,
    sync::{Mutex, Weak},
};
use web_audio_api::{
    context::{AudioContext, AudioContextOptions, BaseAudioContext},
    node::{
        AudioBufferSourceNode, AudioNode, AudioScheduledSourceNode, ConstantSourceNode, GainNode,
        OscillatorNode, OscillatorType,
    },
};

static PLAYBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "desktop-audio")]
pub fn enable_audio_output() {
    PLAYBACK.store(true, std::sync::atomic::Ordering::Relaxed);
}
use std::time::Instant;
use web_audio_api::worklet::{
    AudioParamValues, AudioWorkletGlobalScope, AudioWorkletNode, AudioWorkletNodeOptions,
    AudioWorkletProcessor,
};
struct Block {
    rendered: Instant,
    samples: [f32; 128],
    audible: bool,
}
// The platform stream destination buffers just one render quantum. A
// nonblocking queue lets the mixer tolerate ordinary scheduling jitter.
struct Speaker {
    tx: std::sync::mpsc::SyncSender<Block>,
    muted: Arc<std::sync::atomic::AtomicBool>,
}
impl AudioWorkletProcessor for Speaker {
    type ProcessorOptions = Self;
    fn constructor(options: Self) -> Self {
        options
    }
    fn process(
        &mut self,
        inputs: &[&[&[f32]]],
        outputs: &mut [&mut [&mut [f32]]],
        _: AudioParamValues<'_>,
        _: &AudioWorkletGlobalScope,
    ) -> bool {
        let muted = self.muted.load(std::sync::atomic::Ordering::Relaxed);
        let mut block = Block {
            rendered: Instant::now(),
            samples: [0.; 128],
            audible: false,
        };
        let channels = inputs[0];
        for (ch, out) in channels.iter().zip(outputs[0].iter_mut()) {
            if muted {
                out.fill(0.)
            } else {
                out.copy_from_slice(ch)
            }
            for (sample, value) in block.samples.iter_mut().zip(ch.iter()) {
                block.audible |= value.abs() > 1e-5;
                *sample += value / channels.len() as f32;
            }
        }
        let _ = self.tx.try_send(block);
        false
    }
}
type Subscribers = Vec<(Instant, Weak<Mix>)>;
type Mix = Mutex<HashMap<u64, VecDeque<f32>>>;
#[derive(Default, Clone)]
pub(crate) struct Output(
    Arc<Mutex<Subscribers>>,
    Arc<Mutex<Option<std::time::Instant>>>,
);
pub struct AudioTap(Arc<Mix>);
impl Output {
    pub fn subscribe(&self) -> AudioTap {
        let tap = AudioTap(Arc::default());
        let mut taps = self.0.lock().unwrap();
        taps.retain(|(_, t)| t.strong_count() != 0);
        taps.push((Instant::now(), Arc::downgrade(&tap.0)));
        tap
    }
    pub fn last_audible(&self) -> Option<std::time::Instant> {
        *self.1.lock().unwrap()
    }
    fn write(&self, id: u64, block: Block) {
        if block.audible {
            let mut last = self.1.lock().unwrap();
            *last = Some(last.map_or(block.rendered, |old| old.max(block.rendered)));
        }
        self.0.lock().unwrap().retain(|(start, tap)| {
            let Some(tap) = tap.upgrade() else {
                return false;
            };
            if block.rendered < *start {
                return true;
            }
            let mut queues = tap.lock().unwrap();
            let q = queues.entry(id).or_default();
            q.extend(block.samples);
            let drop = q.len().saturating_sub(24000);
            q.drain(..drop);
            true
        });
    }
}
impl AudioTap {
    /// Number of complete 20 ms packets available without padding.
    pub fn ready_packets(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .values()
            .map(|q| q.len() / 960)
            .max()
            .unwrap_or(0)
    }
    /// One 20 ms packet of signed 48 kHz samples. Underflow is silence.
    pub fn read(&self) -> [i16; 960] {
        let mut mix = [0f32; 960];
        let mut queues = self.0.lock().unwrap();
        queues.retain(|_, q| {
            for (sample, input) in mix.iter_mut().zip(q.drain(..q.len().min(960))) {
                *sample += input;
            }
            !q.is_empty()
        });
        mix.map(|v| (v.clamp(-1., 1.) * 32767.) as i16)
    }
}
enum Node {
    Osc(OscillatorNode),
    Gain(GainNode),
    Constant(ConstantSourceNode),
    Buffer(AudioBufferSourceNode),
}
impl Node {
    fn audio(&self) -> &dyn AudioNode {
        match self {
            Self::Osc(v) => v,
            Self::Gain(v) => v,
            Self::Constant(v) => v,
            Self::Buffer(v) => v,
        }
    }
}
struct Graph {
    context: AudioContext,
    _capture: AudioWorkletNode,
    nodes: Vec<Node>,
    started: std::collections::HashSet<usize>,
    bytes: usize,
}
impl Drop for Graph {
    fn drop(&mut self) {
        self.context.close_sync();
    }
}
type ResultOf<T> = Result<T, &'static str>;
impl Graph {
    fn new(id: u64, output: Output, silent: bool) -> ResultOf<Self> {
        let open = |sink: &str| {
            AudioContext::try_new(AudioContextOptions {
                sink_id: sink.into(),
                sample_rate: Some(48000.),
                ..Default::default()
            })
        };
        let context = if !silent && PLAYBACK.load(std::sync::atomic::Ordering::Relaxed) {
            open("").or_else(|_| open("none"))
        } else {
            open("none")
        }
        .map_err(|_| "Cannot start audio context")?;
        // Some drivers silently negotiate a different sample rate. The tab
        // encoder and JS sample clock both require 48 kHz.
        let context = if context.sample_rate() != 48000. {
            context.close_sync();
            open("none").map_err(|_| "Cannot start audio context")?
        } else {
            context
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        let dest = AudioWorkletNode::new::<Speaker>(
            &context,
            AudioWorkletNodeOptions {
                number_of_inputs: 1,
                number_of_outputs: 1,
                output_channel_count: vec![],
                parameter_data: Default::default(),
                audio_node_options: Default::default(),
                processor_options: Speaker {
                    tx,
                    muted: HostContext::current().audio_mute_flag(),
                },
            },
        );
        let mix = context.create_gain();
        mix.connect(&dest);
        dest.connect(&context.destination());
        let graph = Self {
            _capture: dest,
            context,
            nodes: vec![Node::Gain(mix)],
            started: Default::default(),
            bytes: 0,
        };
        std::thread::Builder::new()
            .name("tab-audio".into())
            .spawn(move || {
                for block in rx {
                    output.write(id, block);
                }
            })
            .map_err(|_| "Cannot start tab mixer")?;
        Ok(graph)
    }
    fn call(&mut self, op: &str, a: &Json) -> ResultOf<Json> {
        let number = |k: &str| {
            a[k].as_f64()
                .filter(|n| n.abs() < 1e12)
                .ok_or("Invalid audio parameter")
        };
        let time = || {
            number("time").and_then(|v| {
                if v >= 0. {
                    Ok(v)
                } else {
                    Err("Negative audio time")
                }
            })
        };
        match op {
            "decode" => {
                let encoded = a["data"]
                    .as_str()
                    .filter(|s| s.len() <= 700_000)
                    .ok_or("Audio file exceeds size limit")?;
                let bytes = STANDARD
                    .decode(encoded)
                    .map_err(|_| "Invalid audio bytes")?;
                let buffer = self
                    .context
                    .decode_audio_data_sync(std::io::Cursor::new(bytes))
                    .map_err(|_| "Invalid audio file")?;
                if buffer.length() > 1_440_000 || buffer.number_of_channels() > 2 {
                    return Err("Decoded audio exceeds size limit");
                }
                let channels = (0..buffer.number_of_channels())
                    .map(|i| {
                        STANDARD.encode(
                            buffer
                                .get_channel_data(i)
                                .iter()
                                .flat_map(|s| s.to_le_bytes())
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({"length":buffer.length(),"channels":channels}));
            }
            "time" => return Ok(json!(self.context.current_time())),
            "suspend" => {
                self.context.suspend_sync();
                return Ok(Json::Null);
            }
            "resume" => {
                self.context.resume_sync();
                return Ok(Json::Null);
            }
            "create" => {
                if self.nodes.len() >= 256 {
                    return Err("Audio node limit exceeded");
                }
                let node = match a["kind"].as_str() {
                    Some("oscillator") => Node::Osc(self.context.create_oscillator()),
                    Some("gain") => Node::Gain(self.context.create_gain()),
                    Some("constant") => Node::Constant(self.context.create_constant_source()),
                    Some("buffer") => Node::Buffer(self.context.create_buffer_source()),
                    _ => return Err("Unknown audio node"),
                };
                self.nodes.push(node);
                return Ok(json!(self.nodes.len() - 1));
            }
            _ => {}
        }
        let index = |k: &str| {
            a[k].as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("Invalid node")
        };
        let id = index("id")?;
        if id == 0 || id >= self.nodes.len() {
            return Err("Invalid audio source");
        }
        if op == "connect" || op == "disconnect" {
            let node = self.nodes[id].audio();
            if op == "disconnect" && a["target"].is_null() {
                node.disconnect();
            } else {
                let target = self
                    .nodes
                    .get(index("target")?)
                    .ok_or("Invalid destination")?;
                if !matches!(target, Node::Gain(_)) {
                    return Err("Node has no input");
                }
                if op == "connect" {
                    node.connect(target.audio());
                } else {
                    node.disconnect_dest(target.audio());
                }
            }
            return Ok(Json::Null);
        }
        let node = &mut self.nodes[id];
        match op {
            "param" => {
                let param = match (node, a["name"].as_str()) {
                    (Node::Osc(n), Some("frequency")) => n.frequency(),
                    (Node::Osc(n), Some("detune")) => n.detune(),
                    (Node::Buffer(n), Some("playbackRate")) => n.playback_rate(),
                    (Node::Buffer(n), Some("detune")) => n.detune(),
                    (Node::Constant(n), Some("offset")) => n.offset(),
                    (Node::Gain(n), Some("gain")) => n.gain(),
                    _ => return Err("Unknown audio parameter"),
                };
                let value = number("value")? as f32;
                match a["method"].as_str() {
                    Some("set") => param.set_value(value),
                    Some("at") => param.set_value_at_time(value, time()?),
                    Some("linear") => param.linear_ramp_to_value_at_time(value, time()?),
                    Some("exponential") if value != 0. => {
                        param.exponential_ramp_to_value_at_time(value, time()?)
                    }
                    Some("cancel") => param.cancel_scheduled_values(time()?),
                    _ => return Err("Invalid automation"),
                };
            }
            "type" => {
                let Node::Osc(osc) = node else {
                    return Err("Not an oscillator");
                };
                osc.set_type(match a["value"].as_str() {
                    Some("square") => OscillatorType::Square,
                    Some("sawtooth") => OscillatorType::Sawtooth,
                    Some("sine") => OscillatorType::Sine,
                    Some("triangle") => OscillatorType::Triangle,
                    _ => return Err("Invalid waveform"),
                })
            }
            "start" | "stop" => {
                let when = time()?;
                if op == "start" && self.started.contains(&id) {
                    return Err("Source already started");
                }
                if op == "stop" && !self.started.contains(&id) {
                    return Err("Source not started");
                }
                if let Node::Buffer(n) = node {
                    if op == "start" {
                        let data = a["channels"]
                            .as_array()
                            .filter(|c| (1..=2).contains(&c.len()))
                            .ok_or("Expected mono or stereo audio")?;
                        let len = index("length")?;
                        let rate = number("rate")? as f32;
                        if !(1..=1_440_000).contains(&len)
                            || !(8000.0..=96000.).contains(&rate)
                            || self.bytes + len * 4 * data.len() > 16 * 1024 * 1024
                        {
                            return Err("Invalid audio buffer size");
                        }
                        let offset = number("offset")?;
                        let duration = a["duration"].as_f64();
                        if offset < 0. || duration.is_some_and(|v| v < 0. || v > 1e12) {
                            return Err("Invalid playback range");
                        }
                        let mut buffer = self.context.create_buffer(data.len(), len, rate);
                        for (i, ch) in data.iter().enumerate() {
                            let bytes = STANDARD
                                .decode(ch.as_str().ok_or("Invalid channel")?)
                                .map_err(|_| "Invalid samples")?;
                            if bytes.len() != len * 4 {
                                return Err("Incorrect channel length");
                            }
                            for (v, b) in buffer
                                .get_channel_data_mut(i)
                                .iter_mut()
                                .zip(bytes.as_chunks::<4>().0)
                            {
                                *v = f32::from_le_bytes(*b);
                                if !v.is_finite() {
                                    *v = 0.;
                                }
                            }
                        }
                        self.bytes += len * 4 * data.len();
                        n.set_loop(a["loop"] == true);
                        n.set_buffer(buffer);
                        if let Some(d) = duration {
                            n.start_at_with_offset_and_duration(when, offset, d)
                        } else {
                            n.start_at_with_offset(when, offset)
                        }
                    } else {
                        n.stop_at(when)
                    }
                } else {
                    fn schedule(n: &mut impl AudioScheduledSourceNode, op: &str, when: f64) {
                        if op == "start" {
                            n.start_at(when)
                        } else {
                            n.stop_at(when)
                        }
                    }
                    match node {
                        Node::Osc(n) => schedule(n, op, when),
                        Node::Constant(n) => schedule(n, op, when),
                        _ => return Err("Not a scheduled source"),
                    }
                }
                self.started.insert(id);
            }
            _ => return Err("Unknown audio operation"),
        }
        Ok(Json::Null)
    }
}

#[derive(Default)]
pub(crate) struct Graphs {
    next: u64,
    graphs: HashMap<u64, Graph>,
}
impl Graphs {
    fn call(&mut self, a: &Json, out: &Output) -> ResultOf<Json> {
        let op = a["op"].as_str().ok_or("Missing operation")?;
        if op == "open" {
            if self.graphs.len() >= 4 {
                return Err("Too many audio contexts");
            }
            self.next += 1;
            self.graphs.insert(
                self.next,
                Graph::new(self.next, out.clone(), a["silent"] == true)?,
            );
            return Ok(json!(self.next));
        }
        let id = a["context"].as_u64().ok_or("Missing context")?;
        if op == "close" {
            self.graphs.remove(&id);
            return Ok(Json::Null);
        }
        self.graphs
            .get_mut(&id)
            .ok_or("Context closed")?
            .call(op, a)
    }
}

pub(crate) fn install(ctx: &mut Ctx, out: Output) -> Rc<RefCell<Graphs>> {
    let graphs = Rc::new(RefCell::new(Graphs::default()));
    let weak = Rc::downgrade(&graphs);
    let global = ctx.global_this();
    let invoke = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, _, args| {
            let raw = args
                .first()
                .map(|v| v.to_rust_string_lossy(ctx))
                .unwrap_or_default();
            let result = (|| {
                let input: Json =
                    serde_json::from_str(&raw).map_err(|_| "Invalid audio command")?;
                let graphs = weak.upgrade().ok_or("Page closed")?;
                let result = graphs.borrow_mut().call(&input, &out);
                result
            })();
            let response = match result {
                Ok(v) => json!({"value":v}),
                Err(e) => json!({"error":e}),
            };
            Ok(Value::from_string(response.to_string()))
        }),
    );
    let _ = ctx.member_set(&global, "__audioCommand", invoke);
    eval_internal(ctx, include_str!("bootstrap/audio.js"), "<web-audio>");
    graphs
}

#[test]
fn partial_audio_packets_stay_queued_until_complete() {
    let tap = AudioTap(Arc::default());
    let push = |n| {
        tap.0
            .lock()
            .unwrap()
            .entry(1)
            .or_default()
            .extend(std::iter::repeat_n(0.5, n))
    };
    push(896);
    assert_eq!(tap.ready_packets(), 0);
    push(128);
    assert_eq!(tap.ready_packets(), 1);
    assert!(tap.read().iter().all(|sample| *sample == 16383));
    assert_eq!(tap.ready_packets(), 0);
    push(896);
    assert_eq!(tap.ready_packets(), 1);
}

#[test]
fn mixer_rejects_blocks_rendered_before_subscription() {
    let output = Output::default();
    let old = Instant::now() - std::time::Duration::from_secs(1);
    let tap = output.subscribe();
    for _ in 0..8 {
        output.write(
            1,
            Block {
                rendered: old,
                samples: [1.; 128],
                audible: true,
            },
        );
    }
    assert_eq!(tap.ready_packets(), 0);
    for _ in 0..8 {
        output.write(
            1,
            Block {
                rendered: Instant::now(),
                samples: [0.25; 128],
                audible: true,
            },
        );
    }
    assert_eq!(tap.ready_packets(), 1);
    assert!(tap.read().iter().all(|v| *v == 8191));
}
