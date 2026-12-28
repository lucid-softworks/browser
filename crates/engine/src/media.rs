//! Progressive MP4 clips and streaming AVC access units. Decode on explicit play only, with a fixed
//! page budget. Posters remain in the image cache underneath playing frames.
use super::{data_payload, resolve_url, DecodedImage, PageImages};
use dom::{Document, NodeData, NodeId};
use rust_h264::{
    decoder::{Decoder, Frame},
    nal::{parse_avcc, parse_avcc_config, parse_sps_info, NalUnitType},
};
use std::{borrow::Cow, collections::HashMap, sync::Arc, time::Instant};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const PAGE_PIXELS: u64 = 12 * 1024 * 1024;
type Picture = (f64, Arc<DecodedImage>);

#[derive(Default)]
struct Players(HashMap<NodeId, Player>);

mod delivery;

#[derive(Default)]
pub(super) struct Videos {
    local: Players,
    worker: Option<delivery::Worker>,
    presented: PageImages,
}

#[derive(Clone)]
struct Source {
    id: NodeId,
    playing: bool,
    url: Arc<str>,
    stream: Option<Arc<std::sync::Mutex<dom::stream::Stream>>>,
}
impl Source {
    fn same_media(&self, other: &Self) -> bool {
        self.id == other.id
            && self.url == other.url
            && match (&self.stream, &other.stream) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

struct Player {
    live: Option<Box<Live>>,
    url: Arc<str>,
    frames: Vec<Picture>,
    index: usize,
    elapsed: f64,
    last: Option<Instant>,
}

impl crate::Engine {
    /// Keep fetch, codec and audio work off interactive hosts' page threads.
    /// Headless navigation retains the synchronous, host-driven media clock.
    pub fn enable_background_media(&mut self) {
        self.background_media = true;
    }

    /// Install a lazy device factory before starting playback.
    pub fn set_audio_output(&mut self, open: audio::OpenAudio) {
        self.open_audio = Some(open);
    }

    /// Keep feeding the device when a playing tab is in the background.
    pub fn needs_audio_ticks(&self) -> bool {
        self.videos
            .worker
            .as_ref()
            .is_some_and(|w| w.audio_active())
            || self.videos.local.0.values().any(|player| {
                player.last.is_some()
                    && player.live.as_ref().is_some_and(|live| live.audio.active())
            })
            || self.child_needs_audio_ticks()
    }
}

impl Videos {
    pub fn resized(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.resized)
    }
    pub fn sync(
        &mut self,
        doc: &Document,
        base: &str,
        open: Option<audio::OpenAudio>,
        background: bool,
    ) {
        let mut sources = Vec::new();
        for (&id, &playing) in doc.media_playing.iter() {
            if !playing
                && !self.local.0.contains_key(&id)
                && !self.worker.as_ref().is_some_and(|w| w.contains(id))
            {
                continue;
            }
            if sources.len() >= 4 {
                break;
            }
            let NodeData::Element(el) = &doc.get(id).data else {
                continue;
            };
            let mut root = id;
            while let Some(parent) = doc.get(root).parent {
                root = parent;
            }
            if root != doc.root() {
                continue;
            }
            let Some(src) = el
                .attrs
                .get("src")
                .map(|s| s.trim())
                .filter(|s| s.len() <= MAX_BYTES * 2)
            else {
                continue;
            };
            let stream = doc.media_streams.get(&id);
            let url = if stream.is_some() || src.starts_with("data:") {
                src.to_owned()
            } else if let Some(url) = resolve_url(base, src) {
                url
            } else {
                continue;
            };
            sources.push(Source {
                id,
                playing,
                url: url.into(),
                stream: stream.cloned(),
            });
        }
        if !background {
            self.local.sync(sources, open);
            return;
        }
        if sources.is_empty() {
            self.worker = None;
            self.presented.clear();
            return;
        }
        if self.worker.is_none() {
            self.local.0.clear();
            self.worker = delivery::Worker::new(open);
        }
        if let Some(worker) = &mut self.worker {
            worker.sync(sources, &mut self.presented);
        }
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        if let Some(worker) = &mut self.worker {
            worker.poll(&mut self.presented)
        } else {
            self.local.advance(now)
        }
    }

    pub fn frames(&self) -> impl Iterator<Item = (NodeId, &Arc<DecodedImage>)> {
        self.local
            .frames()
            .chain(self.presented.iter().map(|(&id, frame)| (id, frame)))
    }
}

impl Players {
    fn sync(&mut self, sources: Vec<Source>, open: Option<audio::OpenAudio>) {
        let mut next = HashMap::new();
        let mut remaining = PAGE_PIXELS;
        for Source {
            id,
            playing,
            url,
            stream,
        } in sources
        {
            let stream = stream.as_ref();
            let mut player = if let Some(old) = self.0.remove(&id).filter(|p| {
                p.url == url
                    && match (&p.live, stream) {
                        (Some(live), Some(stream)) => Arc::ptr_eq(&live.stream, stream),
                        (None, None) => true,
                        _ => false,
                    }
            }) {
                old
            } else if playing {
                // Remember failures until src changes, including across unrelated reflows.
                let live = stream.map(|s| Box::new(Live::new(s.clone(), open)));
                let frames = if live.is_some() {
                    Vec::new()
                } else {
                    load(&url, remaining).unwrap_or_default()
                };
                Player {
                    live,
                    url,
                    frames,
                    index: 0,
                    elapsed: 0.0,
                    last: None,
                }
            } else {
                continue;
            };
            if let Some(live) = &mut player.live {
                if playing && player.frames.is_empty() {
                    live.advance(0., &mut player.frames);
                }
            }
            if let Some((_, f)) = player.frames.first() {
                let pixels = u64::from(f.w) * u64::from(f.h) * player.frames.len() as u64;
                let Some(rest) = remaining.checked_sub(pixels) else {
                    continue;
                };
                remaining = rest;
            }
            if playing {
                player.last.get_or_insert_with(Instant::now);
            } else {
                player.last = None;
                if let Some(live) = &mut player.live {
                    live.audio.pause();
                }
            }
            next.insert(id, player);
        }
        self.0 = next;
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        for player in self.0.values_mut() {
            let Some(last) = &mut player.last else {
                continue;
            };
            let delta = now.saturating_duration_since(*last).as_secs_f64();
            *last = now;
            if let Some(live) = &mut player.live {
                dirty |= live.advance(delta, &mut player.frames);
                continue;
            }
            player.elapsed += delta;
            let index = player
                .frames
                .partition_point(|(t, _)| *t <= player.elapsed)
                .saturating_sub(1);
            dirty |= player.index != index;
            player.index = index;
        }
        dirty
    }

