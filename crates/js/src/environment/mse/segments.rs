//! Frame the byte stream before handing one complete fragment at a time to
//! re_mp4. Each fragment retains its own tfdt, including discontinuities.
use dom::stream::{Sample, Stream};
use std::sync::Arc;

const LIMIT: usize = 24 * 1024 * 1024;
const SAMPLES: usize = 4096;

pub(super) fn room(stream: &mut Stream, len: usize) -> bool {
    evict_audio(stream);
    let mut used = stream.samples.iter().map(|s| s.data.len()).sum::<usize>()
        + stream.video.pending.len()
        + stream.video.init.len();
    while used.saturating_add(len) > LIMIT || stream.samples.len() >= SAMPLES / 2 {
        let Some(n) = stream
            .samples
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, s)| s.sync && s.pts < stream.position - 5.)
            .map(|(i, _)| i)
        else {
            break;
        };
        used -= stream
            .samples
            .drain(..n)
            .map(|s| s.data.len())
            .sum::<usize>();
        stream.generation += 1;
        stream.rebuild_ranges();
    }
    used.saturating_add(len) <= LIMIT
}

fn word(b: &[u8]) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(..4)?.try_into().ok()?) as usize)
}

// MSE initialization segments must have empty sample tables. Check them
// before the reader expands a constant-size stsz into individual samples.
fn empty_tables(mut boxes: &[u8], path: &[[u8; 4]]) -> Option<()> {
    while !boxes.is_empty() {
        let n = word(boxes)?;
        let payload = boxes.get(8..n)?;
        let kind = &boxes[4..8];
        if let Some((first, rest)) = path.split_first() {
            if kind == first {
                empty_tables(payload, rest)?;
            }
        } else if kind == b"stsz" && word(payload.get(8..)?)? != 0 {
            return None;
        }
        boxes = &boxes[n..];
    }
    Some(())
}

// A trun can specify billions of samples without per-sample fields.
// Bound the aggregate count before the demuxer expands default values.
fn check_runs(mut b: &[u8], depth: u8, remaining: &mut usize) -> Option<()> {
    while !b.is_empty() {
        let n = word(b)?;
        let data = b.get(8..n)?;
        match (&b[4..8], depth) {
            (b"traf", 0) => check_runs(data, 1, remaining)?,
            (b"trun", 1) => *remaining = remaining.checked_sub(word(data.get(4..)?)?)?,
            _ => {}
        }
        b = &b[n..];
    }
    Some(())
}

pub(super) fn append(stream: &mut Stream, bytes: &[u8], offset: f64) -> Option<()> {
    parse(stream, bytes, offset, false)
}

fn evict_audio(stream: &mut Stream) {
    if stream.audio_samples.len() >= SAMPLES / 2 {
        stream
            .audio_samples
            .retain(|s| s.pts + s.duration >= stream.position - 5.);
        stream.rebuild_ranges();
    }
}

pub(super) fn audio_room(stream: &mut Stream, len: usize) -> bool {
    evict_audio(stream);
    let used = stream
        .audio_samples
        .iter()
        .map(|s| s.data.len())
        .sum::<usize>()
        + stream.audio.pending.len()
        + stream.audio.init.len();
    used.saturating_add(len) <= LIMIT
}

pub(super) fn append_audio(stream: &mut Stream, bytes: &[u8], offset: f64) -> Option<()> {
    parse(stream, bytes, offset, true)
}

// re_mp4 exposes the fields of the AudioSpecificConfig, not its original
// bytes. Repack the standard AAC-LC configuration for 1024-sample frames.
fn asc(entry: &re_mp4::Mp4aBox) -> Option<Arc<[u8]>> {
    let cfg = &entry.esds.as_ref()?.es_desc.dec_config;
    let a = &cfg.dec_specific;
    if cfg.object_type_indication != 0x40
        || a.profile != 2
        || a.freq_index > 12
        || !matches!(a.chan_conf, 1 | 2)
    {
        return None;
    }
    Some(Arc::from([
        16 | a.freq_index >> 1,
        (a.freq_index << 7) | (a.chan_conf << 3),
    ]))
}

