//! Early depth rejection for large batches of constant-color triangles.
//! A tile's maximum stored depth can only decrease under LESS. Reject
//! whole tiles before interpolation, and evaluate covered samples with the
//! same edge rule and depth arithmetic as the general rasterizer.
use super::*;

const TILE: i32 = 16;

#[derive(Clone, Copy)]
struct Edge {
    x: i64,
    y: i64,
    dx: i64,
    dy: i64,
}

impl Edge {
    fn new(a: Color, b: Color) -> Self {
        // Window coordinates are snapped to sixteenths, as are all sample
        // locations. The viewport guard keeps these products within i64.
        let x = (a[0] * 16.) as i64;
        let y = (a[1] * 16.) as i64;
        Self {
            x,
            y,
            dx: (b[0] * 16.) as i64 - x,
            dy: (b[1] * 16.) as i64 - y,
        }
    }

    fn at(self, x: i64, y: i64) -> i64 {
        self.dx * (y - self.y) - self.dy * (x - self.x)
    }

    fn excluded(self, d: i64) -> bool {
        d < 0 || d == 0 && (self.dy > 0 || self.dy == 0 && self.dx < 0)
    }
}

impl Surface {
    pub(in super::super) fn solid_triangles(
        &mut self,
        vertices: &[Vertex],
        color: Color,
        budget: &mut usize,
    ) -> Option<bool> {
        if !self.depth_test
            || !self.tests.writes_nearer_depth()
            || self.planes.bits[0] == 0
            || self.tests.stencil
            || self.tests.offset_enabled
            || self.blend.enabled
            || self.viewport.iter().any(|n| n.unsigned_abs() > 32768)
            || !vertices.iter().all(|v| {
                let [x, y, z, w] = v.position;
                w > 0. && w.is_finite() && x.abs() <= w && y.abs() <= w && z.abs() <= w
            })
        {
            return None;
        }
        if !self.covered(&Fragment::Normalized(color)) {
            return Some(true);
        }
        let [l, b, r, t] = self.bounds();
        if l >= r || b >= t {
            return Some(true);
        }
        let [sx, sy] = self.sample.map(|s| (s * 16.) as i64);
        let stride = self.size[0].div_ceil(TILE as usize);
        let mut far = vec![1f32; stride * self.size[1].div_ceil(TILE as usize)];
        // Bound the tile traversal separately from expensive shader work.
        // Charge one unit per tile and one per sixteen simple depth samples.
        let mut units = (*budget as u64) * 16;
        for tri in vertices.as_chunks::<3>().0 {
            let mut p = tri.map(|v| self.window_position(v.position));
            let area = Edge::new(p[0], p[1]).at((p[2][0] * 16.) as i64, (p[2][1] * 16.) as i64);
            if area == 0 || self.tests.culled((area < 0) ^ self.tests.clockwise) {
                continue;
            }
            if area < 0 {
                p.swap(1, 2)
            }
            let area = area.abs();
            let [a, c, d] = p;
            let edges = [Edge::new(c, d), Edge::new(d, a), Edge::new(a, c)];
            let x0 = l.max(a[0].min(c[0]).min(d[0]).floor() as i32);
            let x1 = r.min(a[0].max(c[0]).max(d[0]).ceil() as i32);
            let y0 = b.max(a[1].min(c[1]).min(d[1]).floor() as i32);
            let y1 = t.min(a[1].max(c[1]).max(d[1]).ceil() as i32);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let z = p.map(|v| v[2]);
            // Depth varies linearly in window space. Its minimum over a
            // tile occurs at the corner selected by the gradient. Allow
            // for rounding of the three products, sums and depth storage.
            let slope = |v: [i64; 3]| {
                (z[0] as f64 * v[0] as f64 + z[1] as f64 * v[1] as f64 + z[2] as f64 * v[2] as f64)
                    / area as f64
            };
            let gx = slope(edges.map(|e| -e.dy));
            let gy = slope(edges.map(|e| e.dx));
            let near = z[0].min(z[1]).min(z[2]) - 0.00002;
            let tiles = ((x1 - 1) / TILE - x0 / TILE + 1) * ((y1 - 1) / TILE - y0 / TILE + 1);
            let Some(left) = units.checked_sub(tiles as u64) else {
                return Some(false);
            };
            units = left;
            for ty in y0 / TILE..=(y1 - 1) / TILE {
                let bottom = ty * TILE;
                let top = (bottom + TILE).min(t);
                for tx in x0 / TILE..=(x1 - 1) / TILE {
                    let bound = &mut far[ty as usize * stride + tx as usize];
                    if near >= *bound {
                        continue;
                    }
                    let left = tx * TILE;
                    let right = (left + TILE).min(r);
                    let px = i64::from(if gx < 0. { right - 1 } else { left }) * 16 + sx;
                    let py = i64::from(if gy < 0. { top - 1 } else { bottom }) * 16 + sy;
                    if slope(edges.map(|e| e.at(px, py))) - 0.00002 >= f64::from(*bound) {
                        continue;
                    }
                    if edges.iter().any(|e| {
                        let x = if e.dy > 0 { left } else { right - 1 };
                        let y = if e.dx < 0 { bottom } else { top - 1 };
                        e.excluded(e.at(i64::from(x) * 16 + sx, i64::from(y) * 16 + sy))
                    }) {
                        continue;
                    }
                    let Some(rest) = units.checked_sub((TILE * TILE / 16) as u64) else {
                        return Some(false);
                    };
                    units = rest;
                    let mut maximum = 0f32;
                    for y in bottom.max(b)..top {
                        let mut e = edges.map(|edge| {
                            edge.at(i64::from(left.max(l)) * 16 + sx, i64::from(y) * 16 + sy)
                        });
                        for x in left.max(l)..right {
                            let i = y as usize * self.size[0] + x as usize;
                            if !edges[0].excluded(e[0])
                                && !edges[1].excluded(e[1])
                                && !edges[2].excluded(e[2])
                            {
                                let depth =
                                    (z[0] * e[0] as f32 + z[1] * e[1] as f32 + z[2] * e[2] as f32)
                                        / area as f32;
                                if self.planes.test([x, y], depth, false, self.tests, true) {
                                    self.passed = true;
                                    self.masked_store(self.index(x, y), color);
                                }
                            }
                            maximum = maximum.max(self.planes.depth_at(i));
                            e[0] -= edges[0].dy * 16;
                            e[1] -= edges[1].dy * 16;
                            e[2] -= edges[2].dy * 16;
                        }
                    }
                    *bound = maximum;
                }
            }
        }
        *budget = (units / 16) as usize;
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(position: Color) -> Vertex {
        Vertex {
            position,
            point_size: 1.,
            varyings: Varyings::default(),
        }
    }

    #[test]
    fn webgl2_tiled_depth_matches_per_fragment_depth_and_coverage() {
        let mut seed = 947u32;
        let mut coord = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / 8388608. - 1.
        };
        let mut vertices: Vec<_> = (0..450)
            .map(|_| vertex([coord(), coord(), coord(), 1.]))
            .collect();
        vertices.extend([
            vertex([-1., -1., -0.98, 1.]),
            vertex([1., -1., -0.98, 1.]),
            vertex([-1., 1., -0.98, 1.]),
        ]);
        let color = [0.25, 0.5, 0.75, 1.];
        for bits in [16, 24, 32] {
            let mut general = Surface::new([39, 33]);
            general.planes = Planes::new(general.size, bits, 0);
            general.scissor = Some([4, 2, 32, 29]);
            general.depth_test = true;
            general.enable_multisampling();
            for index in 0..4 {
                let dst = general.sample_mut(index);
                dst.scissor = Some([4, 2, 32, 29]);
                dst.depth_test = true;
                dst.planes = Planes::new(dst.size, bits, 0);
                let mut tiled = dst.clone();
                let mut budget = 16 << 20;
                for &tri in vertices.as_chunks::<3>().0 {
                    assert!(dst.draw(tri, &mut budget, &mut |_, pos| Some((
                        Fragment::Normalized(color),
                        pos[2]
                    ))));
                }
                assert_eq!(
                    tiled.solid_triangles(&vertices, color, &mut budget),
                    Some(true)
                );
                assert_eq!(tiled.passed, dst.passed);
                assert_eq!(tiled.rgba, dst.rgba);
                for i in 0..39 * 33 {
                    assert_eq!(
                        tiled.planes.depth_at(i),
                        dst.planes.depth_at(i),
                        "depth {bits} sample {index} pixel {i}"
                    );
                }
                tiled.blend.enabled = true;
                assert_eq!(tiled.solid_triangles(&vertices, color, &mut budget), None);
            }
        }
    }
}