    pub fn frames(&self) -> impl Iterator<Item = (NodeId, &Arc<DecodedImage>)> {
        self.0
            .iter()
            .filter_map(|(&id, p)| Some((id, &p.frames.get(p.index)?.1)))
    }
}

impl Videos {
    pub fn overlay<'a>(&self, images: &'a PageImages) -> Cow<'a, PageImages> {
        let mut result = Cow::Borrowed(images);
        for (id, frame) in self.frames() {
            result.to_mut().insert(id, frame.clone());
        }
        result
    }
}

fn load(url: &str, budget: u64) -> Option<Vec<Picture>> {
    let bytes = if url.starts_with("data:") {
        data_payload(url)?.1
    } else {
        net::fetch_bounded_http(url, MAX_BYTES)?
    };
    if bytes.len() > MAX_BYTES {
        return None;
    }
    std::panic::catch_unwind(|| decode(&bytes, budget)).ok()?
}

fn configure(
    config: &[u8],
    count: u64,
    budget: u64,
) -> Option<(Decoder, rust_h264::nal::SpsInfo, usize)> {
    let avc = parse_avcc_config(config).ok()?;
    let [sps] = avc.sps_nals.as_slice() else {
        return None;
    };
    let info = parse_sps_info(sps).ok()?;
    if info.coded_width > 1920
        || info.coded_height > 1088
        || !info.progressive
        || info.reference_frames > 8
        || info.chroma_format != 1
        || info.bit_depth_luma != 8
        || info.bit_depth_chroma != 8
        || !matches!(info.profile, 66 | 77 | 100)
        || u64::from(info.coded_width) * u64::from(info.coded_height) * count > budget
    {
        return None;
    }
    let mut decoder = Decoder::new();
    decoder.decode_nal(sps).ok()?;
    for pps in &avc.pps_nals {
        if pps.nal_unit_type != NalUnitType::Pps {
            return None;
        }
        decoder.decode_nal(pps).ok()?;
    }
    Some((decoder, info, avc.length_size))
}

