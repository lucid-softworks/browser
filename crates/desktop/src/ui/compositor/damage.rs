//! The page texture is a two-dimensional ring indexed in document pixels.
//! Scrolling changes the sampling origin. Compare against the actual contents
//! of the ring, so jumps, skipped frames and changes inside the overlap are safe.
#[derive(Default)]
pub(super) struct Damage {
    shadow: Vec<u8>,
}

impl Damage {
    pub(super) fn update(
        &mut self,
        size: [u32; 2],
        origin: [u32; 2],
        data: &[u8],
        mut write: impl FnMut([u32; 2], [u32; 2], &[u8]),
    ) {
        let [w, h] = size.map(|v| v as usize);
        let [ox, oy] = origin.map(|v| v as usize);
        if self.shadow.is_empty() {
            self.shadow.resize(data.len(), 0);
            for (y, row) in data.chunks_exact(w * 4).enumerate() {
                let start = (y + oy) % h * w * 4;
                let dst = &mut self.shadow[start..start + w * 4];
                dst[ox * 4..].copy_from_slice(&row[..(w - ox) * 4]);
                dst[..ox * 4].copy_from_slice(&row[(w - ox) * 4..]);
            }
            write([0, 0], size, &self.shadow);
            return;
        }
        // Coalesce changed spans within short horizontal bands, limiting
        // write calls on busy pages without expanding small edits to full rows.
        for y0 in (0..h).step_by(32) {
            let (mut left, mut right, mut top, mut bottom) = (w, 0, h, 0);
            for y in y0..h.min(y0 + 32) {
                let src = ((y + h - oy) % h) * w * 4;
                let row = &data[src..src + w * 4];
                for (x, bytes) in [(ox, &row[..(w - ox) * 4]), (0, &row[(w - ox) * 4..])] {
                    let start = (y * w + x) * 4;
                    let dst = &mut self.shadow[start..start + bytes.len()];
                    if dst == bytes {
                        continue;
                    }
                    let prefix = dst.iter().zip(bytes).take_while(|(a, b)| a == b).count() / 4;
                    let suffix = dst
                        .iter()
                        .zip(bytes)
                        .rev()
                        .take_while(|(a, b)| a == b)
                        .count()
                        / 4;
                    left = left.min(x + prefix);
                    right = right.max(x + bytes.len() / 4 - suffix);
                    top = top.min(y);
                    bottom = y + 1;
                    dst.copy_from_slice(bytes);
                }
            }
            if bottom > top {
                write(
                    [left as u32, top as u32],
                    [(right - left) as u32, (bottom - top) as u32],
                    &self.shadow[(top * w + left) * 4..((bottom - 1) * w + right) * 4],
                );
            }
        }
    }
}