fn parse(stream: &mut Stream, bytes: &[u8], offset: f64, audio_only: bool) -> Option<()> {
    let separate_audio = !stream.audio.init.is_empty();
    let input = if audio_only {
        &mut stream.audio
    } else {
        &mut stream.video
    };
    let mut audio = Vec::new();
    let mut budget = LIMIT.checked_sub(stream.audio_samples.iter().map(|s| s.data.len()).sum())?;
    input.pending.extend_from_slice(bytes);
    let mut pos = 0;
    let mut consumed = 0;
    let mut fragment = None;
    let mut output = Vec::new();
    let mut remaining = SAMPLES;
    while input.pending.len() - pos >= 8 {
        let b = &input.pending[pos..];
        let n = word(b)?;
        if !(8..=LIMIT).contains(&n) {
            return None;
        }
        let Some(data) = b.get(8..n) else { break };
        match &b[4..8] {
            b"ftyp" if fragment.is_none() => input.init = b[..n].to_vec(),
            b"moov" if fragment.is_none() => {
                if input.init.len() + n > 1024 * 1024 {
                    return None;
                }
                empty_tables(data, &[*b"trak", *b"mdia", *b"minf", *b"stbl"])?;
                input.init.extend_from_slice(&b[..n]);
                let movie = re_mp4::Mp4::read_bytes(&input.init).ok()?;
                let mut found = false;
                let mut has_audio = false;
                for track in movie.tracks().values() {
                    if track.timescale == 0 || !track.samples.is_empty() {
                        return None;
                    }
                    match &track.trak(&movie).mdia.minf.stbl.stsd.contents {
                        re_mp4::StsdBoxContent::Mp4a(entry) => {
                            if has_audio {
                                return None;
                            }
                            has_audio = true;
                            asc(entry)?;
                            found |= audio_only;
                        }
                        re_mp4::StsdBoxContent::Avc1(_) if !audio_only => {
                            stream.width = track.width.into();
                            stream.height = track.height.into();
                            found = true;
                        }
                        _ => return None,
                    }
                }
                if !found
                    || (audio_only && stream.muxed)
                    || (!audio_only && has_audio && separate_audio)
                {
                    return None;
                }
                if !audio_only {
                    stream.muxed = has_audio;
                }
            }
            b"moof" if fragment.is_none() => {
                check_runs(data, 0, &mut remaining)?;
                fragment = Some(pos);
            }
            b"mdat" => {
                let start = fragment.take()?;
                let mut file = input.init.clone();
                file.extend_from_slice(&input.pending[start..pos + n]);
                let movie = re_mp4::Mp4::read_bytes(&file).ok()?;
                let mut available = data.len();
                for track in movie.tracks().values().filter(|t| !t.samples.is_empty()) {
                    let (config, target, buffered): (Arc<[u8]>, &mut Vec<Sample>, usize) =
                        match &track.trak(&movie).mdia.minf.stbl.stsd.contents {
                            re_mp4::StsdBoxContent::Mp4a(entry) => {
                                (asc(entry)?, &mut audio, stream.audio_samples.len())
                            }
                            re_mp4::StsdBoxContent::Avc1(_) if !audio_only => (
                                track.raw_codec_config(&movie)?.into(),
                                &mut output,
                                stream.samples.len(),
                            ),
                            _ => return None,
                        };
                    if buffered + target.len() + track.samples.len() > SAMPLES {
                        return None;
                    }
                    let scale = track.timescale as f64;
                    if scale == 0. || track.samples.is_empty() || config.len() > 65536 {
                        return None;
                    }
                    for sample in &track.samples {
                        available = available.checked_sub(usize::try_from(sample.size).ok()?)?;
                        let range = sample.byte_range();
                        if range.start < file.len() - data.len()
                            || sample.size == 0
                            || sample.size > 2 * 1024 * 1024
                            || sample.duration == 0
                        {
                            return None;
                        }
                        budget = budget.checked_sub(range.len())?;
                        target.push(Sample {
                            config: config.clone(),
                            data: file.get(range)?.to_vec(),
                            pts: sample.composition_timestamp as f64 / scale + offset,
                            duration: sample.duration as f64 / scale,
                            sync: sample.is_sync,
                        });
                    }
                }
            }
            b"free" | b"styp" | b"sidx" | b"emsg" | b"prft" | b"mfra" => {}
            _ => return None,
        }
        pos += n;
        if fragment.is_none() {
            consumed = pos;
        }
    }
    input.pending.drain(..consumed);
    if !output.is_empty() || !audio.is_empty() {
        stream.audio_samples.extend(audio);
        stream
            .audio_samples
            .make_contiguous()
            .sort_by(|a, b| a.pts.total_cmp(&b.pts));

        stream.samples.extend(output);
        stream.rebuild_ranges();
    }
    Some(())
}

