//! CPU rasterization in lower-left window coordinates. The canvas consumer
//! reads top-down rows, whereas readPixels starts at the bottom.
use super::{gpu::Gpu, Color, Rect};

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub position: Color,
    pub color: Color,
}

pub(super) struct Surface {
    pub gpu: Option<Box<Gpu>>,
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
    depth: Vec<f32>,
    pub viewport: Rect,
    pub scissor: Option<Rect>,
    pub depth_test: bool,
    pub clear_color: Color,
    pub clear_depth: f32,
}

fn bytes(c: Color) -> [u8; 4] {
    c.map(|f| (f.clamp(0., 1.) * 255.).round() as u8)
}

impl Surface {
    pub fn new([w, h]: [usize; 2], gpu: Option<Box<Gpu>>) -> Self {
        Self {
            size: [w, h],
            rgba: vec![0; 4 * w * h],
            depth: if gpu.is_none() {
                vec![1.; w * h]
            } else {
                Vec::new()
            },
            gpu,
            viewport: [0, 0, w as i32, h as i32],
            scissor: None,
            depth_test: false,
            clear_color: [0.; 4],
            clear_depth: 1.,
        }
    }
    pub fn resize(&mut self, size: [usize; 2]) {
        if let Some(gpu) = &mut self.gpu {
            gpu.resize(size);
        }
        self.size = size;
        let n = size[0] * size[1];
        self.rgba = vec![0; 4 * n];
        if self.gpu.is_none() {
            self.depth = vec![1.; n];
        }
    }
    pub fn sync(&mut self) -> bool {
        self.gpu
            .as_mut()
            .is_none_or(|gpu| gpu.snapshot(&mut self.rgba))
    }
    pub fn bounds(&self) -> [i32; 4] {
        let [w, h] = self.size.map(|d| d as i32);
        let [x, y, a, b] = self.scissor.unwrap_or([0, 0, w, h]);
        [
            x.max(0),
            y.max(0),
            x.saturating_add(a).min(w),
            y.saturating_add(b).min(h),
        ]
    }
    fn index(&self, x: i32, y: i32) -> usize {
        (self.size[1] - 1 - y as usize) * self.size[0] + x as usize
    }
    pub fn clear(&mut self, color: bool, depth: bool) {
        let [l, b, r, t] = self.bounds();
        if let Some(gpu) = &mut self.gpu {
            gpu.clear(
                [l, b, r, t],
                color.then_some(self.clear_color),
                depth.then_some(self.clear_depth),
            );
            return;
        }
        let c = bytes(self.clear_color);
        for y in b..t {
            for x in l..r {
                let i = self.index(x, y);
                if color {
                    self.rgba[4 * i..4 * i + 4].copy_from_slice(&c)
                }
                if depth {
                    self.depth[i] = self.clear_depth
                }
            }
        }
    }
    pub fn read(&self, [x, y, w, h]: Rect, out: &mut [u8]) {
        if w == 0 || h == 0 {
            return;
        }
        for (j, pixel) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .take(w as usize * h as usize)
            .enumerate()
        {
            let u = x.saturating_add((j % w as usize) as i32);
            let v = y.saturating_add((j / w as usize) as i32);
            if (u as usize) < self.size[0] && (v as usize) < self.size[1] {
                let i = self.index(u, v) * 4;
                pixel.copy_from_slice(&self.rgba[i..i + 4]);
            } else {
                pixel.fill(0);
            }
        }
    }

