//! A draw snapshots the image levels used by each sampler. This avoids
//! borrowing texture state during writes to separate framebuffer attachments.
use super::*;
use shader::{Kind, LookupOp};
use std::rc::Rc;

struct Slice {
    blocks: Option<(i32, Rc<Vec<u8>>)>,
    rgba: Rc<Vec<u8>>,
    words: Vec<[u32; 4]>,
}
struct Level {
    size: [usize; 2],
    slices: Vec<Slice>,
}
pub(in super::super::super) struct Sampler {
    levels: Vec<Level>,
    target: i32,
    class: formats::Class,
    compare: Option<(i32, bool)>,
    srgb: bool,
    wrap: [i32; 3],
    mag: i32,
    min: i32,
    lod: [f32; 2],
}
fn sampler_type(ty: i32) -> (i32, shader::Kind) {
    let target = match ty {
        0x8b5f | 0x8dcb | 0x8dd3 => TEXTURE_3D,
        0x8b60 | 0x8dcc | 0x8dd4 | 0x8dc5 => TEXTURE_CUBE_MAP,
        0x8dc1 | 0x8dcf | 0x8dd7 | 0x8dc4 => TEXTURE_2D_ARRAY,
        _ => TEXTURE_2D,
    };
    let kind = match ty {
        0x8dca..=0x8dcf => Kind::Int,
        0x8dd2..=0x8dd7 => Kind::Uint,
        _ => Kind::Float,
    };
    (target, kind)
}

