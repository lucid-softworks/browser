//! Incremental playback of GIFs on the page's media tick.
use super::{DecodedImage, MAX_IMAGE_PIXELS};
use ::gif::{ColorOutput, DecodeOptions, Decoder, DisposalMethod, Repeat};
use std::{
    io::Cursor,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Reader = Decoder<Cursor<Arc<[u8]>>>;

fn reader(bytes: Arc<[u8]>) -> Option<Reader> {
    let mut options = DecodeOptions::new();
    options.set_color_output(ColorOutput::RGBA);
    options.check_frame_consistency(true);
    let mut decoder = options.read_info(Cursor::new(bytes)).ok()?;
    decoder.next_frame_info().ok()??;
    Some(decoder)
}

// Copies of the same page image share a decoder and timeline. Each snapshot
// remembers which frame it has copied, so advancing one alias never skips
// an update for another.
#[derive(Clone)]
pub(super) struct Playback {
    stream: Arc<Mutex<Stream>>,
    start: Instant,
    generation: u64,
    retained: usize,
}

impl Playback {
    pub(super) fn frame_bytes(&self) -> usize {
        self.retained
    }
}

struct Stream {
    bytes: Arc<[u8]>,
    decoder: Reader,
    repeats: Repeat,
    canvas: Vec<u8>,
    displayed: Vec<u8>,
    end: Duration,
    generation: u64,
    at_end: bool,
    done: bool,
}

impl Stream {
    // Only the next frame's header is read ahead. Decode its pixels when
    // due, compositing transparent patches over the disposed canvas.
    fn draw(&mut self) -> Option<()> {
        if self.at_end {
            if let Repeat::Finite(n) = &mut self.repeats {
                *n = n.checked_sub(1)?;
            }
            self.decoder = reader(self.bytes.clone())?;
            self.canvas.fill(0);
        }
        let frame = self.decoder.current_frame_info()?;
        let (x, y, w, h) = (
            usize::from(frame.left),
            usize::from(frame.top),
            usize::from(frame.width),
            usize::from(frame.height),
        );
        let stride = usize::from(self.decoder.width());
        if w == 0 || h == 0 || x + w > stride || y + h > usize::from(self.decoder.height()) {
            return None;
        }
        let dispose = frame.dispose;
        let delay = if frame.delay <= 1 {
            100
        } else {
            u64::from(frame.delay) * 10
        };
        let mut patch = vec![0; w * h * 4];
        self.decoder.read_into_buffer(&mut patch).ok()?;
        self.displayed.clone_from(&self.canvas);
        for (row, src) in patch.chunks_exact(w * 4).enumerate() {
            let start = ((row + y) * stride + x) * 4;
            let range = start..start + w * 4;
            let dst = &mut self.displayed[range.clone()];
            for (pixel, color) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
            {
                if color[3] != 0 {
                    *pixel = *color;
                }
            }
            match dispose {
                DisposalMethod::Previous => (),
                DisposalMethod::Background => self.canvas[range].fill(0),
                DisposalMethod::Any | DisposalMethod::Keep => {
                    self.canvas[range].copy_from_slice(dst)
                }
            }
        }
        self.end += Duration::from_millis(delay);
        self.generation += 1;
        self.at_end = !matches!(self.decoder.next_frame_info(), Ok(Some(_)));
        Some(())
    }
}

pub(super) fn decode(bytes: &[u8]) -> Option<DecodedImage> {
    let bytes: Arc<[u8]> = bytes.into();
    let decoder = reader(bytes.clone())?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    let pixels = u64::from(w) * u64::from(h);
    if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
        return None;
    }
    let mut stream = Stream {
        bytes,
        repeats: decoder.repeat(),
        decoder,
        canvas: vec![0; pixels as usize * 4],
        displayed: Vec::new(),
        end: Duration::ZERO,
        generation: 0,
        at_end: false,
        done: false,
    };
    stream.draw()?;
    if stream.at_end {
        return Some(DecodedImage {
            half: Default::default(),
            vector_ratio: None,
            svg_bytes: None,
            animation: None,
            rgba: stream.displayed,
            w,
            h,
        });
    }
    let rgba = stream.displayed.clone();
    let animation = Some(Playback {
        retained: stream.bytes.len() + stream.canvas.len() + stream.displayed.len(),
        generation: stream.generation,
        stream: Arc::new(Mutex::new(stream)),
        start: Instant::now(),
    });
    Some(DecodedImage {
        half: Default::default(),
        vector_ratio: None,
        svg_bytes: None,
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
    let elapsed = now.saturating_duration_since(state.start);
    let shared = state.stream.clone();
    let mut stream = shared.lock().unwrap();
    // Avoid decoding a long backlog on the UI thread after a tab was idle.
    if !stream.done && elapsed >= stream.end {
        let previous_end = stream.end;
        if stream.draw().is_none() {
            stream.done = true;
        } else if stream.end <= elapsed {
            stream.end = elapsed + (stream.end - previous_end);
        }
    }
    let dirty = state.generation != stream.generation;
    if dirty || stream.done {
        let image = Arc::make_mut(image);
        if dirty {
            image.rgba.copy_from_slice(&stream.displayed);
            image.animation.as_mut().unwrap().generation = stream.generation;
        }
        if stream.done {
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

#[test]
fn long_animation_loops_without_retaining_decoded_history() {
    let mut bytes = Vec::new();
    {
        let mut encoder = ::gif::Encoder::new(&mut bytes, 2, 1, &[0, 0, 0, 255, 0, 0]).unwrap();
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for i in 0..514 {
            encoder
                .write_frame(&::gif::Frame {
                    width: 1,
                    height: 1,
                    left: 1,
                    delay: 2,
                    buffer: vec![(i % 2) as u8].into(),
                    ..Default::default()
                })
                .unwrap();
        }
    }
    let mut image = Arc::new(decode(&bytes).unwrap());
    let mut other = image.clone();
    let playback = image.animation.as_ref().unwrap();
    assert_eq!(playback.frame_bytes(), bytes.len() + 16);
    let start = playback.start;
    for n in 1..=515 {
        let now = start + Duration::from_millis(n * 20);
        assert!(advance(&mut image, now));
        assert!(advance(&mut other, now));
        assert_eq!(image.rgba, other.rgba);
        assert_eq!(image.rgba[4], if n % 2 == 0 { 0 } else { 255 });
        assert_eq!(image.rgba[3], 0);
    }
}

#[test]
fn gif_disposal_transparency_and_finite_repeat() {
    use DisposalMethod::{Background, Keep, Previous};
    let mut bytes = Vec::new();
    {
        let mut encoder = ::gif::Encoder::new(
            &mut bytes,
            2,
            1,
            &[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255],
        )
        .unwrap();
        encoder.set_repeat(Repeat::Finite(1)).unwrap();
        for (left, pixels, dispose) in [
            (0, vec![1], Keep),
            (0, vec![2], Previous),
            (1, vec![3], Background),
            (0, vec![0, 2], Keep),
        ] {
            encoder
                .write_frame(&::gif::Frame {
                    width: pixels.len() as u16,
                    height: 1,
                    left,
                    delay: 5,
                    dispose,
                    transparent: Some(0),
                    buffer: pixels.into(),
                    ..Default::default()
                })
                .unwrap();
        }
    }
    let mut image = Arc::new(decode(&bytes).unwrap());
    let start = image.animation.as_ref().unwrap().start;
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let blank = [0; 4];
    for n in 0..8 {
        advance(&mut image, start + Duration::from_millis(n * 50));
        let expected = [[red, blank], [green, blank], [red, blue], [red, green]][n as usize % 4];
        assert_eq!(image.rgba, expected.concat());
    }
    assert!(!advance(&mut image, start + Duration::from_millis(400)));
    assert!(image.animation.is_none());
}
