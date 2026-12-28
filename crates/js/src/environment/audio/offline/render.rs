//! Render a channel at a time. Keep filter history across quantum boundaries.
use super::*;
use std::f64::consts::TAU;

struct Renderer {
    length: usize,
    quantum: usize,
    rate: f64,
    channel: usize,
    channels: usize,
    budget: usize,
}
impl Renderer {
    fn plane(&self, ctx: &mut Ctx, node: &Value) -> Js<Vec<f32>> {
        let source = ctx.member_get(node, "buffer")?;
        if matches!(source, Null | Undefined) {
            return Ok(vec![]);
        }
        let data = record(ctx, BUFFERS, &source)?;
        let planes = ctx.member_get(&data, "planes")?;
        let channel = self
            .channel
            .min(number(ctx, &data, "numberOfChannels")? as usize - 1);
        let plane = ctx.member_get(&planes, &channel.to_string())?;
        let raw = ctx.typed_array_bytes(&plane).unwrap_or_default();
        Ok(raw
            .as_chunks::<4>()
            .0
            .iter()
            .take(self.length)
            .map(|c| f32::from_ne_bytes(*c))
            .collect())
    }

    fn mix(&mut self, ctx: &mut Ctx, node: &Value, depth: usize) -> Js<Vec<f32>> {
        // Bound both recursion and work when the graph contains cycles or shared subgraphs.
        if depth > 32 || self.budget < self.length {
            return Err(exception(
                ctx,
                "NotSupportedError",
                "Offline audio graph too large or cyclic",
            ));
        }
        self.budget -= self.length;
        let data = record(ctx, NODES, node)?;
        let kind = field(ctx, &data, "kind")?;
        let param = ctx.member_get(&data, "param")?;
        let value = if matches!(param, Undefined) {
            0.
        } else {
            number(ctx, &param, "value")?
        };
        let mut samples = vec![0f32; self.length];
        if SOURCES.contains(&&*kind) {
            let Some(when) = ctx.member_get(&data, "when")?.as_num_opt() else {
                return Ok(samples);
            };
            let start = ((when * self.rate).round() as usize).min(self.length);
            let audio = if &*kind == "AudioBufferSourceNode" {
                self.plane(ctx, node)?
            } else {
                vec![]
            };
            for (block, chunk) in samples[start..].chunks_mut(self.quantum).enumerate() {
                for (i, sample) in chunk.iter_mut().enumerate() {
                    let frame = block * self.quantum + i;
                    *sample = match &*kind {
                        "OscillatorNode" => (TAU * value * frame as f64 / self.rate).sin() as f32,
                        "ConstantSourceNode" => value as f32,
                        _ => audio.get(frame).copied().unwrap_or_default(),
                    };
                }
            }
            return Ok(samples);
        }
        let inputs = ctx.member_get(&data, "inputs")?;
        for source in items(ctx, &inputs)? {
            let input = self.mix(ctx, &source, depth + 1)?;
            for (sample, v) in samples.iter_mut().zip(input) {
                *sample += v;
            }
        }
        match &*kind {
            "GainNode" => samples.iter_mut().for_each(|x| *x *= value as f32),
            "DelayNode" => {
                let delay = ((value * self.rate).round() as usize).min(self.length);
                samples.rotate_right(delay);
                samples[..delay].fill(0.);
            }
            "IIRFilterNode" => {
                let coeff = |ctx: &mut Ctx, key: &str| -> Js<Vec<f64>> {
                    let list = ctx.member_get(&data, key)?;
                    items(ctx, &list)?
                        .iter()
                        .map(|v| ctx.coerce_number(v))
                        .collect()
                };
                let b = coeff(ctx, "feedforward")?;
                let a = coeff(ctx, "feedback")?;
                if a[0] == 0. {
                    return Err(exception(
                        ctx,
                        "InvalidStateError",
                        "Zero leading feedback coefficient",
                    ));
                }
                filter(&mut samples, &b, &a);
            }
            "BiquadFilterNode" => {
                // Default low-pass response, Q = 1 dB.
                let omega = TAU * value.clamp(0., self.rate / 2.) / self.rate;
                let c = omega.cos();
                let alpha = omega.sin() / (2. * 10f64.powf(1. / 20.));
                filter(
                    &mut samples,
                    &[(1. - c) / 2., 1. - c, (1. - c) / 2.],
                    &[1. + alpha, -2. * c, 1. - alpha],
                );
            }
            "ConvolverNode" => {
                let impulse = self.plane(ctx, node)?;
                let cost = impulse.len().saturating_mul(self.length);
                if cost > self.budget {
                    return Err(exception(
                        ctx,
                        "NotSupportedError",
                        "Impulse response too long",
                    ));
                }
                self.budget -= cost;
                filter(
                    &mut samples,
                    &impulse.into_iter().map(f64::from).collect::<Vec<_>>(),
                    &[1.],
                );
            }
            "DynamicsCompressorNode" => {
                let threshold = 10f32.powf(-24. / 20.);
                let mut gain = 1.;
                for s in &mut samples {
                    let target = (s.abs() / threshold).max(1.).powf(1. / 12. - 1.);
                    let tau = if target < gain { 0.003 } else { 0.25 };
                    gain += (target - gain) * (1. - (-1. / (self.rate * tau)).exp() as f32);
                    *s *= gain;
                }
            }
            "PannerNode" | "StereoPannerNode" if self.channels > 1 => {
                let angle = (value.clamp(-1., 1.) + 1.) * TAU / 8.;
                let factor = match self.channel {
                    0 => angle.cos(),
                    1 => angle.sin(),
                    _ => 0.,
                };
                samples.iter_mut().for_each(|x| *x *= factor as f32);
            }
            // Default WaveShaper has no curve. Analyser passes its input
            // through unchanged. Only the first routing port is connected.
            "ChannelMergerNode" | "ChannelSplitterNode" if self.channel != 0 => samples.fill(0.),
            _ => {}
        }
        Ok(samples)
    }
}

