//! Decode a small window ahead of the media clock. The shell owns the device,
//! so neither the DOM lock nor the decoder runs on the audio callback thread.
use dom::stream::{Sample, Stream};
use symphonia::{
    core::{
        audio::{AudioBufferRef, Signal},
        codecs::{CodecParameters, Decoder, CODEC_TYPE_AAC},
        formats::Packet,
    },
    default::codecs::AacDecoder,
};

/// One output per playing element. Dropping it stops queued sound.
pub trait AudioOutput: Send {
    fn sample_rate(&self) -> u32;
    fn write(&mut self, frames: &[[f32; 2]]);
    fn clear(&mut self);
}

pub type OpenAudio = fn() -> Option<Box<dyn AudioOutput>>;

#[derive(Default)]
pub(super) struct Audio {
    decoder: Option<(std::sync::Arc<[u8]>, Box<AacDecoder>)>,
    output: Option<Box<dyn AudioOutput>>,
    open: Option<OpenAudio>,
    attempted: bool,
    until: Option<f64>,
    generation: u64,
}

impl Audio {
    pub fn new(open: Option<OpenAudio>) -> Self {
        Self {
            open,
            ..Self::default()
        }
    }

    pub fn active(&self) -> bool {
        self.output.is_some() && self.until.is_some()
    }

    pub fn pause(&mut self) {
        self.reset();
        self.output = None;
        self.attempted = false;
    }

    pub fn reset(&mut self) {
        self.decoder = None;
        self.until = None;
        if let Some(out) = &mut self.output {
            out.clear()
        }
    }

    fn cursor(&self, s: &Stream) -> Option<f64> {
        self.until.filter(|t| {
            self.generation == s.generation && t + 0.05 >= s.position && *t <= s.position + 0.25
        })
    }

    pub fn window(&self, s: &Stream) -> Stream {
        let cursor = self.cursor(s).unwrap_or(s.position);
        let start = s
            .audio_samples
            .partition_point(|sample| sample.pts + sample.duration <= cursor + 1e-6);
        Stream {
            audio_samples: s
                .audio_samples
                .iter()
                .skip(start)
                .take(16)
                .cloned()
                .collect(),
            generation: s.generation,
            muted: s.muted,
            volume: s.volume,
            position: s.position,
            ..Stream::default()
        }
    }

    pub fn advance(&mut self, s: &Stream, end: f64) -> Option<()> {
        if s.audio_samples.is_empty() || s.muted || s.volume == Some(0.) {
            if self.until.is_some() {
                self.reset()
            }
            return Some(());
        }
        if self.cursor(s).is_none() {
            self.reset();
            self.generation = s.generation;
        }
        let mut cursor = self.until.unwrap_or(s.position);
        for sample in &s.audio_samples {
            if sample.pts >= end.min(s.position + 0.08) {
                break;
            }
            if sample.pts + sample.duration <= cursor + 1e-6 {
                continue;
            }
            if !dom::stream::contiguous(cursor, sample.pts) {
                if sample.pts > s.position {
                    break;
                }
                self.decoder = None;
                cursor = s.position;
            }
            if !self.attempted {
                self.attempted = true;
                self.output = self.open.and_then(|open| open())
            }
            let rate = self.output.as_ref().map_or(48000, |o| o.sample_rate());
            let frames = self.decode(sample, rate, cursor, s.volume.unwrap_or(1.))?;
            if let Some(out) = &mut self.output {
                out.write(&frames)
            }
            cursor = sample.pts + sample.duration;
            self.until = Some(cursor);
        }
        Some(())
    }

    fn decode(
        &mut self,
        sample: &Sample,
        rate: u32,
        from: f64,
        gain: f32,
    ) -> Option<Vec<[f32; 2]>> {
        if self
            .decoder
            .as_ref()
            .is_none_or(|(config, _)| config != &sample.config)
        {
            let mut params = CodecParameters::new();
            params
                .for_codec(CODEC_TYPE_AAC)
                .with_extra_data(sample.config.to_vec().into_boxed_slice());
            self.decoder = Some((
                sample.config.clone(),
                Box::new(AacDecoder::try_new(&params, &Default::default()).ok()?),
            ));
        }
        let (_, decoder) = self.decoder.as_mut()?;
        let packet = Packet::new_from_slice(0, 0, 1024, &sample.data);
        let AudioBufferRef::F32(pcm) = decoder.decode(&packet).ok()? else {
            return None;
        };
        let channels = pcm.spec().channels.count();
        if !(1..=2).contains(&channels) || pcm.frames() == 0 || !(8000..=384000).contains(&rate) {
            return None;
        }
        let left = pcm.chan(0);
        let right = pcm.chan(channels - 1);
        let hz = pcm.spec().rate as f64;
        // Round absolute endpoints to avoid accumulating fractional frames.
        let first = (sample.pts.max(from) * rate as f64).round();
        let duration = sample.duration.min(pcm.frames() as f64 / hz);
        let last = ((sample.pts + duration) * rate as f64).round();
        let mut frames = Vec::new();
        for i in 0..((last - first) as usize).min(65536) {
            let x = (((first + i as f64) / rate as f64 - sample.pts) * hz).max(0.);
            let a = (x as usize).min(left.len() - 1);
            let b = (a + 1).min(left.len() - 1);
            frames.push([left, right].map(|ch| {
                let value = (ch[a] + (ch[b] - ch[a]) * x.fract() as f32) * gain;
                if value.is_finite() {
                    value.clamp(-1., 1.)
                } else {
                    0.
                }
            }));
        }
        Some(frames)
    }
}
