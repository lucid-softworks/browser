//! Retain the pixels above one opaque video so the window can present new
//! pictures even while the page thread is running script or rebuilding layout.
use super::*;
use paint::{Framebuffer, Rect};
use std::sync::Mutex;

type Wake = Arc<dyn Fn() + Send + Sync>;
type Latest = Arc<Mutex<Arc<DecodedImage>>>;

pub(super) struct Feed {
    id: NodeId,
    latest: Latest,
    wake: Wake,
}

impl Feed {
    pub(super) fn update(&self, frames: &PageImages) -> Option<Wake> {
        let image = frames.get(&self.id)?;
        *self.latest.lock().unwrap() = image.clone();
        Some(self.wake.clone())
    }
}

impl crate::Engine {
    /// Opt into independent video presentation on a window's repaint loop.
    pub fn set_video_waker(&mut self, wake: Wake) {
        self.video_waker = Some(wake);
    }

    /// Take the layer corresponding to the most recently painted page.
    pub fn take_video_layer(&mut self) -> Option<VideoLayer> {
        self.videos.layer.take()
    }
}

impl Videos {
    pub(crate) fn capture(&self, wake: Option<&Wake>) -> Option<Capture> {
        let wake = wake?;
        if self.presented.len() != 1 {
            return None;
        }
        let (&id, image) = self.presented.iter().next()?;
        let worker = self.worker.as_ref()?;
        let mut exchange = worker.exchange.lock().unwrap();
        let feed = exchange.feed.get_or_insert_with(|| Feed {
            id,
            latest: Arc::new(Mutex::new(image.clone())),
            wake: wake.clone(),
        });
        (feed.id == id).then(|| Capture {
            id,
            latest: feed.latest.clone(),
            image: image.clone(),
            region: None,
        })
    }
}

pub(crate) struct Capture {
    id: NodeId,
    latest: Latest,
    image: Arc<DecodedImage>,
    region: Option<(Rect, Rect)>,
}

impl Capture {
    // Called only for an opaque, axis-aligned replacement. Leave a transparent
    // rectangle at its exact paint order. Subsequent controls, rounded clips,
    // text and masks then contribute their own coverage to the retained pixels.
    pub(crate) fn reserve(&mut self, fb: &mut Framebuffer, id: NodeId, target: Rect) -> bool {
        if id != self.id || self.region.is_some() {
            return false;
        }
        let area = crate::painter::intersect_clip(
            Some(crate::painter::intersect_clip(fb.clip, target)),
            Rect {
                x: 0,
                y: 0,
                w: fb.width as i32,
                h: fb.height as i32,
            },
        );
        if area.w <= 0 || area.h <= 0 {
            return false;
        }
        fb.finish_paint();
        for y in area.y..area.y + area.h {
            let start = y as usize * fb.stride as usize + area.x as usize * 4;
            fb.pixels[start..start + area.w as usize * 4].fill(0);
        }
        self.region = Some((target, area));
        true
    }

    pub(crate) fn finish(self, fb: &mut Framebuffer) -> Option<VideoLayer> {
        let (target, area) = self.region?;
        let mut overlay = Vec::with_capacity(area.w as usize * area.h as usize * 4);
        for y in area.y..area.y + area.h {
            let start = y as usize * fb.stride as usize + area.x as usize * 4;
            overlay.extend_from_slice(&fb.pixels[start..start + area.w as usize * 4]);
        }
        let plane = Plane {
            target,
            area,
            overlay,
            stride: fb.stride as usize,
        };
        plane.compose(&mut fb.pixels, &self.image);
        Some(VideoLayer {
            plane: Arc::new(plane),
            latest: self.latest,
            shown: self.image,
        })
    }
}

struct Plane {
    target: Rect,
    area: Rect,
    overlay: Vec<u8>,
    stride: usize,
}

