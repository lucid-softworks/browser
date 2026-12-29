//! Decode a small window ahead of the media clock. The shell owns the device,
//! so neither the DOM lock nor the decoder runs on the audio callback thread.
use dom::stream::{Sample, Stream};
use symphonia::{
    core::{
        audio::{AudioBufferRef, Signal},
        codecs::{CodecParameters, Decoder, CODEC_TYPE_AAC, CODEC_TYPE_MP3},
        formats::{FormatReader, Packet},
        io::MediaSourceStream,
    },
    default::{
        codecs::{AacDecoder, MpaDecoder},
        formats::MpaReader,
    },
};

// Reuse the existing bounded playback window and output device. Never hold
// the shared document lock during network I/O or packet parsing.
pub(super) fn load_progressive(shared: &std::sync::Mutex<Stream>, url: &str) {
    {
        let s = shared.lock().unwrap();
        if s.progressive_audio.is_none() || s.failed || !s.audio_samples.is_empty() {
            return;
        }
    }
    let packets = std::panic::catch_unwind(|| mp3_packets(super::media_bytes(url)?))
        .ok()
        .flatten();
    let mut s = shared.lock().unwrap();
    if let Some(samples) = packets {
        s.audio_samples = samples;
        s.rebuild_ranges();
        s.ended = true;
    } else {
        s.failed = true;
    }
}

fn mp3_packets(bytes: Vec<u8>) -> Option<std::collections::VecDeque<Sample>> {
    let source = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut reader = MpaReader::try_new(source, &Default::default()).ok()?;
    let params = &reader.default_track()?.codec_params;
    if params.codec != CODEC_TYPE_MP3 {
        return None;
    }
    let rate = f64::from(params.sample_rate?);
    let mut samples = std::collections::VecDeque::new();
    let config = std::sync::Arc::<[u8]>::default();
    while let Ok(packet) = reader.next_packet() {
        if samples.len() >= 65536 || packet.dur() == 0 {
            return None;
        }
        samples.push_back(Sample {
            config: config.clone(),
            data: packet.buf().into(),
            pts: packet.ts() as f64 / rate,
            duration: packet.dur() as f64 / rate,
            sync: true,
        });
    }
    (!samples.is_empty()).then_some(samples)
}

/// One output per playing element. Dropping it stops queued sound.
pub trait AudioOutput: Send {
    fn sample_rate(&self) -> u32;
    fn write(&mut self, frames: &[[f32; 2]]);
    fn clear(&mut self);
}

pub type OpenAudio = fn() -> Option<Box<dyn AudioOutput>>;

#[derive(Default)]
pub(super) struct Audio {
    mp3: Option<Box<MpaDecoder>>,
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
        self.mp3 = None;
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
            progressive_audio: s.progressive_audio.clone(),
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
                self.mp3 = None;
                self.decoder = None;
                cursor = s.position;
            }
            if !self.attempted {
                self.attempted = true;
                self.output = self.open.and_then(|open| open())
            }
            let rate = self.output.as_ref().map_or(48000, |o| o.sample_rate());
            let frames = self.decode(
                sample,
                rate,
                cursor,
                s.volume.unwrap_or(1.),
                s.progressive_audio.is_some(),
            )?;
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
        mp3: bool,
    ) -> Option<Vec<[f32; 2]>> {
        let decoder: &mut dyn Decoder = if mp3 {
            if self.mp3.is_none() {
                let mut params = CodecParameters::new();
                params.for_codec(CODEC_TYPE_MP3);
                self.mp3 = Some(Box::new(
                    MpaDecoder::try_new(&params, &Default::default()).ok()?,
                ));
            }
            self.mp3.as_deref_mut()?
        } else {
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
            self.decoder.as_mut()?.1.as_mut()
        };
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

#[test]
fn silent_mp3_uses_the_audio_clock_and_output() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    struct Sink;
    impl AudioOutput for Sink {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn write(&mut self, frames: &[[f32; 2]]) {
            assert!(frames.iter().all(|frame| *frame == [0., 0.]));
            WRITTEN.fetch_add(frames.len(), Ordering::Relaxed);
        }
        fn clear(&mut self) {}
    }
    // MPEG-1 Layer III, 128 kbps at 44.1 kHz, empty granules.
    let mut frame = [0u8; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
    let mut stream = Stream {
        progressive_audio: Some("silent.mp3".into()),
        audio_samples: mp3_packets(frame.repeat(8)).unwrap(),
        ..Stream::default()
    };
    stream.rebuild_ranges();
    let mut audio = Audio::new(Some(|| Some(Box::new(Sink))));
    audio
        .advance(&audio.window(&stream), stream.ranges[0].1)
        .unwrap();
    assert!(audio.active());
    assert!(WRITTEN.load(Ordering::Relaxed) > 3000);
    audio.pause();
    assert!(!audio.active());
    assert!(mp3_packets(vec![0; 100]).is_none());
}
