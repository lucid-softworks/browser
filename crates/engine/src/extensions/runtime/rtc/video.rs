//! Keep the AV1 decoder and its YUV plane layout behind the transport boundary.
use super::*;
use rav1d::PlanarImageComponent::{U, V, Y};

pub(super) struct Decoder(rav1d::Decoder);
impl Decoder {
    pub fn new() -> ResultOf<Self> {
        let mut settings = rav1d::Settings::new();
        settings.set_n_threads(1);
        settings.set_max_frame_delay(1);
        settings.set_frame_size_limit(640 * 360);
        settings.set_apply_grain(false);
        rav1d::Decoder::with_settings(&settings)
            .map(Self)
            .map_err(|_| "AV1 decoder unavailable".into())
    }
    pub fn decode(&mut self, bytes: &[u8], timestamp: u64) -> Option<Value> {
        if bytes.is_empty() || bytes.len() > 1024 * 1024 {
            return None;
        }
        if self.0.send_data(bytes.into(), None, None, None).is_err() {
            // Drop damaged frames and pending input before the next keyframe.
            *self = Self::new().ok()?;
            return None;
        }
        let image = self.0.get_picture().ok()?;
        let (width, height) = (image.width() as usize, image.height() as usize);
        if width > 640
            || height > 360
            || image.bit_depth() != 8
            || image.pixel_layout() != rav1d::PixelLayout::I420
        {
            return None;
        }
        let (y, u, v) = (image.plane(Y), image.plane(U), image.plane(V));
        let (ys, cs) = (image.stride(Y) as usize, image.stride(U) as usize);
        let mut pixels = Vec::with_capacity(width * height * 4);
        let clamp = |n: i32| ((n + 128) >> 8).clamp(0, 255) as u8;
        for row in 0..height {
            for col in 0..width {
                let l = 298 * (i32::from(*y.get(row * ys + col)?) - 16);
                let pos = (row / 2) * cs + col / 2;
                let b = i32::from(*u.get(pos)?) - 128;
                let r = i32::from(*v.get(pos)?) - 128;
                pixels.extend([
                    clamp(l + 409 * r),
                    clamp(l - 100 * b - 208 * r),
                    clamp(l + 516 * b),
                    255,
                ]);
            }
        }
        Some(
            json!({"kind":"video","width":width,"height":height,"timestamp":timestamp,"rgba":STANDARD.encode(pixels)}),
        )
    }
}
