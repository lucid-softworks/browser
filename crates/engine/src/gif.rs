//! Bounded playback of composited GIF frames on the page's normal media tick.
use super::{DecodedImage, MAX_IMAGE_PIXELS};
use image::{codecs::gif::GifDecoder, metadata::LoopCount, AnimationDecoder, ImageDecoder};
use std::{io::Cursor, sync::Arc, time::Instant};

#[derive(Clone)]
pub(super) struct Playback {
    frames: Arc<Vec<(u64, Vec<u8>)>>,
    start: Instant,
    current: usize,
    plays: Option<u64>,
}

impl Playback {
    pub(super) fn frame_bytes(&self) -> usize {
        self.frames.iter().map(|(_, frame)| frame.len()).sum()
    }
}

pub(super) fn decode(bytes: &[u8]) -> Option<DecodedImage> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    let pixels = u64::from(w) * u64::from(h);
    if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
        return None;
    }
    // No application loop extension means play once. The decoder reports
    // both absent and explicitly infinite repeats as Infinite.
    let plays = match decoder.loop_count() {
        LoopCount::Finite(n) => Some(u64::from(n.get()) + 1),
        LoopCount::Infinite
            if bytes
                .windows(14)
                .any(|s| s == b"\x21\xff\x0bNETSCAPE2.0" || s == b"\x21\xff\x0bANIMEXTS1.0") =>
        {
            None
        }
        LoopCount::Infinite => Some(1),
    };
    let mut frames = Vec::new();
    let mut end = 0;
    // Fall back to the poster when a full cycle exceeds the decode budget.
    for frame in decoder.into_frames() {
        if !frames.is_empty()
            && (frames.len() >= 512 || pixels * (frames.len() as u64 + 1) > MAX_IMAGE_PIXELS / 8)
        {
            frames.truncate(1);
            break;
        }
        let Ok(frame) = frame else { break };
        let (n, d) = frame.delay().numer_denom_ms();
        let ms = u64::from(n / d);
        end += if ms <= 10 { 100 } else { ms };
        frames.push((end, frame.into_buffer().into_raw()));
    }
    let rgba = if frames.len() == 1 {
        frames.pop()?.1
    } else {
        frames.first()?.1.clone()
    };
    let animation = (!frames.is_empty()).then(|| Playback {
        frames: Arc::new(frames),
        start: Instant::now(),
        current: 0,
        plays,
    });
    Some(DecodedImage {
        animation,
        rgba,
        w,
        h,
    })
}

pub(super) fn advance(image: &mut Arc<DecodedImage>, now: Instant) -> bool {
    let Some(state) = &image.animation else {
        return false;
    };
    let elapsed = now.saturating_duration_since(state.start).as_millis() as u64;
    let cycle = state.frames.last().unwrap().0;
    let done = state.plays.is_some_and(|n| elapsed / cycle >= n);
    let index = if done {
        state.frames.len() - 1
    } else {
        state
            .frames
            .partition_point(|(end, _)| *end <= elapsed % cycle)
    };
    let dirty = index != state.current;
    if dirty || done {
        let image = Arc::make_mut(image);
        let state = image.animation.as_mut().unwrap();
        if dirty {
            image.rgba.copy_from_slice(&state.frames[index].1);
            state.current = index;
        }
        if done {
            image.animation = None;
        }
    }
    dirty
}

#[test]
fn animated_gif_advances_and_holds_the_last_frame_without_repeat() {
    use image::{codecs::gif::GifEncoder, Delay, Frame, Rgba, RgbaImage};
    use std::time::Duration;
    let mut bytes = vec![];
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for red in [0, 255] {
            encoder
                .encode_frame(Frame::from_parts(
                    RgbaImage::from_pixel(1, 1, Rgba([red, 0, 0, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(50, 1),
                ))
                .unwrap();
        }
    }
    let mut image = Arc::new(decode(&bytes).unwrap());
    let start = image.animation.as_ref().unwrap().start;
    assert!(!advance(&mut image, start + Duration::from_millis(49)));
    assert!(advance(&mut image, start + Duration::from_millis(50)));
    assert!(!advance(&mut image, start + Duration::from_millis(100)));
    assert_eq!(image.rgba[0], 255);
    assert!(image.animation.is_none());
}
