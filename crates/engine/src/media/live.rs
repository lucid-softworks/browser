//! Decode in coding order while presenting in composition order. Keep only
//! the current picture and a bounded number of reordered pictures.
use super::*;
use dom::stream::{Sample, Stream};
use rust_h264::nal::SpsInfo;
use std::sync::Mutex;

pub(super) struct Live {
    pub rotation: Option<u8>,
    pub stream: Arc<Mutex<Stream>>,
    pub audio: audio::Audio,
    pub feed: Option<audio::Feed>,
    codec: Option<(Decoder, SpsInfo, usize)>,
    config: Arc<[u8]>,
    next: usize,
    generation: u64,
    pending: Vec<(f64, Frame, bool, bool)>,
}

impl Live {
    pub fn progressive(&self) -> bool {
        self.rotation.is_some()
    }

    pub fn running(&self) -> bool {
        if !self.progressive() {
            return true;
        }
        let stream = self.stream.lock().unwrap();
        !stream.failed && (self.next < stream.samples.len() || !self.pending.is_empty())
    }

    pub fn new(stream: Arc<Mutex<Stream>>, open: Option<audio::AudioFactory>) -> Self {
        Self {
            rotation: None,
            stream,
            audio: audio::Audio::new(open),
            feed: None,
            codec: None,
            config: Arc::default(),
            next: 0,
            generation: u64::MAX,
            pending: vec![],
        }
    }

    /// A buffered picture can be due between the decoder's regular polls.
    pub(super) fn next_picture(&self) -> Option<std::time::Duration> {
        let pts = self.pending.first()?.0;
        let s = self.stream.lock().unwrap();
        if s.generation != self.generation || pts <= s.position || pts - s.position > 0.008 {
            return None;
        }
        Some(std::time::Duration::from_secs_f64(pts - s.position))
    }