fn filter(samples: &mut [f32], b: &[f64], a: &[f64]) {
    let input = samples.to_vec();
    for i in 0..samples.len() {
        let forward = b
            .iter()
            .zip(input[..=i].iter().rev())
            .map(|(b, x)| b * f64::from(*x))
            .sum::<f64>();
        let feedback = a[1..]
            .iter()
            .zip(samples[..i].iter().rev())
            .map(|(a, y)| a * f64::from(*y))
            .sum::<f64>();
        samples[i] = ((forward - feedback) / a[0]) as f32;
    }
}

pub(super) fn output(ctx: &mut Ctx, data: &Value) -> Js {
    let rate = number(ctx, data, "sampleRate")?;
    let length = number(ctx, data, "length")? as usize;
    let channels = number(ctx, data, "channels")? as usize;
    let quantum = number(ctx, data, "renderQuantumSize")? as usize;
    let dest = ctx.member_get(data, "destination")?;
    let out = instance(ctx, "AudioBuffer")?;
    buffer(
        ctx,
        &out,
        &Num(channels as f64),
        &Num(length as f64),
        &Num(rate),
    )?;
    let state = record(ctx, BUFFERS, &out)?;
    let planes = ctx.member_get(&state, "planes")?;
    let mut renderer = Renderer {
        length,
        quantum,
        rate,
        channel: 0,
        channels,
        budget: 64 << 20,
    };
    for channel in 0..channels {
        renderer.channel = channel;
        let samples = renderer.mix(ctx, &dest, 0)?;
        let plane = ctx.member_get(&planes, &channel.to_string())?;
        let bytes = samples
            .into_iter()
            .flat_map(f32::to_ne_bytes)
            .collect::<Vec<_>>();
        ctx.typed_array_set_bytes(&plane, &bytes);
    }
    ctx.member_set(data, "currentTime", Num(length as f64 / rate))?;
    Ok(out)
}