pub(crate) mod audio;
mod live;
use live::Live;

fn decode(bytes: &[u8], budget: u64) -> Option<Vec<Picture>> {
    let mp4 = re_mp4::Mp4::read_bytes(bytes).ok()?;
    if mp4.is_truncated {
        return None;
    }
    let track = mp4
        .tracks()
        .values()
        .find(|t| t.codec_string(&mp4).is_some_and(|s| s.starts_with("avc1.")))?;
    if track.samples.is_empty() || track.samples.len() > 600 || track.timescale == 0 {
        return None;
    }
    let config = track.raw_codec_config(&mp4)?;
    let (mut decoder, info, length_size) = configure(&config, track.samples.len() as u64, budget)?;
    let mut frames = Vec::new();
    let mut total = 0;
    for sample in &track.samples {
        total = sample.size.checked_add(total)?;
        if total > MAX_BYTES as u64 || sample.size > 512 * 1024 {
            return None;
        }
        let data = bytes.get(sample.byte_range())?;
        for nal in parse_avcc(data, length_size) {
            match nal.nal_unit_type {
                NalUnitType::Slice | NalUnitType::SliceIdr => {}
                // Do not let in-band parameter sets replace the validated dimensions.
                NalUnitType::Sps | NalUnitType::Pps => return None,
                _ => continue,
            }
            if let Some(frame) = decoder.decode_nal(&nal).ok()? {
                if frames.len() >= track.samples.len() {
                    return None;
                }
                frames.push(frame);
            }
        }
    }
    frames.extend(decoder.flush());
    if frames.len() != track.samples.len() {
        return None;
    }
    // Decoder output is in decode order. Use MP4 composition times for display order.
    let mut pictures = Vec::new();
    for (frame, sample) in frames.into_iter().zip(&track.samples) {
        if (frame.width, frame.height) != (info.width, info.height) {
            return None;
        }
        pictures.push((
            sample.composition_timestamp as f64 / track.timescale as f64,
            Arc::new(rgb(frame, info.full_range, info.matrix == 1)?),
        ));
    }
    pictures.sort_by(|a, b| a.0.total_cmp(&b.0));
    let start = pictures.first()?.0;
    for (time, _) in &mut pictures {
        *time -= start;
    }
    Some(pictures)
}

// 8-bit planar YUV 4:2:0, using the SPS range and BT.709 or BT.601 coefficients.
fn rgb(frame: Frame, full: bool, hd: bool) -> Option<DecodedImage> {
    let (w, h) = (frame.width, frame.height);
    let (rv, gu, gv, bu) = if hd {
        (1.5748, 0.1873, 0.4681, 1.8556)
    } else {
        (1.402, 0.3441, 0.7141, 1.772)
    };
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let i = (y / 2 * frame.chroma_width() + x / 2) as usize;
            let luma = f32::from(*frame.y.get((y * w + x) as usize)?);
            let luma = if full {
                luma
            } else {
                (luma - 16.) * 255. / 219.
            };
            let scale = if full { 1. } else { 255. / 224. };
            let u = (f32::from(*frame.u.get(i)?) - 128.) * scale;
            let v = (f32::from(*frame.v.get(i)?) - 128.) * scale;
            rgba.extend_from_slice(&[
                (luma + rv * v).round() as u8,
                (luma - gu * u - gv * v).round() as u8,
                (luma + bu * u).round() as u8,
                255,
            ]);
        }
    }
    Some(DecodedImage { rgba, w, h })
}