    pub fn advance(&mut self, delta: f64, frames: &mut Vec<Picture>) -> bool {
        let shared = self.stream.clone();
        let mut stream = shared.lock().unwrap();
        if let Some(feed) = &mut self.feed {
            feed.poll(&mut stream);
        }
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
        // Seeking ahead of a live buffer is a temporary wait, not a
        // decoder failure. Never advance the clock through a gap.
        let Some(&(start, end)) = s.ranges.iter().find(|r| r.1 >= s.position) else {
            return Some(false);
        };
        if s.position < start {
            if s.position != 0. || !s.played.is_empty() {
                return Some(false);
            }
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
        // Use otherwise idle polls to decode one access unit ahead. A
        // future reference picture can precede several B pictures in coding
        // order. Bound both the lookahead and the queued picture count.
        let mut count = end_index.saturating_sub(self.next).min(4);
        if count == 0
            && self.pending.len() < 4
            && self.pending.first().is_none_or(|p| p.0 > position)
            && s.samples
                .get(self.next)
                .is_some_and(|sample| sample.pts < end && sample.pts <= position + 0.1)
        {
            count = 1;
        }
        let batch: Vec<_> = s
            .samples
            .iter()
            .skip(self.next)
            .take(count)
            .cloned()
            .collect();
        drop(s);
        self.audio.advance(&audio, end)?;
        for sample in &batch {
            let (frame, full, hd) = self.decode(sample)?;
            self.pending.push((sample.pts, frame, full, hd));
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
        // Decode every reference, but convert only the picture that will
        // actually be displayed after reordering and catching up.
        let (pts, frame, full, hd) = self.pending.drain(..count).next_back()?;
        frames.clear();
        frames.push((
            pts,
            Arc::new(orient(
                rgb(frame, full, hd)?,
                self.rotation.unwrap_or_default(),
            )),
        ));
        Some(true)
    }

    fn decode(&mut self, sample: &Sample) -> Option<(Frame, bool, bool)> {
        if self.codec.is_none() || self.config != sample.config {
            self.codec = Some(configure(&sample.config, 1, PAGE_PIXELS)?);
            self.config = sample.config.clone();
        }
        let (decoder, info, length) = self.codec.as_mut()?;
        let mut parameter_sets = None;
        for nal in parse_avcc(&sample.data, *length) {
            match nal.nal_unit_type {
                NalUnitType::Slice | NalUnitType::SliceIdr => {
                    if decoder.decode_nal(&nal).ok()?.is_some() {
                        return None;
                    }
                }
                NalUnitType::Sps | NalUnitType::Pps => {
                    // Live remuxers can retain parameter sets ahead of an IDR.
                    // Ignore only repeats of the validated decoder configuration.
                    // Never feed a replacement SPS/PPS around configure's limits.
                    let avc = parameter_sets
                        .get_or_insert_with(|| parse_avcc_config(&sample.config).ok())
                        .as_ref()?;
                    let sets = if nal.nal_unit_type == NalUnitType::Sps {
                        &avc.sps_nals
                    } else {
                        &avc.pps_nals
                    };
                    if !sets.iter().any(|set| set.rbsp == nal.rbsp) {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let frame = decoder.flush()?;
        if (frame.width, frame.height) != (info.width, info.height) {
            return None;
        }
        Some((frame, info.full_range, info.matrix == 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_ahead_does_not_display_a_future_picture() {
        let bytes = include_bytes!("../../tests/fixtures/red-blue-fragmented.mp4");
        let movie = re_mp4::Mp4::read_bytes(bytes).unwrap();
        let track = movie.tracks().values().next().unwrap();
        let mut live = Live::new(Default::default(), None);
        {
            let mut s = live.stream.lock().unwrap();
            s.ranges.push((0., 0.08));
            for (i, sample) in track.samples.iter().enumerate() {
                s.samples.push_back(Sample {
                    config: track.raw_codec_config(&movie).unwrap().into(),
                    data: bytes[sample.byte_range()].into(),
                    pts: i as f64 * 0.04,
                    duration: 0.04,
                    sync: sample.is_sync,
                });
            }
        }
        let mut frames = vec![];
        assert!(live.advance(0., &mut frames));
        assert!(!live.advance(0.035, &mut frames));
        assert_eq!(
            live.next_picture(),
            Some(std::time::Duration::from_millis(5))
        );
        assert!(frames[0].1.rgba[0] > 245);
        assert!(live.advance(0.006, &mut frames));
        assert!(frames[0].1.rgba[2] > 245);
    }

    #[test]
    fn unbuffered_seeks_wait_without_advancing_or_failing() {
        let mut live = Live::new(Default::default(), None);
        live.stream.lock().unwrap().ranges = vec![(0., 1.), (3., 4.)];
        for target in [2., 5.] {
            live.stream.lock().unwrap().position = target;
            assert!(!live.advance(0.1, &mut vec![]));
            let stream = live.stream.lock().unwrap();
            assert_eq!(stream.position, target);
            assert!(!stream.failed);
        }
    }

    #[test]
    fn live_keyframes_may_repeat_the_validated_parameter_sets() {
        let bytes = include_bytes!("../../tests/fixtures/red-blue-fragmented.mp4");
        let movie = re_mp4::Mp4::read_bytes(bytes).unwrap();
        let track = movie.tracks().values().next().unwrap();
        let config = track.raw_codec_config(&movie).unwrap();
        // Simulate a live remuxer retaining Annex B SPS/PPS before each IDR.
        // The fixture has one of each, and uses four-byte sample NAL lengths.
        let mut data = Vec::new();
        let mut rest = &config[6..];
        for _ in 0..2 {
            let size = u16::from_be_bytes([rest[0], rest[1]]) as usize;
            data.extend((size as u32).to_be_bytes());
            data.extend(&rest[2..2 + size]);
            rest = rest.get(3 + size..).unwrap_or_default();
        }
        data.extend(&bytes[track.samples[0].byte_range()]);
        let mut sample = Sample {
            config: config.into(),
            data: data.into(),
            pts: 0.,
            duration: 1.,
            sync: true,
        };
        let mut live = Live::new(Default::default(), None);
        let (frame, full, hd) = live.decode(&sample).expect("first keyframe");
        let frame = rgb(frame, full, hd).unwrap();
        assert!(frame.rgba[0] > 245);
        Arc::make_mut(&mut sample.data)[5] ^= 1;
        assert!(
            live.decode(&sample).is_none(),
            "unvalidated SPS must still fail"
        );
    }
}
