//! Decode in coding order while presenting in composition order. Keep only
//! the current picture and a bounded number of reordered pictures.
use super::*;
use dom::stream::{Sample, Stream};
use rust_h264::nal::SpsInfo;
use std::sync::Mutex;

pub(super) struct Live {
    pub stream: Arc<Mutex<Stream>>,
    pub audio: audio::Audio,
    codec: Option<(Decoder, SpsInfo, usize)>,
    config: Arc<[u8]>,
    next: usize,
    generation: u64,
    pending: Vec<Picture>,
}

impl Live {
    pub fn new(stream: Arc<Mutex<Stream>>, open: Option<audio::OpenAudio>) -> Self {
        Self {
            stream,
            audio: audio::Audio::new(open),
            codec: None,
            config: Arc::default(),
            next: 0,
            generation: u64::MAX,
            pending: vec![],
        }
    }

    pub fn advance(&mut self, delta: f64, frames: &mut Vec<Picture>) -> bool {
        let shared = self.stream.clone();
        let stream = shared.lock().unwrap();
        if stream.failed || stream.ranges.is_empty() {
            drop(stream);
            self.audio.reset();
            return false;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.present(stream, delta, frames)
        })) {
            Ok(Some(changed)) => changed,
            _ => {
                if let Ok(mut s) = shared.lock() {
                    if self.generation == s.generation {
                        s.failed = true;
                    }
                }
                self.audio.reset();
                false
            }
        }
    }

    fn present(
        &mut self,
        mut s: std::sync::MutexGuard<'_, Stream>,
        delta: f64,
        frames: &mut Vec<Picture>,
    ) -> Option<bool> {
        if self.generation != s.generation {
            self.generation = s.generation;
            self.next = s
                .samples
                .iter()
                .rposition(|f| f.sync && f.pts <= s.position)
                .unwrap_or(0);
            self.pending.clear();
            self.codec = None;
        }
        let &(start, end) = s.ranges.iter().find(|r| r.1 >= s.position)?;
        if s.position < start && frames.is_empty() {
            s.position = start;
        }
        let previous = s.position;
        s.position = (s.position + delta).min(end);
        if s.position > previous {
            let now = s.position;
            s.record_played(previous, now);
        }
        // Copy only handles to a bounded coded window. Page-side appends,
        // seeks and volume changes must not wait for codec or device work.
        let position = s.position;
        let audio = self.audio.window(&s);
        let end_index = s
            .samples
            .iter()
            .rposition(|f| f.pts <= position)
            .map_or(0, |n| n + 1);
        let batch: Vec<_> = s
            .samples
            .iter()
            .skip(self.next)
            .take(end_index.saturating_sub(self.next).min(4))
            .cloned()
            .collect();
        drop(s);
        self.audio.advance(&audio, end)?;
        for sample in &batch {
            let picture = self.decode(sample)?;
            self.pending.push((sample.pts, Arc::new(picture)));
            self.next += 1;
        }
        self.pending.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        if self.stream.lock().unwrap().generation != self.generation {
            self.audio.reset();
            return Some(false);
        }
        let count = self.pending.partition_point(|p| p.0 <= position);
        if self.pending.len() - count > 5 {
            return None;
        }
        if count == 0 {
            return Some(false);
        }
        let frame = self.pending.drain(..count).next_back()?;
        frames.clear();
        frames.push(frame);
        Some(true)
    }

    fn decode(&mut self, sample: &Sample) -> Option<DecodedImage> {
        if self.codec.is_none() || self.config != sample.config {
            self.codec = Some(configure(&sample.config, 1, PAGE_PIXELS)?);
            self.config = sample.config.clone();
        }
        let (decoder, info, length) = self.codec.as_mut()?;
        for nal in parse_avcc(&sample.data, *length) {
            match nal.nal_unit_type {
                NalUnitType::Slice | NalUnitType::SliceIdr => {
                    if decoder.decode_nal(&nal).ok()?.is_some() {
                        return None;
                    }
                }
                NalUnitType::Sps | NalUnitType::Pps => return None,
                _ => {}
            }
        }
        let frame = decoder.flush()?;
        if (frame.width, frame.height) != (info.width, info.height) {
            return None;
        }
        rgb(frame, info.full_range, info.matrix == 1)
    }
}
