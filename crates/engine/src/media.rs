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
mod layer;
pub(crate) use layer::Capture;
pub use layer::VideoLayer;

#[derive(Default)]
pub(super) struct Videos {
    local: Players,
    worker: Option<delivery::Worker>,
    presented: PageImages,
    pub(super) layer: Option<VideoLayer>,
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
    direct: bool,
    live: Option<Box<Live>>,
    url: Arc<str>,
    frames: Vec<Picture>,
    index: usize,
    elapsed: f64,
    last: Option<Instant>,
}

impl crate::Engine {
    pub(super) fn publish_video_frames(&self) {
        let Some(session) = &self.session else {
            return;
        };
        let crate::LoadState::Loaded {
            doc: Some(doc),
            url,
            ..
        } = &self.state
        else {
            return;
        };
        if doc.media_playing.is_empty() {
            return;
        }
        let page = crate::resources::http_origin(url);
        let videos = &self.videos;
        let mut frames = HashMap::new();
        for &id in doc.media_playing.keys() {
            if doc.media_streams.contains_key(&id)
                || videos.worker.as_ref().is_some_and(|w| w.pending(id))
            {
                continue;
            }
            if !matches!(&doc.get(id).data,NodeData::Element(el) if el.tag=="video") {
                continue;
            }
            let value = videos
                .frames()
                .find(|(node, _)| *node == id)
                .map(|(_, image)| {
                    let source = if let Some(worker) = &videos.worker {
                        worker.direct_url(id)
                    } else {
                        videos
                            .local
                            .0
                            .get(&id)
                            .filter(|p| p.direct)
                            .map(|p| p.url.as_ref())
                    };
                    // A redirect or a cross-origin response without a proven
                    // grant can be displayed but must never expose frame bytes.
                    let clean = source.is_some_and(|src| {
                        src.starts_with("data:")
                            || (page.is_some() && page == crate::resources::http_origin(src))
                    });
                    let pixels = if clean {
                        js::ImageReadback::Clean(image.clone())
                    } else {
                        js::ImageReadback::Restricted
                    };
                    (pixels, image.w, image.h)
                });
            frames.insert(id, value);
        }
        if !frames.is_empty() {
            session.set_video_frames(frames);
        }
    }

    /// Keep fetch, codec and audio work off interactive hosts' page threads.
    /// Headless navigation retains the synchronous, host-driven media clock.
    pub fn enable_background_media(&mut self) {
        self.background_media = true;
    }

    /// Install a lazy device factory before starting playback.
    pub fn set_audio_output(&mut self, open: audio::OpenAudio) {
        self.open_audio = Some(std::sync::Arc::new(open));
    }