/// A decoded frame shared with the native window without copying page pixels.
#[derive(Clone)]
pub struct PictureInPictureFrame {
    pub sequence: u64,
    image: Arc<DecodedImage>,
}

impl PictureInPictureFrame {
    pub fn pixels(&self) -> (u32, u32, &[u8]) {
        (self.image.w, self.image.h, &self.image.rgba)
    }
    pub fn same_image(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
    }
}

impl super::Engine {
    /// Opt in before navigation only when the host can create a floating window.
    pub fn enable_picture_in_picture(&mut self) {
        self.picture_in_picture_enabled = true;
    }

    fn presentation(&self) -> Option<(NodeId, u64)> {
        match &self.state {
            super::LoadState::Loaded { doc: Some(doc), .. } => doc.picture_in_picture,
            _ => None,
        }
    }

    /// Called after rendering, when the player list reflects source changes and removals.
    pub fn picture_in_picture_frame(&mut self) -> Option<PictureInPictureFrame> {
        let (id, sequence) = self.presentation()?;
        if let super::LoadState::Loaded { doc: Some(doc), .. } = &self.state {
            if matches!(&doc.get(id).data,NodeData::Element(el) if el.attrs.contains_key("disablepictureinpicture"))
            {
                self.update_picture_in_picture(sequence, None);
                return None;
            }
        }
        let image = self
            .videos
            .frames()
            .find(|(node, _)| *node == id)
            .map(|(_, image)| image.clone());
        if image.is_none() && !self.videos.worker.as_ref().is_some_and(|w| w.pending(id)) {
            self.update_picture_in_picture(sequence, None);
        }
        image.map(|image| PictureInPictureFrame { sequence, image })
    }

    pub fn update_picture_in_picture(&mut self, sequence: u64, size: Option<(u32, u32)>) -> bool {
        if self.presentation().map(|(_, s)| s) != Some(sequence) {
            return false;
        }
        let Some(session) = &self.session else {
            return false;
        };
        let _host = self.js_context.enter();
        let (doc, console) = session.update_picture_in_picture(sequence, size);
        self.adopt_session_result(doc, console);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_crosses_timestamp_rounding_boundaries() {
        use dom::stream::{Sample, Stream};
        use std::sync::Mutex;
        let mut stream = Stream {
            position: 1.23,
            ..Default::default()
        };
        // Exercise the audio-only media clock with the output device disabled.
        stream.audio_samples = [(0.067, 1.234), (1.235, 1.501), (1.502, 1.668), (1.670, 2.)]
            .into_iter()
            .map(|(pts, end)| Sample {
                pts,
                duration: end - pts,
                sync: true,
                config: Default::default(),
                data: Default::default(),
            })
            .collect();
        stream.rebuild_ranges();
        let shared = Arc::new(Mutex::new(stream));
        let mut live = Live::new(shared.clone(), None);
        live.advance(0.6, &mut vec![]);
        assert_eq!(shared.lock().unwrap().position, 1.668);
    }

    #[test]
    fn clip_budget_includes_all_frames() {
        let bytes = include_bytes!("../tests/fixtures/red-blue.mp4");
        assert!(decode(bytes, 511).is_none());
        assert_eq!(decode(bytes, 512).unwrap().len(), 2);
        assert!(decode(&bytes[..bytes.len() - 10], PAGE_PIXELS).is_none());
    }
}
