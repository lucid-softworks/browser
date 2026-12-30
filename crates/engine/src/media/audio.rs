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

// Read and demux off the playback thread. A full channel suspends the
// producer, so a paused player holds a bounded window even on a fast link.
const QUEUED: usize = 64;
const WINDOW: usize = 192;
enum Message {
    Duration(f64),
    Packet(Sample),
    End,
}

pub(super) struct Feed {
    url: std::sync::Arc<str>,
    rx: std::sync::mpsc::Receiver<Message>,
}

impl Feed {
    pub fn new(url: std::sync::Arc<str>) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel(QUEUED);
        let source = url.clone();
        // Dropping the receiver on navigation, replacement or rewind ends
        // the sender at its next packet, including a blocked send.
        let _ = std::thread::Builder::new()
            .name("mp3-reader".into())
            .spawn(move || {
                let reader: Option<Box<dyn std::io::Read + Send + Sync>> =
                    if source.starts_with("data:") {
                        super::media_bytes(&source)
                            .map(|bytes| Box::new(std::io::Cursor::new(bytes)) as _)
                    } else {
                        net::open_media(&source)
                    };
                if let Some(reader) = reader {
                    pump(reader, |msg| tx.send(msg).ok());
                }
            });
        Self { url, rx }
    }

    pub fn poll(&mut self, s: &mut Stream) {
        use std::sync::mpsc::TryRecvError;
        if s.failed {
            return;
        }
        if s.audio_samples
            .front()
            .is_some_and(|first| s.position < first.pts)
        {
            // Restart a sequential source if a seek or loop needs evicted data.
            *self = Self::new(self.url.clone());
            s.audio_samples.clear();
            s.ended = false;
            s.rebuild_ranges();
        }
        let previous = s.audio_samples.len();
        while s.audio_samples.len() > 1 && s.audio_samples[1].pts <= s.position {
            s.audio_samples.pop_front();
        }
        let mut changed = previous != s.audio_samples.len();
        if !s.ended {
            for _ in s.audio_samples.len()..WINDOW {
                match self.rx.try_recv() {
                    Ok(Message::Duration(duration)) => s.progressive_duration = Some(duration),
                    Ok(Message::Packet(sample)) => {
                        // Skip over packets before a forward seek without
                        // dropping the last timestamp at the end of the file.
                        if sample.pts <= s.position {
                            s.audio_samples.clear();
                        }
                        s.audio_samples.push_back(sample);
                        changed = true;
                    }
                    Ok(Message::End) => {
                        s.ended = true;
                        if let Some(last) = s.audio_samples.back() {
                            let end = last.pts + last.duration;
                            s.progressive_duration = Some(end);
                            s.position = s.position.min(end);
                        }
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        s.failed = true;
                        break;
                    }
                }
            }
        }
        if changed {
            s.rebuild_ranges();
        }
    }
}

fn pump(
    reader: impl std::io::Read + Send + Sync + 'static,
    mut send: impl FnMut(Message) -> Option<()>,
) -> Option<()> {
    use symphonia::core::{errors::Error, io::ReadOnlySource};
    let source = MediaSourceStream::new(Box::new(ReadOnlySource::new(reader)), Default::default());
    let mut reader = MpaReader::try_new(source, &Default::default()).ok()?;
    let params = &reader.default_track()?.codec_params;
    if params.codec != CODEC_TYPE_MP3 {
        return None;
    }
    let rate = f64::from(params.sample_rate?);
    if let Some(frames) = params.n_frames {
        send(Message::Duration(frames as f64 / rate))?;
    }
    let config = std::sync::Arc::<[u8]>::default();
    let mut started = false;
    loop {
        let packet = match reader.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(err))
                if started && err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                return send(Message::End)
            }
            Err(_) => return None,
        };
        if packet.dur() == 0 {
            return None;
        }
        send(Message::Packet(Sample {
            config: config.clone(),
            data: packet.buf().into(),
            pts: packet.ts() as f64 / rate,
            duration: packet.dur() as f64 / rate,
            sync: true,
        }))?;
        started = true;
    }
}