    /// Install a closure-based audio sink factory before starting playback.
    pub fn set_audio_output_factory(&mut self, open: audio::AudioFactory) {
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
        open: Option<audio::AudioFactory>,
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
            // A detached playing video is still a canvas texture source.
            if root != doc.root() && el.tag != "video" {
                continue;
            }
            let stream = doc.media_streams.get(&id);
            let audio_src = if el.tag == "audio" {
                stream.and_then(|s| s.lock().ok()?.progressive_audio.clone())
            } else {
                None
            };
            let Some(src) = audio_src
                .as_deref()
                .or_else(|| el.attrs.get("src").map(String::as_str))
                .or_else(|| {
                    doc.get(id).children.iter().find_map(|&child| {
                        let NodeData::Element(source) = &doc.get(child).data else {
                            return None;
                        };
                        if source.tag != "source"
                            || el.tag != "video"
                            || source.attrs.get("type").is_some_and(|ty| {
                                !ty.split(';')
                                    .next()
                                    .unwrap_or("")
                                    .trim()
                                    .eq_ignore_ascii_case("video/mp4")
                            })
                        {
                            return None;
                        }
                        source.attrs.get("src").map(String::as_str)
                    })
                })
                .map(str::trim)
                .filter(|s| s.len() <= MAX_BYTES * 2)
            else {
                continue;
            };
            let url = if (stream.is_some() && audio_src.is_none()) || src.starts_with("data:") {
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
    fn sync(&mut self, sources: Vec<Source>, open: Option<audio::AudioFactory>) {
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
                        (Some(live), None) => live.progressive(),
                        _ => false,
                    }
            }) {
                old
            } else if playing {
                // Remember failures until src changes, including across unrelated reflows.
                let live = stream.map(|s| {
                    let mut live = Box::new(Live::new(s.clone(), open.clone()));
                    if s.lock().unwrap().progressive_audio.is_some() {
                        live.feed = Some(audio::Feed::new(url.clone()));
                    }
                    live
                });
                let Clip {
                    frames,
                    direct,
                    live,
                } = if live.is_some() {
                    Clip {
                        live,
                        ..Default::default()
                    }
                } else {
                    load(&url, remaining).unwrap_or_default()
                };
                Player {
                    direct,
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
                let pixels = u64::from(f.w)
                    * u64::from(f.h)
                    * if player.live.as_ref().is_some_and(|l| l.progressive()) {
                        6
                    } else {
                        player.frames.len() as u64
                    };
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

fn media_bytes(url: &str) -> Option<Vec<u8>> {
    let bytes = if url.starts_with("data:") {
        data_payload(url)?.1
    } else {
        net::fetch_bounded_http(url, MAX_BYTES)?
    };
    if bytes.len() > MAX_BYTES {
        return None;
    }
    Some(bytes)
}

#[derive(Default)]
struct Clip {
    frames: Vec<Picture>,
    live: Option<Box<Live>>,
    direct: bool,
}

fn load(url: &str, budget: u64) -> Option<Clip> {
    let (bytes, direct) = if url.starts_with("data:") {
        (media_bytes(url)?, true)
    } else {
        let response = net::fetch_bounded_http_response(url, MAX_BYTES)?;
        (response.body, response.final_url == url)
    };
    let mut clip = std::panic::catch_unwind(|| decode(&bytes, budget)).ok()??;
    clip.direct = direct;
    Some(clip)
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

fn decode(bytes: &[u8], budget: u64) -> Option<Clip> {
    decode_clip(bytes, budget, 600)
}

fn decode_clip(bytes: &[u8], budget: u64, preload_limit: u64) -> Option<Clip> {
    let mp4 = re_mp4::Mp4::read_bytes(bytes).ok()?;
    if mp4.is_truncated {
        return None;
    }
    let track = mp4
        .tracks()
        .values()
        .find(|t| t.codec_string(&mp4).is_some_and(|s| s.starts_with("avc1.")))?;
    if track.samples.is_empty() || track.samples.len() > 65536 || track.timescale == 0 {
        return None;
    }
    let config = track.raw_codec_config(&mp4)?;
    let matrix = &track.trak(&mp4).tkhd.matrix;
    let rotation = match (matrix.a, matrix.b, matrix.c, matrix.d) {
        (0, 65536, -65536, 0) => 1,
        (-65536, 0, 0, -65536) => 2,
        (0, -65536, 65536, 0) => 3,
        _ => 0,
    };
    // Reuse the bounded streaming decoder for long clips. Reserve room
    // for the displayed frame and the entire reorder queue.
    let count = track.samples.len() as u64;
    let (mut decoder, info, length_size) = configure(&config, count.min(6), budget)?;
    if count > preload_limit
        || count * u64::from(info.coded_width) * u64::from(info.coded_height) > budget
    {
        use dom::stream::{Sample, Stream};
        let mut stream = Stream::default();
        let config: Arc<[u8]> = Arc::from(config.as_ref());
        let start = track
            .samples
            .iter()
            .map(|s| s.composition_timestamp)
            .min()? as f64;
        let scale = track.timescale as f64;
        let mut total = 0;
        let mut end = 0f64;
        for sample in &track.samples {
            total = sample.size.checked_add(total)?;
            if total > MAX_BYTES as u64 || sample.size > 512 * 1024 || sample.duration == 0 {
                return None;
            }
            let pts = (sample.composition_timestamp as f64 - start) / scale;
            let duration = sample.duration as f64 / scale;
            end = end.max(pts + duration);
            stream.samples.push_back(Sample {
                config: config.clone(),
                data: bytes.get(sample.byte_range())?.into(),
                pts,
                duration,
                sync: sample.is_sync,
            });
        }
        stream.ranges.push((0., end));
        stream.ended = true;
        let mut live = Box::new(Live::new(Arc::new(std::sync::Mutex::new(stream)), None));
        live.rotation = Some(rotation);
        return Some(Clip {
            live: Some(live),
            ..Default::default()
        });
    }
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
            Arc::new(orient(
                rgb(frame, info.full_range, info.matrix == 1)?,
                rotation,
            )),
        ));
    }
    pictures.sort_by(|a, b| a.0.total_cmp(&b.0));
    let start = pictures.first()?.0;
    for (time, _) in &mut pictures {
        *time -= start;
    }
    Some(Clip {
        frames: pictures,
        ..Default::default()
    })
}

// Apply display rotation once so paint, video dimensions and texture
// uploads all see the same row order and aspect ratio.
fn orient(mut image: DecodedImage, turns: u8) -> DecodedImage {
    if turns == 0 {
        return image;
    }
    let (w, h) = (image.w as usize, image.h as usize);
    let mut out = vec![0; image.rgba.len()];
    for (i, pixel) in image.rgba.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let dest = match turns {
            1 => x * h + h - 1 - y,
            2 => w * h - 1 - i,
            _ => (w - 1 - x) * h + y,
        };
        out[4 * dest..4 * dest + 4].copy_from_slice(pixel);
    }
    if turns != 2 {
        std::mem::swap(&mut image.w, &mut image.h);
    }
    image.rgba = out;
    image
}