    // Clip in homogeneous space before the perspective divide. This also
    // keeps the bounding rectangle finite when input vertices cross w=0.
    pub fn draw(&mut self, vertices: [Vertex; 3], budget: &mut usize) -> bool {
        if vertices
            .iter()
            .any(|v| !v.position.iter().all(|x| x.is_finite()))
        {
            return true;
        }
        let mut polygon = vertices.to_vec();
        let mut clipped = Vec::with_capacity(10);
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let distance = |v: Vertex| v.position[3] + v.position[axis] * sign;
                let Some(mut prev) = polygon.last().copied() else {
                    return true;
                };
                for &next in &polygon {
                    let a = distance(prev);
                    let b = distance(next);
                    if (a < 0.) != (b < 0.) {
                        let t = a / (a - b);
                        let mix =
                            |p: Color, q: Color| std::array::from_fn(|i| p[i] + t * (q[i] - p[i]));
                        clipped.push(Vertex {
                            position: mix(prev.position, next.position),
                            color: mix(prev.color, next.color),
                        });
                    }
                    if b >= 0. {
                        clipped.push(next)
                    }
                    prev = next;
                }
                std::mem::swap(&mut polygon, &mut clipped);
                clipped.clear();
            }
        }
        // A clipped triangle can become a fan. Check the whole fan before
        // emitting any pixels so both backends stop at the same primitive.
        let triangles = (2..polygon.len()).map(|i| [polygon[0], polygon[i - 1], polygon[i]]);
        if polygon.len() > 3 && self.gpu.is_none() {
            let mut remaining = *budget;
            for triangle in triangles.clone() {
                if !self.raster(triangle, &mut remaining, false) {
                    return false;
                }
            }
        }
        for triangle in triangles {
            if !self.raster(triangle, budget, self.gpu.is_none()) {
                return false;
            }
        }
        true
    }

    fn raster(&mut self, mut v: [Vertex; 3], budget: &mut usize, paint: bool) -> bool {
        let [x, y, w, h] = self.viewport.map(|n| n as f32);
        for vertex in &mut v {
            let [u, t, z, q] = vertex.position;
            if q <= 0. {
                return true;
            }
            vertex.position = [
                x + (u / q + 1.) * w * 0.5,
                y + (t / q + 1.) * h * 0.5,
                (z / q + 1.) * 0.5,
                1. / q,
            ];
        }
        let edge = |a: Color, b: Color, x: f32, y: f32| {
            (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])
        };
        let [a, b, c] = v.map(|p| p.position);
        let area = edge(a, b, c[0], c[1]);
        if area == 0. || !area.is_finite() {
            return true;
        }
        if area < 0. {
            v.swap(1, 2)
        }
        let [a, b, c] = v.map(|p| p.position);
        let edges = [(b, c), (c, a), (a, b)];
        let [l, bottom, r, top] = self.bounds();
        let l = l.max(a[0].min(b[0]).min(c[0]).floor() as i32);
        let r = r.min(a[0].max(b[0]).max(c[0]).ceil() as i32);
        let bottom = bottom.max(a[1].min(b[1]).min(c[1]).floor() as i32);
        let top = top.min(a[1].max(b[1]).max(c[1]).ceil() as i32);
        if r <= l || top <= bottom {
            return true;
        }
        let Some(left) = budget.checked_sub((r - l) as usize * (top - bottom) as usize) else {
            return false;
        };
        *budget = left;
        // Charge the same clipped bounding boxes on either backend.
        if !paint {
            return true;
        }
        for y in bottom..top {
            for x in l..r {
                let e = edges.map(|(a, b)| edge(a, b, x as f32 + 0.5, y as f32 + 0.5));
                if e.iter().zip(edges).any(|(&d, (a, b))| {
                    d < 0. || d == 0. && (b[1] > a[1] || b[1] == a[1] && b[0] < a[0])
                }) {
                    continue;
                }
                let i = self.index(x, y);
                if self.depth_test {
                    let z = (a[2] * e[0] + b[2] * e[1] + c[2] * e[2]) / area.abs();
                    if z >= self.depth[i] {
                        continue;
                    }
                    self.depth[i] = z;
                }
                let weights = [a[3] * e[0], b[3] * e[1], c[3] * e[2]];
                let sum = weights.iter().sum::<f32>();
                let color = bytes(std::array::from_fn(|k| {
                    (v[0].color[k] * weights[0]
                        + v[1].color[k] * weights[1]
                        + v[2].color[k] * weights[2])
                        / sum
                }));
                self.rgba[4 * i..4 * i + 4].copy_from_slice(&color);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl_clips_to_frustum_and_depth_tests_interpolated_fragments() {
        let mut s = Surface::new([4, 4], None);
        s.depth_test = true;
        let mut budget = 1024;
        // The long edges lie outside the viewport. At window coordinates
        // (1.5, 1.5) the two varying components both equal 1.5/8.
        let vertices = [
            Vertex {
                position: [-1., -1., 0., 1.],
                color: [0., 0., 0., 1.],
            },
            Vertex {
                position: [3., -1., 0., 1.],
                color: [1., 0., 0., 1.],
            },
            Vertex {
                position: [-1., 3., 0., 1.],
                color: [0., 1., 0., 1.],
            },
        ];
        assert!(s.draw(vertices, &mut budget));
        let solid = |z| {
            vertices.map(|mut v| {
                v.position[2] = z;
                v.color = [0., 0., 1., 1.];
                v
            })
        };
        assert!(s.draw(solid(0.5), &mut budget));
        assert!(s.draw(solid(-2.), &mut budget));
        let mut pixel = [0; 4];
        s.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [48, 48, 0, 255]);
        assert!(s.draw(solid(-0.5), &mut budget));
        s.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [0, 0, 255, 255]);
    }
}