#[cfg(test)]
mod audio_tests {
    use super::*;
    const TONE: &[u8] = include_bytes!("../../../../engine/tests/fixtures/tone.mp4");

    #[test]
    fn fragmented_mono_aac() {
        let mut stream = Stream::default();
        for chunk in TONE.chunks(113) {
            assert!(audio_room(&mut stream, chunk.len()));
            append_audio(&mut stream, chunk, 3.).unwrap();
        }
        assert_eq!(stream.audio_samples.len(), 12);
        assert_eq!(&*stream.audio_samples[0].config, &[0x12, 0x08]);
        assert_eq!(stream.audio_samples[0].pts, 3.);
        assert_eq!(stream.ranges.len(), 1);
        assert!(stream.ranges[0].1 > 3.24);
        assert!(stream.samples.is_empty());
    }

    #[test]
    fn muxed_stereo_and_avc() {
        // Reuse red-blue.mp4 with a 250 ms, 660 Hz stereo sine at 48 kHz.
        let data = include_bytes!("../../../../engine/tests/fixtures/stereo-fragmented.mp4");
        let mut stream = Stream::default();
        append(&mut stream, data, 0.).unwrap();
        assert!(stream.muxed);
        assert_eq!(stream.samples.len(), 2);
        assert_eq!(&*stream.audio_samples[0].config, &[0x11, 0x90]);
        assert_eq!(stream.ranges, stream.audio_ranges);
        assert!(stream.ranges[0].1 > 0.24);
    }

    #[test]
    fn rejects_other_profiles_and_channel_layouts() {
        for second in [[0x2a, 0x08], [0x12, 0x30]] {
            let mut bytes = TONE.to_vec();
            let at = bytes
                .windows(5)
                .position(|b| b == [0x12, 0x08, 0x56, 0xe5, 0x00])
                .unwrap();
            bytes[at..at + 2].copy_from_slice(&second);
            assert!(append_audio(&mut Stream::default(), &bytes, 0.).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_boxes_and_discontinuous_timestamps() {
        let mut s = Stream::default();
        let bytes = include_bytes!("../../../../engine/tests/fixtures/red-blue-fragmented.mp4");
        for part in bytes.chunks(7) {
            append(&mut s, part, 10.).unwrap();
        }
        assert_eq!(s.ranges, [(10., 12.)]);
        assert!(s.video.pending.is_empty());
        let i = bytes.windows(4).position(|w| w == b"moof").unwrap() - 4;
        append(&mut s, &bytes[i..], 15.).unwrap();
        assert_eq!(s.ranges, [(10., 12.), (15., 17.)]);
    }
    #[test]
    fn invalid_sizes_and_default_sample_counts_are_bounded() {
        let mut s = Stream::default();
        assert!(append(&mut s, b"\0\0\0\x07moof", 0.).is_none());
        assert!(check_runs(b"\0\0\0\x10trun\0\0\0\0\xff\xff\xff\xff", 1, &mut 10).is_none());
        assert!(!room(&mut s, LIMIT + 1));
    }
}