// 8-bit planar YUV 4:2:0, using the SPS range and BT.709 or BT.601 coefficients.
fn rgb(frame: Frame, full: bool, hd: bool) -> Option<DecodedImage> {
    let (w, h) = (frame.width, frame.height);
    let (rv, gu, gv, bu) = if hd {
        (1.5748, 0.1873, 0.4681, 1.8556)
    } else {
        (1.402, 0.3441, 0.7141, 1.772)
    };
    // configure() admits only eight-bit 4:2:0. Both pixels in a pair
    // share chroma. Keep 14 fractional bits and round once at the end.
    let width = w as usize;
    let height = h as usize;
    let stride = frame.chroma_width() as usize;
    let size = width.checked_mul(height)?;
    if width == 0
        || height == 0
        || frame.y.len() < size
        || stride < width.div_ceil(2)
        || frame.u.len().min(frame.v.len()) < stride * height.div_ceil(2)
    {
        return None;
    }
    const ONE: i32 = 1 << 14;
    let scale = if full { 1.0 } else { 255.0 / 224.0 };
    let coeff = |v: f64| (v * scale * f64::from(ONE)).round() as i32;
    let (rv, gu, gv, bu) = (coeff(rv), coeff(gu), coeff(gv), coeff(bu));
    let gain = if full { ONE } else { (255 * ONE + 109) / 219 };
    let bias = ONE / 2 - if full { 0 } else { 16 * gain };
    let channel = |v: i32| (v >> 14).clamp(0, 255) as u8;
    let mut rgba = vec![0; size.checked_mul(4)?];
    for (y, (input, output)) in frame
        .y
        .chunks_exact(width)
        .zip(rgba.chunks_exact_mut(width * 4))
        .enumerate()
    {
        let start = y / 2 * stride;
        let chroma = |i: usize| {
            let u = i32::from(frame.u[start + i]) - 128;
            let v = i32::from(frame.v[start + i]) - 128;
            (rv * v + bias, bias - gu * u - gv * v, bu * u + bias)
        };
        let pixel = |luma: u8, (red, green, blue): (i32, i32, i32)| {
            let value = i32::from(luma) * gain;
            [
                channel(value + red),
                channel(value + green),
                channel(value + blue),
                255,
            ]
        };
        // Fixed-size pairs keep the odd-width tail out of the hot loop.
        let (pairs, tail) = input.as_chunks::<2>();
        let (out, last) = output.as_chunks_mut::<8>();
        for (i, (&[a, b], dst)) in pairs.iter().zip(out).enumerate() {
            let color = chroma(i);
            dst[..4].copy_from_slice(&pixel(a, color));
            dst[4..].copy_from_slice(&pixel(b, color));
        }
        if let Some(&luma) = tail.first() {
            last.copy_from_slice(&pixel(luma, chroma(pairs.len())));
        }
    }
    Some(DecodedImage {
        half: Default::default(),
        vector_ratio: None,
        svg_bytes: None,
        animation: None,
        rgba,
        w,
        h,
    })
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
    fn video_conversion_matches_full_and_limited_range_color_matrices() {
        for full in [true, false] {
            for hd in [true, false] {
                let (rv, gu, gv, bu) = if hd {
                    (1.5748, 0.1873, 0.4681, 1.8556)
                } else {
                    (1.402, 0.3441, 0.7141, 1.772)
                };
                for (u, v) in [(0, 255), (128, 128), (60, 29), (141, 187), (255, 0)] {
                    let frame = Frame {
                        width: 256,
                        height: 2,
                        y: (0..=255).cycle().take(512).collect(),
                        u: vec![u; 128],
                        v: vec![v; 128],
                        pic_order_cnt: 0,
                        chroma_format: rust_h264::decoder::ChromaFormat::Yuv420,
                        bit_depth: 8,
                    };
                    let image = rgb(frame, full, hd).unwrap();
                    let scale = if full { 1. } else { 255. / 224. };
                    let u = (f64::from(u) - 128.) * scale;
                    let v = (f64::from(v) - 128.) * scale;
                    for (i, pixel) in image.rgba.as_chunks::<4>().0.iter().enumerate() {
                        let y = (i % 256) as f64;
                        let y = if full { y } else { (y - 16.) * 255. / 219. };
                        for (actual, expected) in
                            pixel
                                .iter()
                                .zip([y + rv * v, y - gu * u - gv * v, y + bu * u])
                        {
                            assert!(actual.abs_diff(expected.round() as u8) <= 1);
                        }
                        assert_eq!(pixel[3], 255);
                    }
                }
            }
        }
    }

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
    fn webgl_video_display_rotation_preserves_pixel_order() {
        let mut image = (*decode(include_bytes!("../tests/fixtures/red-blue.mp4"), 512)
            .unwrap()
            .frames[0]
            .1)
            .clone();
        image.w = 3;
        image.h = 2;
        image.rgba = (1..=6).flat_map(|i| [i, 0, 0, 255]).collect();
        for (turns, size, expected) in [
            (0, (3, 2), [1, 2, 3, 4, 5, 6]),
            (1, (2, 3), [4, 1, 5, 2, 6, 3]),
            (2, (3, 2), [6, 5, 4, 3, 2, 1]),
            (3, (2, 3), [3, 6, 2, 5, 1, 4]),
        ] {
            let frame = orient(image.clone(), turns);
            assert_eq!((frame.w, frame.h), size);
            assert_eq!(
                frame
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| p[0])
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn webgl_incremental_video_preserves_references_and_displays_only_due_frames() {
        let bytes = include_bytes!("../tests/fixtures/red-blue.mp4");
        let mut live = decode_clip(bytes, PAGE_PIXELS, 1).unwrap().live.unwrap();
        let mut frames = vec![];
        assert!(live.advance(0., &mut frames));
        assert!(frames[0].1.rgba[0] > 245);
        assert!(!live.advance(0.1, &mut frames));
        assert!(live.running());
        assert!(live.advance(1., &mut frames));
        assert_eq!(frames.len(), 1);
        assert!(frames[0].1.rgba[2] > 245);
        assert!(!live.running());
    }

    #[test]
    fn clip_budget_includes_all_frames() {
        let bytes = include_bytes!("../tests/fixtures/red-blue.mp4");
        assert!(decode(bytes, 511).is_none());
        assert_eq!(decode(bytes, 512).unwrap().frames.len(), 2);
        assert!(decode(&bytes[..bytes.len() - 10], PAGE_PIXELS).is_none());
    }
}
