//! S3TC and RGTC use little-endian 4×4 blocks. Preserve the compressed
//! storage and decode before the sampler applies sRGB conversion and filtering.
use super::*;
use formats::{R8_SNORM, RG8_SNORM, SRGB8};

pub(in super::super) const NAMES: [&str; 3] = [
    "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb",
    "EXT_texture_compression_rgtc",
];
const BASE: [i32; 3] = [0x83f0, 0x8c4c, 0x8dbb];
const KEYS: [[&str; 4]; 3] = [
    [
        "COMPRESSED_RGB_S3TC_DXT1_EXT",
        "COMPRESSED_RGBA_S3TC_DXT1_EXT",
        "COMPRESSED_RGBA_S3TC_DXT3_EXT",
        "COMPRESSED_RGBA_S3TC_DXT5_EXT",
    ],
    [
        "COMPRESSED_SRGB_S3TC_DXT1_EXT",
        "COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT",
        "COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT",
        "COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT",
    ],
    [
        "COMPRESSED_RED_RGTC1_EXT",
        "COMPRESSED_SIGNED_RED_RGTC1_EXT",
        "COMPRESSED_RED_GREEN_RGTC2_EXT",
        "COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT",
    ],
];

fn family(format: i32) -> Option<usize> {
    BASE.iter()
        .position(|&base| (base..base + 4).contains(&format))
}
pub(in super::super) fn decoded(format: i32) -> i32 {
    match format {
        0x83f0 => RGB8,
        0x83f1..=0x83f3 => RGBA8,
        0x8c4c => SRGB8,
        0x8c4d..=0x8c4f => SRGB8_ALPHA8,
        0x8dbb => R8,
        0x8dbc => R8_SNORM,
        0x8dbd => RG8,
        0x8dbe => RG8_SNORM,
        _ => format,
    }
}
impl State {
    pub(in super::super) fn compressed_extension(&mut self, ctx: &mut Ctx, name: &str) -> Js {
        let Some(i) = NAMES.iter().position(|s| s.eq_ignore_ascii_case(name)) else {
            return Ok(Null);
        };
        if let Some(ext) = &self.images.compressed[i] {
            return Ok(ext.clone());
        }
        let obj = object(ctx, &[])?;
        for (k, name) in KEYS[i].iter().enumerate() {
            readonly(ctx, &obj, name, Num((BASE[i] + k as i32) as f64))?;
        }
        self.images.compressed[i] = Some(obj.clone());
        Ok(obj)
    }
    pub(in super::super::super) fn compressed_formats(&self, ctx: &mut Ctx) -> Value {
        let mut list = Vec::new();
        for (i, base) in BASE.into_iter().enumerate() {
            if self.images.compressed[i].is_some() {
                list.extend((base..base + 4).map(|v| Num(v as f64)))
            }
        }
        ctx.make_array(list)
    }
}
impl Images {
    pub(super) fn compressed_format(&self, format: i32) -> bool {
        family(format).is_some_and(|i| self.compressed[i].is_some())
    }
}

