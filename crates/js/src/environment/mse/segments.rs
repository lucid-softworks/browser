//! Frame the byte stream before handing one complete fragment at a time to
//! re_mp4. Each fragment retains its own tfdt, including discontinuities.
use dom::stream::{Sample, Stream};
use std::sync::Arc;

const LIMIT: usize = 24 * 1024 * 1024;
const SAMPLES: usize = 4096;

pub(super) fn room(stream: &mut Stream, len: usize) -> bool {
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
    stream.video.pending.extend_from_slice(bytes);
    let mut pos = 0;
    let mut consumed = 0;
    let mut fragment = None;
    let mut output = Vec::new();
    let mut remaining = SAMPLES.checked_sub(stream.samples.len())?;
    while stream.video.pending.len() - pos >= 8 {
        let b = &stream.video.pending[pos..];
        let n = word(b)?;
        if !(8..=LIMIT).contains(&n) {
            return None;
        }
        let Some(data) = b.get(8..n) else { break };
        match &b[4..8] {
            b"ftyp" if fragment.is_none() => stream.video.init = b[..n].to_vec(),
            b"moov" if fragment.is_none() => {
                if stream.video.init.len() + n > 1024 * 1024 {
                    return None;
                }
                stream.video.init.extend_from_slice(&b[..n]);
                let movie = re_mp4::Mp4::read_bytes(&stream.video.init).ok()?;
                let track = movie.tracks().values().find(|t| {
                    t.codec_string(&movie)
                        .is_some_and(|s| s.starts_with("avc1."))
                })?;
                if track.timescale == 0 || !track.samples.is_empty() {
                    return None;
                }
                stream.width = track.width.into();
                stream.height = track.height.into();
            }
            b"moof" if fragment.is_none() => {
                check_runs(data, 0, &mut remaining)?;
                fragment = Some(pos);
            }
            b"mdat" => {
                let start = fragment.take()?;
                let mut file = stream.video.init.clone();
                file.extend_from_slice(&stream.video.pending[start..pos + n]);
                let movie = re_mp4::Mp4::read_bytes(&file).ok()?;
                let track = movie.tracks().values().find(|t| {
                    t.codec_string(&movie)
                        .is_some_and(|s| s.starts_with("avc1."))
                })?;
                let config: Arc<[u8]> = track.raw_codec_config(&movie)?.into();
                let scale = track.timescale as f64;
                if scale == 0. || track.samples.is_empty() || config.len() > 65536 {
                    return None;
                }
                for sample in &track.samples {
                    let range = sample.byte_range();
                    if range.start < file.len() - data.len()
                        || sample.size == 0
                        || sample.size > 2 * 1024 * 1024
                        || sample.duration == 0
                    {
                        return None;
                    }
                    output.push(Sample {
                        config: config.clone(),
                        data: file.get(range)?.to_vec(),
                        pts: sample.composition_timestamp as f64 / scale + offset,
                        duration: sample.duration as f64 / scale,
                        sync: sample.is_sync,
                    });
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
    stream.video.pending.drain(..consumed);
    if !output.is_empty() {
        stream.samples.extend(output);
        stream.rebuild_ranges();
    }
    Some(())
}