pub(in super::super::super) struct Textures(Vec<Option<Rc<Sampler>>>);
impl Textures {
    // Every filtered coordinate addresses the same texel, including at
    // mip boundaries. Fetch and comparison operations are handled separately.
    pub(in super::super::super) fn constant_2d(&self, unit: usize) -> Option<Color> {
        let sampler = self.0.get(unit)?.as_ref()?;
        let [level] = sampler.levels.as_slice() else {
            return None;
        };
        if sampler.target != TEXTURE_2D || sampler.compare.is_some() || level.size != [1, 1] {
            return None;
        }
        match sampler.texel(level, 0, 0, 0) {
            Fragment::Normalized(color) => Some(color),
            Fragment::Integer(_) => None,
        }
    }
    pub(in super::super::super) fn lookup(
        &self,
        unit: usize,
        op: LookupOp,
        coord: Color,
        lod: f32,
        ty: i32,
    ) -> Fragment {
        let Some(Some(sampler)) = self.0.get(unit) else {
            return if matches!(op, LookupOp::Size) {
                Fragment::Integer([0; 4])
            } else if sampler_type(ty).1 == Kind::Float {
                Fragment::Normalized([0., 0., 0., 1.])
            } else {
                Fragment::Integer([0, 0, 0, 1])
            };
        };
        sampler.lookup(op, coord, lod)
    }
}
impl Gl {
    pub(in super::super::super) fn textures(&self, p: &shader::Program) -> Result<Textures, i32> {
        let types = p.sampler_types().map_err(|_| INVALID_OPERATION)?;
        let mut units = vec![None; shader::COMBINED_UNITS];
        let mut cache = std::collections::HashMap::new();
        let mut budget = MAX_BYTES;
        for (unit, ty) in types.into_iter().enumerate() {
            let Some(gl_type) = ty else { continue };
            let imgs = &self.v2.as_ref().ok_or(INVALID_OPERATION)?.images;
            let (target, kind) = sampler_type(gl_type);
            let Some(i) = (if target == TEXTURE_2D {
                if unit == imgs.active {
                    imgs.texture
                } else {
                    imgs.units[unit]
                }
            } else {
                imgs.other_units[unit][binding_slot(target).unwrap()]
            }) else {
                continue;
            };
            let key = (i, imgs.bound_samplers[unit]);
            let image = &imgs.textures[i];
            let base = image.params.get(&TEXTURE_BASE_LEVEL).copied().unwrap_or(0) as usize;
            let base = if image.immutable {
                base.min(image.level_count.saturating_sub(1))
            } else {
                base
            };
            if base > image.levels.len() {
                continue;
            }
            let Some(surface) = &image.level(base).storage else {
                continue;
            };
            let expected = match surface.class {
                formats::Class::Signed => Kind::Int,
                formats::Class::Unsigned => Kind::Uint,
                _ => Kind::Float,
            };
            let params =
                imgs.bound_samplers[unit].map_or(&image.params, |id| &imgs.samplers[id].params);
            let compare = !surface.planes.depth.is_empty()
                && params.get(&TEXTURE_COMPARE_MODE) == Some(&COMPARE_REF_TO_TEXTURE);
            if kind != expected || matches!(gl_type, 0x8b62 | 0x8dc4 | 0x8dc5) != compare {
                return Err(INVALID_OPERATION);
            }
            if let Some(s) = cache.get(&key) {
                units[unit] = Some(Rc::clone(s));
                continue;
            }
            // Incomplete samplers return a fallback value without reading the
            // attached image. A feedback loop requires a complete sampler,
            // independently of the framebuffer's draw buffer selection.
            let mut remaining = budget;
            if let Some(sampler) = Sampler::new(imgs, i, unit, target, base, &mut remaining)? {
                let last = if matches!(sampler.min, NEAREST | LINEAR) {
                    base
                } else {
                    base + sampler.levels.len() - 1
                };
                if imgs.draw.is_some_and(|f| {
                    imgs.frames[f]
                        .attachments
                        .iter()
                        .flatten()
                        .any(|a|matches!(*a,Attachment::Texture(id,k)|Attachment::Layer(id,k,_) if id==i && (base..=last).contains(&k)))
                }) {
                    return Err(INVALID_OPERATION);
                }
                budget = remaining;
                let s = Rc::new(sampler);
                cache.insert(key, s.clone());
                units[unit] = Some(s);
            }
        }
        Ok(Textures(units))
    }
}
impl Sampler {
    fn new(
        imgs: &Images,
        i: usize,
        unit: usize,
        target: i32,
        base: usize,
        budget: &mut usize,
    ) -> Result<Option<Self>, i32> {
        let image = &imgs.textures[i];
        let first = image.level(base);
        let surface = first.storage.as_ref().unwrap();
        let (params, lod) = imgs.bound_samplers[unit].map_or((&image.params, image.lod), |id| {
            let s = &imgs.samplers[id];
            (&s.params, s.lod)
        });
        let wrap = [TEXTURE_WRAP_S, TEXTURE_WRAP_T, TEXTURE_WRAP_R]
            .map(|k| params.get(&k).copied().unwrap_or(REPEAT));
        let mag = params.get(&TEXTURE_MAG_FILTER).copied().unwrap_or(LINEAR);
        let min = params
            .get(&TEXTURE_MIN_FILTER)
            .copied()
            .unwrap_or(NEAREST_MIPMAP_LINEAR);
        let lod = [lod[0].unwrap_or(-1000.), lod[1].unwrap_or(1000.)];
        let depth = !surface.planes.depth.is_empty();
        let compare = (depth && params.get(&TEXTURE_COMPARE_MODE) == Some(&COMPARE_REF_TO_TEXTURE))
            .then(|| {
                (
                    params.get(&TEXTURE_COMPARE_FUNC).copied().unwrap_or(LEQUAL),
                    !matches!(first.format, DEPTH_COMPONENT32F | DEPTH32F_STENCIL8),
                )
            });
        if compare.is_none()
            && (depth
                || surface.class.integer()
                || surface.class == formats::Class::Float && surface.bits[0] == 32)
            && (mag != NEAREST || !matches!(min, NEAREST | NEAREST_MIPMAP_NEAREST))
        {
            return Ok(None);
        }
        let mut size = surface.size;
        if size.contains(&0) {
            return Ok(None);
        }
        let mut depth = match target {
            TEXTURE_CUBE_MAP => 6,
            TEXTURE_3D | TEXTURE_2D_ARRAY => first.slices,
            _ => 1,
        };
        if depth == 0 {
            return Ok(None);
        }
        let mut last = image
            .params
            .get(&TEXTURE_MAX_LEVEL)
            .copied()
            .unwrap_or(1000) as usize;
        if image.immutable {
            last = last.max(base).min(image.level_count.saturating_sub(1))
        }
        if last < base {
            return Ok(None);
        }
        let mip = !matches!(min, NEAREST | LINEAR);
        let mut levels = Vec::new();
        for k in base..=last {
            let required = k == base || mip;
            if k > image.levels.len() {
                if required {
                    return Ok(None);
                }
                break;
            }
            let level = image.level(k);
            if matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) && level.slices != depth {
                if required {
                    return Ok(None);
                }
                break;
            }
            let mut slices = Vec::with_capacity(depth);
            for layer in 0..depth {
                let Some(img) = (if layer == 0 {
                    Some(level)
                } else {
                    image.layers.get(&(k, layer))
                }) else {
                    break;
                };
                let Some(s) = &img.storage else { break };
                if s.size != size || !formats::same_format(img.format, first.format) {
                    break;
                }
                // The RGBA plane is shared with the image. Only wide and
                // depth samples need a new four-word buffer for this draw.
                let copied = s.words.len().max(s.planes.depth.len()) * 16;
                *budget = budget.checked_sub(copied).ok_or(OUT_OF_MEMORY)?;
                let rgba = if !s.planes.depth.is_empty() {
                    Rc::default()
                } else {
                    s.rgba.clone()
                };
                let words = if s.planes.depth.is_empty() {
                    s.words.clone()
                } else {
                    // Depth storage has a lower-left origin, unlike the color plane.
                    s.planes
                        .depth
                        .chunks_exact(size[0])
                        .rev()
                        .flatten()
                        .map(|d| [d.to_bits(), 0, 0, 1f32.to_bits()])
                        .collect()
                };
                slices.push(Slice {
                    blocks: (!s.blocks.is_empty()).then(|| (img.format, s.blocks.clone())),
                    rgba,
                    words,
                });
            }
            if slices.len() != depth {
                if required {
                    return Ok(None);
                }
                break;
            }
            levels.push(Level { size, slices });
            if size == [1, 1] && (target != TEXTURE_3D || depth == 1) {
                break;
            }
            size = size.map(|d| (d / 2).max(1));
            if target == TEXTURE_3D {
                depth = (depth / 2).max(1)
            }
        }
        Ok(Some(Self {
            levels,
            target,
            class: surface.class,
            compare,
            srgb: surface.srgb,
            wrap,
            mag,
            min,
            lod,
        }))
    }
    fn lookup(&self, op: LookupOp, coord: Color, lod: f32) -> Fragment {
        if matches!(op, LookupOp::Size | LookupOp::Fetch(_)) {
            let Some(level) = self.levels.get(lod as i32 as usize) else {
                return Fragment::Integer([0; 4]);
            };
            let [w, h] = level.size;
            if matches!(op, LookupOp::Size) {
                return Fragment::Integer([w as u32, h as u32, level.slices.len() as u32, 0]);
            }
            let LookupOp::Fetch(offset) = op else {
                unreachable!()
            };
            let [x, y, z] =
                std::array::from_fn(|i| (coord[i] as i32).saturating_add(offset[i]) as usize);
            if x >= w || y >= h || z >= level.slices.len() {
                return if self.class.integer() {
                    Fragment::Integer([0; 4])
                } else {
                    Fragment::Normalized([0.; 4])
                };
            }
            return self.texel(level, x, y, z);
        }
        let offset;
        let lod = if let LookupOp::Implicit(neighbors, delta) = op {
            offset = delta;
            let base = &self.levels[0];
            let [w, h] = base.size;
            let rho = neighbors.map(|v| {
                if self.target == TEXTURE_CUBE_MAP {
                    return cube_footprint(coord, v, w);
                }
                let dx = (v[0] - coord[0]) * w as f32;
                let dy = (v[1] - coord[1]) * h as f32;
                let dz = if self.target == TEXTURE_3D {
                    (v[2] - coord[2]) * base.slices.len() as f32
                } else {
                    0.
                };
                dx * dx + dy * dy + dz * dz
            });
            0.5 * rho[0].max(rho[1]).log2() + lod.clamp(-MAX_LOD_BIAS, MAX_LOD_BIAS)
        } else {
            let LookupOp::Sample(delta) = op else {
                unreachable!()
            };
            offset = delta;
            lod
        };
        let lambda = lod.max(self.lod[0]).min(self.lod[1]);
        let mode = if lambda <= 0. { self.mag } else { self.min };
        let linear = matches!(mode, LINEAR | LINEAR_MIPMAP_NEAREST | LINEAR_MIPMAP_LINEAR);
        let l = if matches!(mode, NEAREST | LINEAR) {
            0.
        } else {
            lambda.clamp(0., (self.levels.len() - 1) as f32)
        };
        if matches!(mode, NEAREST_MIPMAP_LINEAR | LINEAR_MIPMAP_LINEAR) {
            let a = self.sample(&self.levels[l.floor() as usize], coord, linear, offset);
            let b = self.sample(&self.levels[l.ceil() as usize], coord, linear, offset);
            return mix(a, b, l.fract());
        }
        self.sample(&self.levels[l.round() as usize], coord, linear, offset)
    }
    fn texel(&self, level: &Level, x: usize, y: usize, z: usize) -> Fragment {
        let [w, h] = level.size;
        let i = (h - 1 - y) * w + x;
        let slice = &level.slices[z];
        if self.class.integer() {
            return Fragment::Integer(if slice.words.is_empty() {
                self.class.expand_bytes(&slice.rgba, i)
            } else {
                slice.words[i]
            });
        }
        let decoded = slice
            .blocks
            .as_ref()
            .map(|(format, data)| compressed::texel(data, *format, w, x, y));
        Fragment::Normalized(std::array::from_fn(|k| {
            let v = if let Some(color) = decoded {
                color[k]
            } else if slice.words.is_empty() {
                slice.rgba[i * 4 + k] as f32 / 255.
            } else {
                f32::from_bits(slice.words[i][k])
            };
            if self.srgb && k < 3 {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            } else {
                v
            }
        }))
    }
    fn sample(&self, level: &Level, coord: Color, linear: bool, offset: [i32; 3]) -> Fragment {
        let [w, h] = level.size;
        let d = level.slices.len();
        let [u, v, z, _] = coord;
        let (s, t, l) = match self.target {
            TEXTURE_CUBE_MAP => cube(u, v, z),
            TEXTURE_2D_ARRAY => (u, v, z.round().clamp(0., (d - 1) as f32)),
            TEXTURE_3D => (u, v, z * d as f32),
            _ => (u, v, 0.),
        };
        let index = |v: f32, n: usize, wrap: i32| {
            let n = n as i32;
            let k = v.floor() as i32;
            match wrap {
                REPEAT => k.rem_euclid(n) as usize,
                MIRRORED_REPEAT => {
                    let j = k.rem_euclid(n * 2);
                    j.min(n * 2 - 1 - j) as usize
                }
                _ => k.clamp(0, n - 1) as usize,
            }
        };
        let [a, b, c] = if self.target == TEXTURE_CUBE_MAP {
            [CLAMP_TO_EDGE; 3]
        } else {
            self.wrap
        };
        let (x, y, l) = (
            s * w as f32 + offset[0] as f32,
            t * h as f32 + offset[1] as f32,
            l + offset[2] as f32,
        );
        let fetch_face = |x, y, z| {
            let texel = self.texel(level, index(x, w, a), index(y, h, b), index(z, d, c));
            // Percentage-closer filtering compares each neighboring depth
            // separately before interpolating the comparison results.
            if let (Some((func, fixed)), Fragment::Normalized(depth)) = (self.compare, texel) {
                let reference = coord[if self.target == TEXTURE_2D { 2 } else { 3 }];
                let reference = if fixed {
                    reference.clamp(0., 1.)
                } else {
                    reference
                };
                let pass = tests_and_masks::compare(func, reference, depth[0]);
                Fragment::Normalized([f32::from(pass), 0., 0., 1.])
            } else {
                texel
            }
        };
        let fetch = |x: f32, y: f32, z: f32| {
            if self.target != TEXTURE_CUBE_MAP || !linear {
                return fetch_face(x, y, z);
            }
            let x = x.floor();
            let y = y.floor();
            let edge_x = !(0.0..w as f32).contains(&x);
            let edge_y = !(0.0..h as f32).contains(&y);
            if !edge_x && !edge_y {
                return fetch_face(x, y, z);
            }
            let neighbor = |i: f32, j: f32| {
                let (u, v, face) = cube_neighbor(z as usize, i, j, w);
                fetch_face(u * w as f32, v * h as f32, face)
            };
            if edge_x && edge_y {
                // A cube corner is shared by three texels. Average their
                // comparison results for shadow maps, or colors otherwise.
                let a = neighbor(x, y.clamp(0., (h - 1) as f32));
                let b = neighbor(x.clamp(0., (w - 1) as f32), y);
                mix(mix(a, b, 0.5), fetch_face(x, y, z), 1. / 3.)
            } else {
                neighbor(x, y)
            }
        };
        if !linear {
            return fetch(x, y, l);
        }
        let (x, y) = (x - 0.5, y - 0.5);
        let row = |y, z| mix(fetch(x, y, z), fetch(x + 1., y, z), x - x.floor());
        let plane = |z| mix(row(y, z), row(y + 1., z), y - y.floor());
        if self.target == TEXTURE_3D {
            let z = l - 0.5;
            mix(plane(z), plane(z + 1.), z - z.floor())
        } else {
            plane(l)
        }
    }
}
fn mix(a: Fragment, b: Fragment, t: f32) -> Fragment {
    match (a, b) {
        (Fragment::Normalized(a), Fragment::Normalized(b)) => {
            Fragment::Normalized(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t))
        }
        (a, _) => a,
    }
}
// Differentiate the face projection at the original direction. A helper
// across an edge must not introduce a discontinuity in the selected LOD.
fn cube_footprint(p: Color, q: Color, size: usize) -> f32 {
    let axis = cube(p[0], p[1], p[2]).2 as usize / 2;
    let major = p[axis];
    if major == 0. {
        return 0.;
    }
    let scale = 0.5 * size as f32 / major.abs();
    let change = (q[axis] - major) / major;
    let derivative = |i: usize| ((q[i] - p[i]) - p[i] * change) * scale;
    let a = derivative((axis + 1) % 3);
    let b = derivative((axis + 2) % 3);
    a * a + b * b
}

