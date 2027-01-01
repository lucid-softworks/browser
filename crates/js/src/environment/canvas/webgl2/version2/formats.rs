//! WebGL 2 color image formats, transfer types and native component storage.
//! Keep exact integer data outside the normalized RGBA8 canvas representation.
use super::*;
use bindings::{FLOAT, UNSIGNED_INT, UNSIGNED_SHORT};
use half::f16;

pub(in super::super) fn half_attribute(bytes: [u8; 2]) -> f64 {
    f16::from_bits(u16::from_ne_bytes(bytes)).to_f64()
}

const LUMINANCE: i32 = 0x1909;
const LUMINANCE_ALPHA: i32 = 0x190A;
const RGB10_A2: i32 = 0x8059;
pub(super) const SRGB8: i32 = 0x8C41;
const RGBA32F: i32 = 0x8814;
const RGB32F: i32 = 0x8815;
pub(in super::super) const RGBA16F: i32 = 0x881A;
const RGB16F: i32 = 0x881B;
const R11F_G11F_B10F: i32 = 0x8C3A;
const RGB9_E5: i32 = 0x8C3D;
const RGBA32UI: i32 = 0x8D70;
const RGB32UI: i32 = 0x8D71;
const RGBA16UI: i32 = 0x8D76;
const RGB16UI: i32 = 0x8D77;
const RGBA8UI: i32 = 0x8D7C;
const RGB8UI: i32 = 0x8D7D;
const RGBA32I: i32 = 0x8D82;
const RGB32I: i32 = 0x8D83;
const RGBA16I: i32 = 0x8D88;
const RGB16I: i32 = 0x8D89;
const RGBA8I: i32 = 0x8D8E;
const RGB8I: i32 = 0x8D8F;
const R16F: i32 = 0x822D;
const R32F: i32 = 0x822E;
const RG16F: i32 = 0x822F;
const RG32F: i32 = 0x8230;
const R8I: i32 = 0x8231;
const R8UI: i32 = 0x8232;
const R16I: i32 = 0x8233;
const R16UI: i32 = 0x8234;
const R32I: i32 = 0x8235;
const R32UI: i32 = 0x8236;
const RG8I: i32 = 0x8237;
const RG8UI: i32 = 0x8238;
const RG16I: i32 = 0x8239;
const RG16UI: i32 = 0x823A;
const RG32I: i32 = 0x823B;
const RG32UI: i32 = 0x823C;
pub(super) const R8_SNORM: i32 = 0x8F94;
pub(super) const RG8_SNORM: i32 = 0x8F95;
const RGB8_SNORM: i32 = 0x8F96;
const RGBA8_SNORM: i32 = 0x8F97;
const RGB10_A2UI: i32 = 0x906F;
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(in super::super) enum Class {
    #[default]
    Unorm,
    Snorm,
    Float,
    Signed,
    Unsigned,
}
use Class::*;
impl Class {
    pub(in super::super) fn expand_bytes(self, rgba: &[u8], index: usize) -> [u32; 4] {
        std::array::from_fn(|k| {
            let byte = rgba[4 * index + k];
            if self == Signed {
                byte as i8 as i32 as u32
            } else {
                u32::from(byte)
            }
        })
    }
    pub(in super::super) fn integer(self) -> bool {
        matches!(self, Signed | Unsigned)
    }
    pub(in super::super) fn read_type(self) -> i32 {
        match self {
            Signed => INT,
            Unsigned => UNSIGNED_INT,
            Float => FLOAT,
            _ => UNSIGNED_BYTE,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub(super) base: i32,
    pub(super) class: Class,
    pub(super) bits: [u8; 4],
    pub(super) components: usize,
}
impl Format {
    pub(super) fn renderable(self) -> bool {
        match self.class {
            Unorm => !matches!(self.base, LUMINANCE | LUMINANCE_ALPHA | ALPHA),
            Signed | Unsigned => self.components != 3,
            _ => false,
        }
    }
    pub(super) fn wide(self) -> bool {
        !(self.class == Unorm || self.class.integer()) || self.bits[0] > 8
    }
}
pub(super) fn describe(id: i32) -> Option<Format> {
    let (base, class, width) = match id {
        R8 => (RED, Unorm, 8),
        RG8 => (RG, Unorm, 8),
        RGB | RGB8 | RGB565 | SRGB8 => (RGB, Unorm, 8),
        RGBA | RGBA8 | RGBA4 | RGB5_A1 | RGB10_A2 | SRGB8_ALPHA8 => (RGBA, Unorm, 8),
        LUMINANCE | LUMINANCE_ALPHA | ALPHA => (id, Unorm, 8),
        R8_SNORM => (RED, Snorm, 8),
        RG8_SNORM => (RG, Snorm, 8),
        RGB8_SNORM => (RGB, Snorm, 8),
        RGBA8_SNORM => (RGBA, Snorm, 8),
        R16F => (RED, Float, 16),
        R32F => (RED, Float, 32),
        RG16F => (RG, Float, 16),
        RG32F => (RG, Float, 32),
        RGB16F | R11F_G11F_B10F | RGB9_E5 => (RGB, Float, 16),
        RGB32F => (RGB, Float, 32),
        RGBA16F => (RGBA, Float, 16),
        RGBA32F => (RGBA, Float, 32),
        R8I => (RED_INTEGER, Signed, 8),
        R16I => (RED_INTEGER, Signed, 16),
        R32I => (RED_INTEGER, Signed, 32),
        RG8I => (RG_INTEGER, Signed, 8),
        RG16I => (RG_INTEGER, Signed, 16),
        RG32I => (RG_INTEGER, Signed, 32),
        RGB8I => (RGB_INTEGER, Signed, 8),
        RGB16I => (RGB_INTEGER, Signed, 16),
        RGB32I => (RGB_INTEGER, Signed, 32),
        RGBA8I => (RGBA_INTEGER, Signed, 8),
        RGBA16I => (RGBA_INTEGER, Signed, 16),
        RGBA32I => (RGBA_INTEGER, Signed, 32),
        R8UI => (RED_INTEGER, Unsigned, 8),
        R16UI => (RED_INTEGER, Unsigned, 16),
        R32UI => (RED_INTEGER, Unsigned, 32),
        RG8UI => (RG_INTEGER, Unsigned, 8),
        RG16UI => (RG_INTEGER, Unsigned, 16),
        RG32UI => (RG_INTEGER, Unsigned, 32),
        RGB8UI => (RGB_INTEGER, Unsigned, 8),
        RGB16UI => (RGB_INTEGER, Unsigned, 16),
        RGB32UI => (RGB_INTEGER, Unsigned, 32),
        RGBA8UI | RGB10_A2UI => (RGBA_INTEGER, Unsigned, 8),
        RGBA16UI => (RGBA_INTEGER, Unsigned, 16),
        RGBA32UI => (RGBA_INTEGER, Unsigned, 32),
        _ => return None,
    };
    let components = match base {
        RED | RED_INTEGER | LUMINANCE | ALPHA => 1,
        RG | RG_INTEGER | LUMINANCE_ALPHA => 2,
        RGB | RGB_INTEGER => 3,
        _ => 4,
    };
    let bits = match id {
        RGB565 => [5, 6, 5, 0],
        RGBA4 => [4; 4],
        RGB5_A1 => [5, 5, 5, 1],
        RGB10_A2 | RGB10_A2UI => [10, 10, 10, 2],
        R11F_G11F_B10F => [11, 11, 10, 0],
        RGB9_E5 => [9, 9, 9, 0],
        _ => std::array::from_fn(|k| if k < components { width } else { 0 }),
    };
    Some(Format {
        base,
        class,
        bits,
        components,
    })
}
pub(super) fn sized(id: i32) -> bool {
    !matches!(id, ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA) && describe(id).is_some()
}
pub(super) fn srgb(id: i32) -> bool {
    matches!(id, SRGB8 | SRGB8_ALPHA8)
}
pub(super) fn float_renderable(id: i32) -> bool {
    matches!(
        id,
        R16F | RG16F | RGBA16F | R32F | RG32F | RGBA32F | R11F_G11F_B10F
    )
}
pub(super) fn renderable(id: i32) -> bool {
    id != SRGB8 && describe(id).is_some_and(Format::renderable)
}
pub(super) fn footprint(id: i32) -> usize {
    if describe(id).is_some_and(Format::wide) {
        20
    } else {
        4
    }
}
pub(super) fn storage(id: i32, ty: i32) -> i32 {
    match (id, ty) {
        (RGBA, UNSIGNED_SHORT_4_4_4_4) => RGBA4,
        (RGBA, UNSIGNED_SHORT_5_5_5_1) => RGB5_A1,
        (RGB, UNSIGNED_SHORT_5_6_5) => RGB565,
        _ => id,
    }
}

// Mipmap completeness compares effective internal formats. Keep the original
// unsized enums for upload validation. Packed types are resolved by storage().
pub(super) fn same_format(a: i32, b: i32) -> bool {
    let effective = |format| match format {
        RGBA => RGBA8,
        RGB => RGB8,
        _ => format,
    };
    effective(a) == effective(b)
}

// ES 3.0 §3.8.5 selects an effective format for an unsized copy. Match
// packed components exactly where possible, otherwise prefer the nearest
// format with at least as many bits in each retained component.
pub(super) fn copy_storage(format: i32, bits: [u8; 4]) -> i32 {
    match (format, bits) {
        (RGB, [r, g, b, _]) if r <= 5 && g <= 6 && b <= 5 => RGB565,
        (RGBA, [4, 4, 4, 4]) => RGBA4,
        (RGBA, [5, 5, 5, 1]) => RGB5_A1,
        _ => format,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Transfer {
    pub(super) kind: u8,
    pub(super) width: usize,
    pub(super) bytes: usize,
    ty: i32,
    base: i32,
}
impl Transfer {
    pub(super) fn new(id: i32, base: i32, ty: i32) -> Result<Self, i32> {
        let (kind, width, packed) = match ty {
            BYTE => (0, 1, false),
            UNSIGNED_BYTE => (1, 1, false),
            SHORT => (3, 2, false),
            UNSIGNED_SHORT | HALF_FLOAT => (4, 2, false),
            INT => (5, 4, false),
            UNSIGNED_INT => (6, 4, false),
            FLOAT => (7, 4, false),
            UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | UNSIGNED_SHORT_5_6_5 => (4, 2, true),
            UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
            | UNSIGNED_INT_5_9_9_9_REV
            | UNSIGNED_INT_24_8 => (6, 4, true),
            FLOAT_32_UNSIGNED_INT_24_8_REV => (6, 8, true),
            _ => return Err(INVALID_ENUM),
        };
        if !matches!(
            base,
            RED | RG
                | RGB
                | RGBA
                | RED_INTEGER
                | RG_INTEGER
                | RGB_INTEGER
                | RGBA_INTEGER
                | ALPHA
                | LUMINANCE
                | LUMINANCE_ALPHA
                | DEPTH_COMPONENT
                | DEPTH_STENCIL
        ) {
            return Err(INVALID_ENUM);
        }
        let components = if let Some(info) = describe(id) {
            let valid = match id {
                RGB10_A2 | RGB10_A2UI => ty == UNSIGNED_INT_2_10_10_10_REV,
                RGB5_A1 => matches!(
                    ty,
                    UNSIGNED_BYTE | UNSIGNED_SHORT_5_5_5_1 | UNSIGNED_INT_2_10_10_10_REV
                ),
                RGBA4 => matches!(ty, UNSIGNED_BYTE | UNSIGNED_SHORT_4_4_4_4),
                RGB565 | RGB => matches!(ty, UNSIGNED_BYTE | UNSIGNED_SHORT_5_6_5),
                RGBA => matches!(
                    ty,
                    UNSIGNED_BYTE | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1
                ),
                R11F_G11F_B10F => matches!(ty, HALF_FLOAT | FLOAT | UNSIGNED_INT_10F_11F_11F_REV),
                RGB9_E5 => matches!(ty, HALF_FLOAT | FLOAT | UNSIGNED_INT_5_9_9_9_REV),
                _ => match info.class {
                    Unorm => ty == UNSIGNED_BYTE,
                    Snorm => ty == BYTE,
                    Float => ty == FLOAT || ty == HALF_FLOAT && info.bits[0] == 16,
                    Signed => {
                        matches!(ty, BYTE | SHORT | INT) && width * 8 == info.bits[0] as usize
                    }
                    Unsigned => {
                        matches!(ty, UNSIGNED_BYTE | UNSIGNED_SHORT | UNSIGNED_INT)
                            && width * 8 == info.bits[0] as usize
                    }
                },
            };
            if !valid || base != info.base {
                return Err(INVALID_OPERATION);
            }
            info.components
        } else {
            if !matches!(
                (id, base, ty),
                (
                    DEPTH_COMPONENT16,
                    DEPTH_COMPONENT,
                    UNSIGNED_SHORT | UNSIGNED_INT
                ) | (DEPTH_COMPONENT24, DEPTH_COMPONENT, UNSIGNED_INT)
                    | (DEPTH_COMPONENT32F, DEPTH_COMPONENT, FLOAT)
                    | (DEPTH24_STENCIL8, DEPTH_STENCIL, UNSIGNED_INT_24_8)
                    | (
                        DEPTH32F_STENCIL8,
                        DEPTH_STENCIL,
                        FLOAT_32_UNSIGNED_INT_24_8_REV
                    )
            ) {
                return Err(
                    if matches!(
                        id,
                        DEPTH_COMPONENT16
                            | DEPTH_COMPONENT24
                            | DEPTH_COMPONENT32F
                            | DEPTH24_STENCIL8
                            | DEPTH32F_STENCIL8
                    ) {
                        INVALID_OPERATION
                    } else {
                        INVALID_VALUE
                    },
                );
            }
            1
        };
        Ok(Self {
            kind,
            width: width.min(4),
            bytes: if packed { width } else { components * width },
            ty,
            base,
        })
    }
}

fn word(p: &[u8]) -> u32 {
    u32::from_ne_bytes(p[..4].try_into().unwrap())
}
fn short(p: &[u8]) -> u16 {
    u16::from_ne_bytes(p[..2].try_into().unwrap())
}

// R11F_G11F_B10F uses five exponent bits and unsigned mantissas.
fn unsigned_float(n: u32, mantissa: u32) -> f32 {
    f16::from_bits((n << (10 - mantissa)) as u16).to_f32()
}
pub(in super::super) fn round_float(v: f32, bits: u8) -> f32 {
    match bits {
        16 => f16::from_f32(v).to_f32(),
        10 | 11 => {
            // ES 3.0 §§2.1.3–4 saturate finite inputs. Round directly
            // from f32 since an intermediate half can land on a midpoint.
            if !v.is_finite() {
                return if v == f32::NEG_INFINITY { 0. } else { v };
            }
            let v = v.clamp(0., if bits == 11 { 65024. } else { 64512. });
            // Subnormals share the spacing at the minimum normal exponent.
            let exponent = (v.to_bits() >> 23).max(127 - 14);
            let step = f32::from_bits((exponent - u32::from(bits - 5)) << 23);
            (v / step).round_ties_even() * step
        }
        _ => v,
    }
}
impl Transfer {
    pub(super) fn accepts(self, kind: u8) -> bool {
        self.ty != FLOAT_32_UNSIGNED_INT_24_8_REV
            && (self.kind == kind || self.kind == 1 && kind == 2)
    }
    pub(super) fn upload(
        self,
        s: &mut Surface,
        x: usize,
        y: usize,
        p: &[u8],
        dom: bool,
        premultiply: bool,
    ) {
        let idx = (s.size[1] - 1 - y) * s.size[0] + x;
        if matches!(self.base, DEPTH_COMPONENT | DEPTH_STENCIL) {
            let j = y * s.size[0] + x;
            let z = match self.ty {
                UNSIGNED_SHORT => short(p) as f32 / 65535.,
                UNSIGNED_INT => word(p) as f32 / u32::MAX as f32,
                UNSIGNED_INT_24_8 => {
                    s.planes.stencil[j] = word(p) as u8;
                    (word(p) >> 8) as f32 / 16777215.
                }
                _ => {
                    if p.len() == 8 {
                        s.planes.stencil[j] = word(&p[4..]) as u8
                    }
                    f32::from_bits(word(p))
                }
            };
            s.planes.depth[j] = s.planes.quantize(z);
            return;
        }
        if s.class.integer() {
            let mut v = [0, 0, 0, 1];
            if dom {
                for k in 0..s.channels {
                    let channel = u32::from(p[k]);
                    v[k] = if premultiply && k < 3 {
                        (channel * u32::from(p[3]) + 127) / 255
                    } else {
                        channel
                    };
                }
            } else if self.ty == UNSIGNED_INT_2_10_10_10_REV {
                let n = word(p);
                v = [n & 1023, (n >> 10) & 1023, (n >> 20) & 1023, n >> 30]
            } else {
                for (out, c) in v.iter_mut().zip(p.chunks_exact(self.width)) {
                    *out = match self.ty {
                        BYTE => c[0] as i8 as u32,
                        UNSIGNED_BYTE => c[0] as u32,
                        SHORT => short(c) as i16 as u32,
                        UNSIGNED_SHORT => short(c) as u32,
                        _ => word(c),
                    }
                }
            }
            s.store_integer(idx, v, [true; 4]);
            return;
        }
        let mut v = [0., 0., 0., 1.];
        if dom {
            v = std::array::from_fn(|k| {
                if p.len() == 8 {
                    short(&p[2 * k..]) as f32 / 65535.
                } else {
                    p[k] as f32 / 255.
                }
            });
            if self.base == ALPHA {
                v[0] = v[3]
            }
            if self.base == LUMINANCE_ALPHA {
                v[1] = v[3]
            }
        } else {
            match self.ty {
                UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | UNSIGNED_SHORT_5_6_5 => {
                    let widths = match self.ty {
                        UNSIGNED_SHORT_4_4_4_4 => [4, 4, 4, 4],
                        UNSIGNED_SHORT_5_5_5_1 => [5, 5, 5, 1],
                        _ => [5, 6, 5, 0],
                    };
                    let mut shift = 16;
                    for (out, bits) in v.iter_mut().zip(widths) {
                        if bits == 0 {
                            break;
                        }
                        shift -= bits;
                        let mask = (1u16 << bits) - 1;
                        *out = ((short(p) >> shift) & mask) as f32 / mask as f32;
                    }
                }
                UNSIGNED_INT_2_10_10_10_REV => {
                    let n = word(p);
                    v = [
                        (n & 1023) as f32 / 1023.,
                        ((n >> 10) & 1023) as f32 / 1023.,
                        ((n >> 20) & 1023) as f32 / 1023.,
                        (n >> 30) as f32 / 3.,
                    ];
                }
                UNSIGNED_INT_10F_11F_11F_REV => {
                    let n = word(p);
                    v = [
                        unsigned_float(n & 2047, 6),
                        unsigned_float((n >> 11) & 2047, 6),
                        unsigned_float(n >> 22, 5),
                        1.,
                    ];
                }
                UNSIGNED_INT_5_9_9_9_REV => {
                    let n = word(p);
                    let scale = 2f32.powi((n >> 27) as i32 - 24);
                    v = [
                        (n & 511) as f32 * scale,
                        ((n >> 9) & 511) as f32 * scale,
                        ((n >> 18) & 511) as f32 * scale,
                        1.,
                    ];
                }
                _ => {
                    for (out, c) in v.iter_mut().zip(p.chunks_exact(self.width)) {
                        *out = match self.ty {
                            BYTE => (c[0] as i8 as f32 / 127.).max(-1.),
                            UNSIGNED_BYTE => c[0] as f32 / 255.,
                            HALF_FLOAT => f16::from_bits(short(c)).to_f32(),
                            _ => f32::from_bits(word(c)),
                        }
                    }
                }
            }
        }
        let source_alpha = v[3];
        match self.base {
            ALPHA => v = [0., 0., 0., v[0]],
            LUMINANCE => v = [v[0], v[0], v[0], 1.],
            LUMINANCE_ALPHA => v = [v[0], v[0], v[0], v[1]],
            _ => (),
        }
        if premultiply {
            // A DOM source can carry alpha even when the destination
            // discards that channel (e.g. LUMINANCE).
            // For typed arrays the format determines where alpha was stored.
            let alpha = if dom { source_alpha } else { v[3] };
            for x in &mut v[..3] {
                *x *= alpha
            }
        }
        if s.class == Float && s.bits[0] == 9 {
            let max = v[..3].iter().copied().fold(0f32, f32::max).min(65408.);
            let mut step = 2f32.powi((max.log2().floor() as i32).max(-16) - 8);
            if (max / step).round() >= 512. {
                step *= 2.
            }
            for x in &mut v[..3] {
                *x = (x.clamp(0., 65408.) / step).round() * step
            }
        }
        s.store(idx, v.map(|x| (x.clamp(0., 1.) * 255.).round() as u8));
        if !s.words.is_empty() {
            for (k, x) in v.iter_mut().enumerate().take(s.channels) {
                if s.class == Float {
                    *x = round_float(*x, s.bits[k])
                }
                if s.class == Unorm {
                    let scale = ((1u32 << s.bits[k]) - 1) as f32;
                    *x = (*x * scale).round() / scale
                }
                s.words[idx][k] = x.to_bits()
            }
        }
    }
}

impl Surface {
    // Eight-bit integer textures use the byte plane alone. Wider integer
    // formats and packed normalized values retain an exact word plane.
    pub(in super::super) fn pixel_words(&self, index: usize) -> [u32; 4] {
        if self.words.is_empty() {
            self.class.expand_bytes(&self.rgba, index)
        } else {
            self.words[index]
        }
    }
    pub(in super::super) fn store_integer(
        &mut self,
        index: usize,
        value: [u32; 4],
        mask: [bool; 4],
    ) {
        for k in 0..self.channels {
            if !mask[k] {
                continue;
            }
            let bits = self.bits[k];
            let component = if bits == 32 {
                value[k]
            } else if self.class == Signed {
                let limit = 1i32 << (bits - 1);
                (value[k] as i32).clamp(-limit, limit - 1) as u32
            } else {
                value[k].min((1u32 << bits) - 1)
            };
            if self.words.is_empty() {
                std::rc::Rc::make_mut(&mut self.rgba)[index * 4 + k] = component as u8;
            } else {
                self.words[index][k] = component;
            }
        }
    }
    pub(in super::super) fn clear_integer(&mut self, value: [u32; 4]) {
        let [l, b, r, t] = self.bounds();
        for y in b..t {
            for x in l..r {
                self.store_integer(
                    (self.size[1] - 1 - y as usize) * self.size[0] + x as usize,
                    value,
                    self.tests.color_mask,
                )
            }
        }
    }
}

// A framebuffer copy can redefine the destination image, so snapshot the
// read rectangle before any allocation. Preserve integer and packed channels.
pub(super) struct CopyPixels {
    offset: [usize; 2],
    width: usize,
    data: CopyData,
}
enum CopyData {
    Normalized(Vec<u8>),
    Words(Vec<[u32; 4]>),
}
impl CopyPixels {
    pub(super) fn read(src: &Surface, format: i32, [x, y, w, h]: Rect) -> Result<Self, i32> {
        let info = describe(format).ok_or(INVALID_OPERATION)?;
        let need = match info.base {
            ALPHA | LUMINANCE_ALPHA => 4,
            _ => info.components,
        };
        if format == RGB9_E5
            || src.channels < need
            || src.class != info.class
            || srgb(format) != src.srgb
            || sized(format) && src.bits[..need] != info.bits[..need]
        {
            return Err(INVALID_OPERATION);
        }
        // Clip the read rectangle before touching existing destination texels.
        let clip = |pos: i32, n: i32, limit: usize| {
            let start = pos.clamp(0, limit as i32);
            let end = pos.saturating_add(n).clamp(start, limit as i32);
            (
                start,
                end - start,
                pos.saturating_neg().clamp(0, n) as usize,
            )
        };
        let (x, w, dx) = clip(x, w, src.size[0]);
        let (y, h, dy) = clip(y, h, src.size[1]);
        let count = w as usize * h as usize;
        let result = |data| {
            Ok(Self {
                offset: [dx, dy],
                width: w as usize,
                data,
            })
        };
        if src.class.integer() || src.class == Float || format == RGB10_A2 && !src.words.is_empty()
        {
            if count > MAX_BYTES / 16 {
                return Err(OUT_OF_MEMORY);
            }
            let mut out = vec![[0; 4]; count];
            for (j, pixel) in out.iter_mut().enumerate() {
                let x = x.saturating_add((j % w as usize) as i32) as usize;
                let y = y.saturating_add((j / w as usize) as i32) as usize;
                if x < src.size[0] && y < src.size[1] {
                    *pixel = src.resolved_words((src.size[1] - 1 - y) * src.size[0] + x);
                }
            }
            result(CopyData::Words(out))
        } else {
            let mut out = vec![0; 4 * count];
            src.read([x, y, w, h], &mut out);
            for pixel in out.as_chunks_mut::<4>().0 {
                let [r, _, _, a] = *pixel;
                match format {
                    ALPHA => *pixel = [0, 0, 0, a],
                    LUMINANCE => *pixel = [r, r, r, 255],
                    LUMINANCE_ALPHA => *pixel = [r, r, r, a],
                    _ => (),
                }
            }
            result(CopyData::Normalized(out))
        }
    }
    pub(super) fn write(self, dst: &mut Surface, [x, y]: [usize; 2]) {
        let [dx, dy] = self.offset;
        let (x, y, w) = (x + dx, y + dy, self.width);
        let [width, height] = dst.size;
        let index = |j: usize| (height - 1 - y - j / w) * width + x + j % w;
        match self.data {
            CopyData::Words(data) => {
                for (j, pixel) in data.into_iter().enumerate() {
                    if dst.class.integer() {
                        dst.store_integer(index(j), pixel, [true; 4])
                    } else {
                        dst.store_color(index(j), pixel.map(f32::from_bits), [true; 4])
                    }
                }
            }
            CopyData::Normalized(data) => {
                for (j, &pixel) in data.as_chunks::<4>().0.iter().enumerate() {
                    if dst.words.is_empty() {
                        dst.store(index(j), pixel)
                    } else {
                        dst.store_color(index(j), pixel.map(|x| x as f32 / 255.), [true; 4])
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl2_unsigned_float_conversion_rounds_once_and_saturates_finite_inputs() {
        for bits in [10, 11] {
            let mantissa = bits - 5;
            let end = 31 << mantissa;
            let decode = |n| unsigned_float(n, u32::from(mantissa));
            assert_eq!(round_float(-1., bits), 0.);
            assert_eq!(round_float(f32::MAX, bits), decode(end - 1));
            assert_eq!(round_float(f32::INFINITY, bits), f32::INFINITY);
            assert!(round_float(f32::NAN, bits).is_nan());
            for n in 1..end {
                let (lo, hi) = (decode(n - 1), decode(n));
                let mid = (lo + hi) * 0.5;
                assert_eq!(round_float(mid.next_down(), bits), lo);
                assert_eq!(round_float(mid.next_up(), bits), hi);
                assert_eq!(round_float(mid, bits), if n % 2 == 0 { hi } else { lo });
            }
        }
    }

    #[test]
    fn webgl2_luminance_alpha_premultiplies_using_the_source_alpha_channel() {
        let mut surface = Surface::new([3, 1]);
        let transfer = Transfer::new(LUMINANCE_ALPHA, LUMINANCE_ALPHA, UNSIGNED_BYTE).unwrap();
        transfer.upload(&mut surface, 0, 0, &[200, 0], false, true);
        transfer.upload(&mut surface, 1, 0, &[200, 128], false, true);
        transfer.upload(&mut surface, 2, 0, &[200, 0, 0, 128], true, true);
        let mut pixels = [0; 12];
        surface.read([0, 0, 3, 1], &mut pixels);
        assert_eq!(pixels, [0, 0, 0, 0, 100, 100, 100, 128, 100, 100, 100, 128]);
    }
}