// BC3 alpha and both BC4/5 channels share a palette and 16 three-bit selectors.
fn channel(block: &[u8], signed: bool) -> [f32; 16] {
    let endpoint = |v: u8| {
        if signed {
            (v as i8).max(-127) as f32 / 127.
        } else {
            v as f32 / 255.
        }
    };
    let (a, b) = (endpoint(block[0]), endpoint(block[1]));
    let indices = u64::from_le_bytes(block[..8].try_into().unwrap()) >> 16;
    std::array::from_fn(|k| {
        let i = ((indices >> (3 * k)) & 7) as usize;
        match i {
            0 => a,
            1 => b,
            6 if a <= b => {
                if signed {
                    -1.
                } else {
                    0.
                }
            }
            7 if a <= b => 1.,
            _ => {
                let n = if a > b { 7. } else { 5. };
                let t = (i - 1) as f32;
                ((n - t) * a + t * b) / n
            }
        }
    })
}
fn rgb565(word: u16) -> [u8; 4] {
    let five = |n: u16| ((n << 3) | (n >> 2)) as u8;
    let g = (word >> 5) & 63;
    [
        five(word >> 11),
        ((g << 2) | (g >> 4)) as u8,
        five(word & 31),
        255,
    ]
}
fn colors(block: &[u8], variant: i32) -> [[u8; 4]; 16] {
    let data = &block[block.len() - 8..];
    let (a, b) = (
        u16::from_le_bytes([data[0], data[1]]),
        u16::from_le_bytes([data[2], data[3]]),
    );
    let (p, q) = (rgb565(a), rgb565(b));
    let mix = |u: u16, v: u16| {
        std::array::from_fn(|i| ((p[i] as u16 * u + q[i] as u16 * v) / (u + v)) as u8)
    };
    let palette = if variant < 2 && a <= b {
        [
            p,
            q,
            mix(1, 1),
            [0, 0, 0, if variant == 0 { 255 } else { 0 }],
        ]
    } else {
        [p, q, mix(2, 1), mix(1, 2)]
    };
    let alpha = (variant == 3).then(|| channel(block, false));
    std::array::from_fn(|i| {
        let mut c = palette[((data[4 + i / 4] >> (2 * (i % 4))) & 3) as usize];
        if variant == 2 {
            c[3] = ((block[i / 2] >> (4 * (i % 2))) & 15) * 17
        }
        if let Some(values) = &alpha {
            c[3] = (values[i] * 255.).round() as u8
        }
        c
    })
}
fn block_size(format: i32) -> usize {
    if format - BASE[family(format).unwrap()] < 2 {
        8
    } else {
        16
    }
}
pub(super) fn storage_bytes(format: i32, [w, h]: [usize; 2]) -> usize {
    if family(format).is_some() {
        w.div_ceil(4) * h.div_ceil(4) * block_size(format)
    } else {
        w * h * formats::footprint(format)
    }
}
fn write(dst: &mut Surface, format: i32, [x, y]: [usize; 2], [w, _]: [usize; 2], data: &[u8]) {
    let bytes = block_size(format);
    let pitch = dst.size[0].div_ceil(4) * bytes;
    let pixels = Rc::make_mut(&mut dst.blocks);
    for (k, row) in data.chunks_exact(w.div_ceil(4) * bytes).enumerate() {
        let offset = (y / 4 + k) * pitch + x / 4 * bytes;
        pixels[offset..offset + row.len()].copy_from_slice(row);
    }
}
pub(super) fn texel(data: &[u8], format: i32, width: usize, x: usize, y: usize) -> [f32; 4] {
    let bytes = block_size(format);
    let offset = (y / 4 * width.div_ceil(4) + x / 4) * bytes;
    let block = &data[offset..offset + bytes];
    let index = y % 4 * 4 + x % 4;
    let family = family(format).unwrap();
    let variant = format - BASE[family];
    if family == 2 {
        let signed = variant % 2 == 1;
        let r = channel(block, signed)[index];
        let g = if variant >= 2 {
            channel(&block[8..], signed)[index]
        } else {
            0.
        };
        [r, g, 0., 1.]
    } else {
        colors(block, variant)[index].map(|v| v as f32 / 255.)
    }
}