/// One output per playing element. Dropping it stops queued sound.
pub trait AudioOutput: Send {
    fn sample_rate(&self) -> u32;
    fn write(&mut self, frames: &[[f32; 2]]);
    fn clear(&mut self);
}

pub type OpenAudio = fn() -> Option<Box<dyn AudioOutput>>;
pub type AudioFactory = std::sync::Arc<dyn Fn() -> Option<Box<dyn AudioOutput>> + Send + Sync>;

#[derive(Default)]
pub(super) struct Audio {
    mp3: Option<Box<MpaDecoder>>,
    decoder: Option<(std::sync::Arc<[u8]>, Box<AacDecoder>)>,
    output: Option<Box<dyn AudioOutput>>,
    open: Option<AudioFactory>,
    attempted: bool,
    until: Option<f64>,
    generation: u64,
}

impl Audio {
    pub fn new(open: Option<AudioFactory>) -> Self {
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
                self.output = self.open.as_ref().and_then(|open| open())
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

        ..Stream::default()
    };
    pump(std::io::Cursor::new(frame.repeat(8)), |msg| {
        if let Message::Packet(sample) = msg {
            stream.audio_samples.push_back(sample);
        }
        Some(())
    })
    .unwrap();
    stream.rebuild_ranges();
    let mut audio = Audio::new(Some(std::sync::Arc::new(|| {
        Some(Box::new(Sink) as Box<dyn AudioOutput>)
    })));
    audio
        .advance(&audio.window(&stream), stream.ranges[0].1)
        .unwrap();
    assert!(audio.active());
    assert!(WRITTEN.load(Ordering::Relaxed) > 3000);
    audio.pause();
    assert!(!audio.active());
    assert!(pump(std::io::Cursor::new(vec![0; 100]), |_| Some(())).is_none());
}

#[test]
fn streams_past_both_old_limits_before_the_server_finishes() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{mpsc, Arc, Mutex},
        time::{Duration, Instant},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url: Arc<str> = format!("http://{}/long.mp3", listener.local_addr().unwrap()).into();
    let (resume, wait) = mpsc::channel();
    const PACKETS: usize = 66_000;
    let server = std::thread::spawn(move || {
        let mut frame = [0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        let batch = frame.repeat(100);
        // A rewind after eviction must reopen a non-seekable stream.
        for request in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", PACKETS * frame.len()).unwrap();
            socket.write_all(&batch).unwrap();
            if request == 1 {
                break;
            }
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            for _ in 1..PACKETS / 100 {
                socket.write_all(&batch).unwrap();
            }
        }
    });
    let stream = Arc::new(Mutex::new(Stream {
        progressive_audio: Some(url.clone()),
        ..Stream::default()
    }));
    let mut live = super::Live::new(stream.clone(), None);
    live.feed = Some(Feed::new(url));
    let mut frames = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut sent = false;
    loop {
        live.advance(0.02, &mut frames);
        let mut s = stream.lock().unwrap();
        assert!(!s.failed);
        assert!(Instant::now() < deadline, "stalled at {}", s.position);
        assert!(s.audio_samples.len() <= WINDOW);
        if !sent && s.position > 0. {
            assert!(!s.ended);
            assert!(live.audio.until.is_some());
            resume.send(()).unwrap();
            sent = true;
        }
        if s.ended {
            assert!(s.audio_samples.front().unwrap().pts > 0.);
            let duration = PACKETS as f64 * 1152. / 44100.;
            assert!((s.progressive_duration.unwrap() - duration).abs() < 0.001);
            s.position = 0.;
            s.generation += 1;
            break;
        }
        // Advance through the available data without waiting for wall time.
        if let Some(last) = s.audio_samples.back() {
            s.position = last.pts;
        }
        drop(s);
        std::thread::yield_now();
    }
    loop {
        live.advance(0.01, &mut frames);
        let s = stream.lock().unwrap();
        assert!(!s.failed && Instant::now() < deadline);
        if s.position > 0. {
            assert_eq!(s.audio_samples.front().unwrap().pts, 0.);
            break;
        }
        drop(s);
        std::thread::yield_now();
    }
    server.join().unwrap();
}