// Convert an out-of-face texel center back into a direction, then project
// it onto its neighboring face with the correct edge orientation.
fn cube_neighbor(face: usize, x: f32, y: f32, size: usize) -> (f32, f32, f32) {
    let uv = |n: f32| (n + 0.5) * 2. / size as f32 - 1.;
    let (s, t) = (uv(x), uv(y));
    match face {
        0 => cube(1., -t, -s),
        1 => cube(-1., -t, s),
        2 => cube(s, 1., t),
        3 => cube(s, -1., -t),
        4 => cube(s, -t, 1.),
        _ => cube(-s, -t, -1.),
    }
}

fn cube(x: f32, y: f32, z: f32) -> (f32, f32, f32) {
    if x == 0. && y == 0. && z == 0. {
        return (0.5, 0.5, 0.);
    }
    let (a, b, c) = (x.abs(), y.abs(), z.abs());
    let (s, t, major, face) = if a >= b && a >= c {
        if x >= 0. {
            (-z, -y, a, 0.)
        } else {
            (z, -y, a, 1.)
        }
    } else if b >= c {
        if y >= 0. {
            (x, z, b, 2.)
        } else {
            (x, -z, b, 3.)
        }
    } else if z >= 0. {
        (x, -y, c, 4.)
    } else {
        (-x, -y, c, 5.)
    };
    ((s / major + 1.) * 0.5, (t / major + 1.) * 0.5, face)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webgl2_cube_lod_is_continuous_across_face_boundaries() {
        let center = [1., 0., 0.99, 0.];
        let rho = cube_footprint(center, [1., 0., 1.01, 0.], 100);
        assert!((rho - 1.).abs() < 1e-5);
        assert_eq!(cube_footprint(center, [2., 0., 1.98, 0.], 100), 0.);
        let (u, v, face) = cube_neighbor(0, -1., 0., 4);
        assert_eq!(face, 4.);
        assert!(u > 0.75 && v < 0.25);
    }
    #[test]
    fn webgl2_linear_cube_lookup_blends_adjacent_faces() {
        let level = Level {
            size: [1, 1],
            slices: (0..6)
                .map(|face| Slice {
                    blocks: None,
                    rgba: Rc::new(vec![if face == 4 { 255 } else { 0 }, 0, 0, 255]),
                    words: Vec::new(),
                })
                .collect(),
        };
        let sampler = Sampler {
            levels: vec![level],
            target: TEXTURE_CUBE_MAP,
            class: Default::default(),
            compare: None,
            srgb: false,
            wrap: [REPEAT; 3],
            mag: LINEAR,
            min: LINEAR,
            lod: [-1000., 1000.],
        };
        let color = sampler.lookup(LookupOp::Sample([0; 3]), [1., 0., 1., 0.], 0.);
        assert!(matches!(color, Fragment::Normalized([0.5, 0., 0., 1.])));
    }
}