impl Plane {
    fn compose(&self, page: &mut [u8], image: &DecodedImage) {
        let a = self.area;
        let t = self.target;
        let columns: Vec<_> = (a.x..a.x + a.w)
            .map(|x| ((x - t.x) as u64 * image.w as u64 / t.w as u64) as usize * 4)
            .collect();
        for (y, over) in (a.y..a.y + a.h).zip(self.overlay.chunks_exact(a.w as usize * 4)) {
            let sy = ((y - t.y) as u64 * image.h as u64 / t.h as u64) as usize;
            let row = &image.rgba[sy * image.w as usize * 4..];
            let start = y as usize * self.stride + a.x as usize * 4;
            // At native width, rows without controls or masks can be
            // copied directly, including horizontally clipped video.
            if t.w == image.w as i32 && over.iter().all(|&v| v == 0) {
                let left = columns[0];
                page[start..start + over.len()].copy_from_slice(&row[left..left + over.len()]);
                continue;
            }
            for ((out, top), &x) in page[start..start + over.len()]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(over.as_chunks::<4>().0)
                .zip(&columns)
            {
                let src = &row[x..x + 4];
                match top[3] {
                    0 => out.copy_from_slice(src),
                    255 => out.copy_from_slice(top),
                    alpha => {
                        // The painter has already multiplied foreground RGB by coverage.
                        for c in 0..3 {
                            out[c] = top[c]
                                .saturating_add((src[c] as u16 * (255 - alpha) as u16 / 255) as u8);
                        }
                        out[3] = 255;
                    }
                }
            }
        }
    }
}

/// The window keeps its own cursor. It never waits for decoding or holds
/// the exchange lock while scaling, copying or submitting a frame.
#[derive(Clone)]
pub struct VideoLayer {
    plane: Arc<Plane>,
    latest: Latest,
    shown: Arc<DecodedImage>,
}

impl VideoLayer {
    /// Composite a newer picture into a copy of the corresponding page.
    pub fn refresh(&mut self, page: &[u8]) -> Option<Vec<u8>> {
        let image = self.latest.lock().unwrap().clone();
        if Arc::ptr_eq(&self.shown, &image) || (image.w, image.h) != (self.shown.w, self.shown.h) {
            return None;
        }
        let area = self.plane.area;
        if page.len() < self.plane.stride * (area.y + area.h) as usize {
            return None;
        }
        let mut pixels = page.to_vec();
        self.plane.compose(&mut pixels, &image);
        self.shown = image;
        Some(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paint::Color;

    fn picture(colors: &[[u8; 4]]) -> Arc<DecodedImage> {
        Arc::new(DecodedImage {
            half: Default::default(),
            vector_ratio: None,
            svg_bytes: None,
            animation: None,
            rgba: colors.concat(),
            w: colors.len() as u32,
            h: 1,
        })
    }

    #[test]
    fn refresh_preserves_clipping_scale_and_controls_without_repainting_the_page() {
        let red = picture(&[[255, 0, 0, 255]; 2]);
        let latest = Arc::new(Mutex::new(red.clone()));
        let id = NodeId(4);
        let mut capture = Capture {
            id,
            latest: latest.clone(),
            image: red,
            region: None,
        };
        let mut fb = Framebuffer::solid(6, 2, Color::WHITE);
        fb.clip = Some(Rect {
            x: 1,
            y: 0,
            w: 4,
            h: 1,
        });
        let target = Rect {
            x: -1,
            y: 0,
            w: 6,
            h: 2,
        };
        assert!(!capture.reserve(&mut fb, NodeId(3), target));
        assert!(capture.reserve(&mut fb, id, target));
        fb.fill_rect(
            Rect {
                x: 3,
                y: 0,
                w: 1,
                h: 1,
            },
            Color::BLACK,
        );
        fb.fill_rect(
            Rect {
                x: 4,
                y: 0,
                w: 1,
                h: 1,
            },
            Color {
                r: 0,
                g: 0,
                b: 0,
                a: 128,
            },
        );
        let mut layer = capture.finish(&mut fb).unwrap();
        assert_eq!(&fb.pixels[4..8], &[255, 0, 0, 255]);
        assert!(layer.refresh(&fb.pixels).is_none());
        *latest.lock().unwrap() = picture(&[[0, 255, 0, 255], [0, 0, 255, 255]]);
        let output = layer.refresh(&fb.pixels).unwrap();
        assert_eq!(
            output.as_chunks::<4>().0[..6],
            [
                [255; 4],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [0, 0, 0, 255],
                [0, 0, 127, 255],
                [255; 4]
            ]
        );
        assert_eq!(&output[24..], &[255; 24]);
        assert!(layer.refresh(&output).is_none());
        *latest.lock().unwrap() = picture(&[[0, 255, 0, 255]]);
        assert!(
            layer.refresh(&output).is_none(),
            "intrinsic resize needs layout"
        );
    }
}