impl Gl {
    pub(in super::super) fn compressed_upload(
        &mut self,
        ctx: &mut Ctx,
        op: &str,
        args: &[Value],
    ) -> Js {
        let mut n = |i| ctx.coerce_number(arg(args, i)).map(int);
        let volume = op.ends_with("3D");
        let sub = op.starts_with("compressedTexSub");
        let target = n(0)?;
        let level = n(1)?;
        let face = face(target);
        let valid_target = if volume {
            matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY)
        } else {
            target == TEXTURE_2D || face.is_some()
        };
        if !valid_target {
            return self.fail(INVALID_ENUM);
        }
        let (x, y, z) = if sub {
            (n(2)?, n(3)?, if volume { n(4)? } else { 0 })
        } else {
            (0, 0, 0)
        };
        let size = if sub { 4 + usize::from(volume) } else { 3 };
        let (w, h, d) = (
            n(size)?,
            n(size + 1)?,
            if volume { n(size + 2)? } else { 1 },
        );
        let last = size + 2 + usize::from(volume);
        let format = if sub { n(last)? } else { n(2)? };
        if !(0..=12).contains(&level)
            || [x, y, z, w, h, d].iter().any(|&v| v < 0)
            || w.max(h) > (4096 >> level)
            || d > ARRAY_LAYERS
            || !sub && (n(last)? != 0 || face.is_some() && w != h)
        {
            return self.fail(INVALID_VALUE);
        }
        let state = self.v2.as_mut().unwrap();
        let unpack = state.unpack();
        let conflict = unpack.is_some_and(|id| state.has_feedback_buffer(id));
        let imgs = &mut state.images;
        if !imgs.compressed_format(format) {
            return self.fail(INVALID_ENUM);
        }
        if target == TEXTURE_3D {
            return self.fail(INVALID_OPERATION);
        }
        let Some(i) = imgs.bound(if face.is_some() {
            TEXTURE_CUBE_MAP
        } else {
            target
        }) else {
            return self.fail(INVALID_OPERATION);
        };
        let [x, y, z, w, h, d, level] = [x, y, z, w, h, d, level].map(|v| v as usize);
        let id = Attachment::view(i, level, face.unwrap_or(0));
        if sub {
            let img = imgs.image_mut(id);
            let Some(s) = &img.storage else {
                return self.fail(INVALID_OPERATION);
            };
            if img.format != format {
                return self.fail(INVALID_OPERATION);
            }
            if x + w > s.size[0] || y + h > s.size[1] || volume && z + d > img.slices {
                return self.fail(INVALID_VALUE);
            }
            if x % 4 != 0
                || y % 4 != 0
                || w % 4 != 0 && w != s.size[0]
                || h % 4 != 0 && h != s.size[1]
            {
                return self.fail(INVALID_OPERATION);
            }
        } else if imgs.textures[i].immutable || ((w | h) << level) & 3 != 0 {
            return self.fail(INVALID_OPERATION);
        }
        let stride = storage_bytes(format, [w, h]);
        let required = stride * d;
        if required > MAX_BYTES {
            return self.fail(OUT_OF_MEMORY);
        }
        let src = arg(args, last + 1);
        let bytes = if let Some(buf) = unpack {
            if conflict || src.as_obj().is_some() || args.len() < last + 3 {
                return self.fail(INVALID_OPERATION);
            }
            if n(last + 1)? as usize != required {
                return self.fail(INVALID_VALUE);
            }
            let offset = n(last + 2)?;
            let Some(data) = self.buffers[buf]
                .bytes
                .get(offset as usize..)
                .and_then(|data| data.get(..required))
            else {
                return self.fail(INVALID_OPERATION);
            };
            data.to_vec()
        } else {
            let Some(view) = buffer_view(ctx, src, false)? else {
                return self.fail(INVALID_OPERATION);
            };
            let Some(range) = view_range(ctx, &view, &args[last + 2..])? else {
                return self.fail(INVALID_VALUE);
            };
            if range.len() != required {
                return self.fail(INVALID_VALUE);
            }
            let Some(bytes) = read_view(ctx, &view, range)? else {
                return self.fail(INVALID_OPERATION);
            };
            bytes
        };
        if !sub {
            let result = if volume {
                imgs.replace_volume(i, level, format, [w, h, d], false)
            } else {
                imgs.allocate(id, [w, h], format, false)
            };
            if let Err(code) = result {
                return self.fail(code);
            }
        }
        if stride > 0 {
            for (layer, data) in bytes.chunks_exact(stride).enumerate() {
                let dst = imgs.image_mut(Attachment::view(i, level, face.unwrap_or(z + layer)));
                write(dst.storage.as_mut().unwrap(), format, [x, y], [w, h], data);
            }
        }
        Ok(Undefined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webgl2_block_palettes_distinguish_transparency_and_independent_alpha() {
        let mut block = [0; 16];
        block[10] = 255;
        block[11] = 255;
        block[12] = 0b11_10_01_00;
        let rgb = colors(&block[8..], 0);
        assert_eq!(rgb[0], [0, 0, 0, 255]);
        assert_eq!(rgb[1], [255; 4]);
        assert_eq!(rgb[2], [127, 127, 127, 255]);
        assert_eq!(rgb[3], [0, 0, 0, 255]);
        assert_eq!(colors(&block[8..], 1)[3], [0; 4]);
        block[1] = 0xb2;
        assert_eq!(colors(&block, 2)[3], [170, 170, 170, 187]);
        block[..3].copy_from_slice(&[0, 255, 0b00_111_110]);
        let dxt5 = colors(&block, 3);
        assert_eq!(dxt5[0][3], 0);
        assert_eq!(dxt5[1][3], 255);
        block[..3].copy_from_slice(&[128, 127, 0b00_111_110]);
        assert_eq!(channel(&block, true)[..3], [-1., 1., -1.]);
        block[..3].copy_from_slice(&[127, 129, 2]);
        assert!((channel(&block, true)[0] - 5. / 7.).abs() < 1e-6);
    }
}
