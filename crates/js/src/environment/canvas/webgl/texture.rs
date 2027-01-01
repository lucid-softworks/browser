use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Image {
    pub w: usize,
    pub h: usize,
    pub format: i32,
    pub ty: i32,
    pub pixels: Vec<u8>,
}
fn float_channel(bytes: &[u8], i: usize) -> f32 {
    f32::from_ne_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
}

fn write_float(dst: &mut [u8], format: i32, mut color: Color, premultiply: bool) {
    if premultiply {
        let alpha = color[3];
        for c in &mut color[..3] {
            *c *= alpha;
        }
    }
    let [r, g, b, a] = color;
    let channels = match format {
        ALPHA => [0., 0., 0., a],
        LUMINANCE => [r, r, r, 1.],
        LUMINANCE_ALPHA => [r, r, r, a],
        RGB => [r, g, b, 1.],
        _ => color,
    };
    for (dst, c) in dst.as_chunks_mut::<4>().0.iter_mut().zip(channels) {
        dst.copy_from_slice(&c.to_ne_bytes());
    }
}

impl Image {
    fn fetch(&self, x: usize, y: usize) -> Color {
        let offset = 4 * (x + y * self.w);
        if self.ty == FLOAT {
            return std::array::from_fn(|i| float_channel(&self.pixels, offset + i));
        }
        std::array::from_fn(|i| self.pixels[offset + i] as f32 / 255.)
    }
    fn downsample(&self) -> Self {
        let w = (self.w / 2).max(1);
        let h = (self.h / 2).max(1);
        let mut pixels = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                for c in 0..4 {
                    let mut sum = 0u32;
                    for dy in 0..2 {
                        for dx in 0..2 {
                            sum += self.pixels[4
                                * ((2 * y + dy).min(self.h - 1) * self.w
                                    + (2 * x + dx).min(self.w - 1))
                                + c] as u32
                        }
                    }
                    pixels.push(((sum + 2) / 4) as u8);
                }
            }
        }
        Self {
            w,
            h,
            format: self.format,
            ty: self.ty,
            pixels,
        }
    }
}
pub(super) struct Texture {
    pub target: i32,
    pub deleted: bool,
    pub images: HashMap<(i32, i32), Image>,
    min: i32,
    mag: i32,
    wrap: [i32; 2],
}
impl Default for Texture {
    fn default() -> Self {
        Self {
            target: 0,
            deleted: false,
            images: HashMap::new(),
            min: NEAREST_MIPMAP_LINEAR,
            mag: LINEAR,
            wrap: [REPEAT; 2],
        }
    }
}
impl Texture {
    pub fn cube_complete(&self) -> bool {
        let Some(first) = self.images.get(&(TEXTURE_CUBE_MAP_POSITIVE_X, 0)) else {
            return false;
        };
        (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).all(|f| {
            self.images.get(&(f, 0)).is_some_and(|i| {
                (i.w, i.h, i.format, i.ty) == (first.w, first.h, first.format, first.ty)
            })
        })
    }
    pub(super) fn complete(&self, face: i32) -> bool {
        let Some(img) = self.images.get(&(face, 0)) else {
            return false;
        };
        let (w, h) = (img.w, img.h);
        if w == 0 || h == 0 {
            return false;
        }
        if img.ty == FLOAT
            && (self.mag != NEAREST || !matches!(self.min, NEAREST | NEAREST_MIPMAP_NEAREST))
        {
            return false;
        }
        let mip = !matches!(self.min, LINEAR | NEAREST);
        if (!w.is_power_of_two() || !h.is_power_of_two())
            && (self.wrap != [CLAMP_TO_EDGE; 2] || mip)
        {
            return false;
        }
        let faces = if face == TEXTURE_2D {
            face..=face
        } else {
            TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z
        };
        faces.into_iter().all(|f| {
            (0..=if mip { w.max(h).ilog2() as i32 } else { 0 }).all(|l| {
                self.images.get(&(f, l)).is_some_and(|a| {
                    a.w == (w >> l).max(1)
                        && a.h == (h >> l).max(1)
                        && a.format == img.format
                        && a.ty == img.ty
                })
            })
        })
    }
}
pub(super) enum Level {
    Explicit(f32),
    Implicit { gradient: [[f32; 2]; 2], bias: f32 },
}

pub(super) struct Textures {
    pub pool: Pool<Texture>,
    pub units: [[Option<usize>; 2]; 8],
    pub active: usize,
    pub unpack: i32,
    pub pack: i32,
    pub float: bool,
    pub flip: bool,
    pub premultiply: bool,
    pub colorspace: i32,
}
impl Default for Textures {
    fn default() -> Self {
        Self {
            pool: Pool::default(),
            units: [[None; 2]; 8],
            active: 0,
            unpack: 4,
            pack: 4,
            float: false,
            flip: false,
            premultiply: false,
            colorspace: BROWSER_DEFAULT_WEBGL,
        }
    }
}
impl Textures {
    fn usage(&self) -> usize {
        self.pool
            .0
            .iter()
            .flat_map(|(_, t)| t.images.values())
            .map(|i| i.pixels.len())
            .sum()
    }
    pub fn single_texel(&self, unit: usize) -> bool {
        self.units
            .get(unit)
            .and_then(|u| u[0])
            .and_then(|id| self.pool[id].images.get(&(TEXTURE_2D, 0)))
            .is_some_and(|img| img.w == 1 && img.h == 1)
    }
    pub fn sample(&self, unit: usize, [x, y, z]: [f32; 3], cube: bool, level: Level) -> Color {
        let black = [0., 0., 0., 1.];
        let Some(id) = self.units.get(unit).and_then(|u| u[cube as usize]) else {
            return black;
        };
        let t = &self.pool[id];
        let (face, u, v) = if cube {
            let m = x.abs().max(y.abs()).max(z.abs());
            let (f, s, r) = if m == x.abs() {
                if x > 0. {
                    (0, -z, -y)
                } else {
                    (1, z, -y)
                }
            } else if m == y.abs() {
                if y > 0. {
                    (2, x, z)
                } else {
                    (3, x, -z)
                }
            } else if z > 0. {
                (4, x, -y)
            } else {
                (5, -x, -y)
            };
            (
                TEXTURE_CUBE_MAP_POSITIVE_X + f,
                (s / m + 1.) * 0.5,
                (r / m + 1.) * 0.5,
            )
        } else {
            (TEXTURE_2D, x, y)
        };
        if !t.complete(face) {
            return black;
        }
        let img = &t.images[&(face, 0)];
        if img.w == 1 && img.h == 1 {
            return img.fetch(0, 0);
        }
        let lod = match level {
            Level::Explicit(lod) => lod,
            Level::Implicit { gradient, bias } => {
                let rho = gradient.map(|[x, y]| (x * img.w as f32).hypot(y * img.h as f32));
                rho[0].max(rho[1]).log2() + bias
            }
        };
        let sample = |level, linear| sample_level(&t.images[&(face, level)], t.wrap, u, v, linear);
        if lod.is_nan() || lod <= 0. {
            return sample(0, t.mag == LINEAR);
        }
        if matches!(t.min, NEAREST | LINEAR) {
            return sample(0, t.min == LINEAR);
        }
        let max = img.w.max(img.h).ilog2() as i32;
        let lod = lod.min(max as f32);
        let linear = matches!(t.min, LINEAR_MIPMAP_NEAREST | LINEAR_MIPMAP_LINEAR);
        if matches!(t.min, NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST) {
            return sample(lod.round() as i32, linear);
        }
        let a = sample(lod.floor() as i32, linear);
        let b = sample(lod.ceil() as i32, linear);
        std::array::from_fn(|i| a[i] + lod.fract() * (b[i] - a[i]))
    }
}
fn sample_level(img: &Image, modes: [i32; 2], u: f32, v: f32, linear: bool) -> Color {
    let wrap = |x: f32, n: usize, mode: i32| {
        let n = n as i32;
        let x = x.floor() as i32;
        (match mode {
            CLAMP_TO_EDGE => x.clamp(0, n - 1),
            MIRRORED_REPEAT => {
                let i = x.rem_euclid(n * 2);
                i.min(2 * n - 1 - i)
            }
            _ => x.rem_euclid(n),
        }) as usize
    };
    let fetch = |u, v| img.fetch(wrap(u, img.w, modes[0]), wrap(v, img.h, modes[1]));
    let (u, v) = (u * img.w as f32, v * img.h as f32);
    if !linear {
        return fetch(u, v);
    }
    let (u, v) = (u - 0.5, v - 0.5);
    let mix =
        |a: Color, b: Color, t: f32| -> Color { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
    let row = |y| mix(fetch(u, y), fetch(u + 1., y), u - u.floor());
    mix(row(v), row(v + 1.), v - v.floor())
}
fn unpack(data: &[u8], format: i32, ty: i32) -> [u8; 4] {
    if ty == UNSIGNED_BYTE {
        return match format {
            RGBA => [data[0], data[1], data[2], data[3]],
            RGB => [data[0], data[1], data[2], 255],
            ALPHA => [0, 0, 0, data[0]],
            LUMINANCE => [data[0], data[0], data[0], 255],
            _ => [data[0], data[0], data[0], data[1]],
        };
    }
    let v = u16::from_ne_bytes([data[0], data[1]]);
    let channel = |shift: u32, mask: u16| (((v >> shift) & mask) * 255 / mask) as u8;
    match ty {
        UNSIGNED_SHORT_5_6_5 => [channel(11, 31), channel(5, 63), channel(0, 31), 255],
        UNSIGNED_SHORT_4_4_4_4 => [
            channel(12, 15),
            channel(8, 15),
            channel(4, 15),
            channel(0, 15),
        ],
        _ => [
            channel(11, 31),
            channel(6, 31),
            channel(1, 31),
            channel(0, 1),
        ],
    }
}
pub(super) fn image_source(ctx: &mut Ctx, obj: &Value) -> Js<bool> {
    if obj.as_obj().is_none() {
        return Ok(false);
    }
    if lifetime::has_interface(ctx, obj, "ImageData")
        || lifetime::has_interface(ctx, obj, "ImageBitmap")
    {
        return Ok(true);
    }
    canvas_or_image(ctx, obj, true)
}
fn canvas_or_image(ctx: &mut Ctx, obj: &Value, allow_image: bool) -> Js<bool> {
    if lifetime::has_interface(ctx, obj, "OffscreenCanvas") {
        return Ok(true);
    }
    let raw = ctx.member_get(obj, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(false);
    };
    let state = host_state(ctx);
    let canvas = matches!(&state.doc.borrow().get(id).data,dom::NodeData::Element(e) if e.tag=="canvas" || allow_image && matches!(e.tag.as_str(),"img"|"video"));
    Ok(canvas
        && state
            .node_wrappers
            .borrow()
            .get(&id)
            .and_then(|w| w.upgrade())
            .is_some_and(|v| ctx.values_strict_equal(&v, obj)))
}
impl Gl {
    pub(super) fn texture(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let num = |ctx: &mut Ctx, i| ctx.coerce_number(arg(args, i)).map(int);
        if op == "createTexture" {
            return self.textures.pool.add(
                ctx,
                "WebGLTexture",
                Texture::default(),
                &mut self.error,
            );
        }
        let target = num(ctx, 0)?;
        let ts = &mut self.textures;
        match op {
            "activeTexture" => {
                if !(TEXTURE0..TEXTURE0 + 8).contains(&target) {
                    return self.reject(op, INVALID_ENUM);
                }
                ts.active = (target - TEXTURE0) as usize;
                return Ok(Undefined);
            }
            "pixelStorei" => {
                let value = num(ctx, 1)?;
                match target {
                    PACK_ALIGNMENT | UNPACK_ALIGNMENT if !matches!(value, 1 | 2 | 4 | 8) => {
                        return self.reject(op, INVALID_VALUE)
                    }
                    PACK_ALIGNMENT => ts.pack = value,
                    UNPACK_ALIGNMENT => ts.unpack = value,
                    UNPACK_FLIP_Y_WEBGL => ts.flip = value != 0,
                    UNPACK_PREMULTIPLY_ALPHA_WEBGL => ts.premultiply = value != 0,
                    UNPACK_COLORSPACE_CONVERSION_WEBGL
                        if matches!(value, NONE | BROWSER_DEFAULT_WEBGL) =>
                    {
                        ts.colorspace = value
                    }
                    _ => return self.reject(op, INVALID_ENUM),
                }
                return Ok(Undefined);
            }
            "compressedTexImage2D" | "compressedTexSubImage2D" => {
                return self.reject(op, INVALID_ENUM)
            }
            _ => (),
        }
        let upload = op.contains("Image2D");
        let cube = match target {
            TEXTURE_2D => false,
            TEXTURE_CUBE_MAP if !upload => true,
            TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z if upload => true,
            _ => return self.reject(op, INVALID_ENUM),
        };
        let binding = &mut ts.units[ts.active][cube as usize];
        if op == "bindTexture" {
            let obj = arg(args, 1);
            if matches!(obj, Null | Undefined) {
                *binding = None
            } else if let Some(i) = ts.pool.find(ctx, obj) {
                if ts.pool[i].deleted || ts.pool[i].target != 0 && ts.pool[i].target != target {
                    return self.reject(op, INVALID_OPERATION);
                }
                ts.pool[i].target = target;
                *binding = Some(i);
            } else {
                return self.reject(op, INVALID_OPERATION);
            }
            return Ok(Undefined);
        }
        let Some(i) = *binding else {
            return self.reject(op, INVALID_OPERATION);
        };
        if op == "generateMipmap" {
            let faces = if cube {
                TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z
            } else {
                target..=target
            };
            let mut size = None;
            let mut extra = 0;
            for f in faces.clone() {
                let Some(img) = ts.pool[i].images.get(&(f, 0)) else {
                    return self.reject(op, INVALID_OPERATION);
                };
                let dims = (img.w, img.h, img.format, img.ty);
                if img.ty == FLOAT
                    || !img.w.is_power_of_two()
                    || !img.h.is_power_of_two()
                    || size.is_some_and(|v| v != dims)
                {
                    return self.reject(op, INVALID_OPERATION);
                }
                size = Some(dims);
                extra += img.pixels.len()
            }
            if ts.usage() + extra > 64 << 20 {
                return self.reject(op, OUT_OF_MEMORY);
            }
            let imgs = &mut ts.pool[i].images;
            for f in faces {
                let mut level = 0;
                while imgs[&(f, level)].w.max(imgs[&(f, level)].h) > 1 {
                    let img = imgs[&(f, level)].downsample();
                    level += 1;
                    imgs.insert((f, level), img);
                }
            }
            return Ok(Undefined);
        }
        let level = num(ctx, 1)?;
        if !upload {
            let t = &mut ts.pool[i];
            let field = match level {
                TEXTURE_MIN_FILTER => &mut t.min,
                TEXTURE_MAG_FILTER => &mut t.mag,
                TEXTURE_WRAP_S => &mut t.wrap[0],
                TEXTURE_WRAP_T => &mut t.wrap[1],
                _ => return self.reject(op, INVALID_ENUM),
            };
            if op == "getTexParameter" {
                return Ok(Num((*field).into()));
            }
            let value = num(ctx, 2)?;
            match level {
                TEXTURE_MIN_FILTER
                    if (NEAREST_MIPMAP_NEAREST..=LINEAR_MIPMAP_LINEAR).contains(&value) => {}
                TEXTURE_MIN_FILTER | TEXTURE_MAG_FILTER if matches!(value, NEAREST | LINEAR) => (),
                TEXTURE_WRAP_S | TEXTURE_WRAP_T
                    if matches!(value, REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT) => {}
                _ => return self.reject(op, INVALID_ENUM),
            }
            *field = value;
            return Ok(Undefined);
        }
        if !(0..=12).contains(&level) {
            return self.fail(INVALID_VALUE);
        }
        let copy = op.starts_with("copy");
        let sub = op.contains("Sub");
        let (dx, dy) = if sub {
            (num(ctx, 2)?, num(ctx, 3)?)
        } else {
            (0, 0)
        };
        if copy && level == 0 && self.frames.attached_color(i, target) {
            return self.fail(INVALID_OPERATION);
        }
        let old = ts.pool[i].images.get(&(target, level));
        let source = !copy && args.len() == if sub { 7 } else { 6 };
        // DOM sources must pass origin checks before validating destination
        // storage. A SecurityError leaves the GL error state untouched.
        if sub && !source && old.is_none() {
            return self.fail(INVALID_OPERATION);
        }
        let convert = ts.colorspace != NONE;
        let mut source_space = "srgb";
        let mut flip = ts.flip;
        let mut premultiply = ts.premultiply;
        let (w, h, format, ty, view) = if copy {
            let k = if sub { 6 } else { 5 };
            if !sub && num(ctx, 7)? != 0 {
                return self.fail(INVALID_VALUE);
            }
            (
                num(ctx, k)?,
                num(ctx, k + 1)?,
                if sub {
                    old.unwrap().format
                } else {
                    num(ctx, 2)?
                },
                if sub { old.unwrap().ty } else { UNSIGNED_BYTE },
                Null,
            )
        } else if source {
            let obj = args.last().unwrap();
            let k = if sub { 4 } else { 3 };
            let (w, h, mut data) =
                if let Some(image) = bitmap::loaded(ctx, obj, MAX_BYTES / 4, true)? {
                    image
                } else {
                    (
                        int(number(ctx, obj, "width")?),
                        int(number(ctx, obj, "height")?),
                        ctx.member_get(obj, "data")?,
                    )
                };
            if bounded_size([w, h]).is_none() || (w == 0 || h == 0) && matches!(data, Undefined) {
                return self.fail(INVALID_VALUE);
            }

            if !matches!(data, Undefined)
                && matches!(ctx.member_get(obj,"colorSpace")?,Value::Str(v) if &*v=="display-p3")
            {
                source_space = "display-p3";
            }
            if matches!(data, Undefined) {
                data = ctx.member_get(obj, "__rgba")?;
            }
            if matches!(data, Undefined) && ctx.member_get(obj, "__bitmapSnapshot")?.is_callable() {
                // ImageBitmap has already applied its orientation and alpha
                // options. WebGL pixel-store flags do not override those.
                flip = false;
                premultiply = flag(ctx, obj, "__bitmapPremultiplied")?;
                source_space = if convert { self.unpack_space } else { "none" };
                let encoded = invoke(ctx, obj, "__bitmapSnapshot", &[Value::str(source_space)])?;
                let text = ctx.coerce_string(&encoded)?;
                if text.len() > MAX_BYTES * 2 {
                    return self.fail(OUT_OF_MEMORY);
                }
                let Some(bytes) = primitives::base64_decode(&text) else {
                    return self.fail(INVALID_VALUE);
                };
                data = ctx.make_uint8array(&bytes)?;
            }
            if matches!(data, Undefined) {
                for key in ["__ctx2d", "__webgl"] {
                    let context = ctx.member_get(obj, key)?;
                    if context.boolean_value(ctx) {
                        if key == "__webgl" {
                            let Some(state) = lookup(ctx, &context) else {
                                return self.fail(INVALID_OPERATION);
                            };
                            let bytes = if let Ok(other) = state.try_borrow_mut() {
                                #[cfg(feature = "experimental-webgl")]
                                let mut other = other;
                                #[cfg(feature = "experimental-webgl")]
                                if !other.sync_gpu() {
                                    return self.fail(INVALID_OPERATION);
                                }
                                source_space = other.drawing_space;
                                other.surface.present().into_owned()
                            } else {
                                source_space = self.drawing_space;
                                self.surface.present().into_owned()
                            };
                            data = ctx.make_uint8array(&bytes)?;
                        } else {
                            if matches!(ctx.member_get(&context,"__colorSpace")?,Value::Str(v) if &*v=="display-p3")
                            {
                                source_space = "display-p3";
                            }
                            data = pixels::bitmap(ctx, &context, w, h)?;
                        }
                        break;
                    }
                }
            }
            if matches!(data, Undefined) {
                // A canvas without a rendering context has a transparent
                // black bitmap. Reading it must not select a context.
                if canvas_or_image(ctx, obj, false)? {
                    data = Null;
                } else {
                    return self.fail(INVALID_VALUE);
                }
            }
            (w, h, num(ctx, k)?, num(ctx, k + 1)?, data)
        } else {
            if args.len() < 9 {
                return Err(ctx.make_error("TypeError", "Incomplete texture upload"));
            }
            if !sub && num(ctx, 5)? != 0 {
                return self.fail(INVALID_VALUE);
            }
            let k = if sub { 4 } else { 3 };
            (
                num(ctx, k)?,
                num(ctx, k + 1)?,
                num(ctx, 6)?,
                num(ctx, 7)?,
                args[8].clone(),
            )
        };
        if w < 0
            || h < 0
            || dx < 0
            || dy < 0
            || w > 4096 >> level
            || h > 4096 >> level
            || cube && !sub && w != h
        {
            return self.fail(INVALID_VALUE);
        }
        let (w, h, dx, dy) = (w as usize, h as usize, dx as usize, dy as usize);
        if !sub && level > 0 && (w != 0 && !w.is_power_of_two() || h != 0 && !h.is_power_of_two()) {
            return self.fail(INVALID_VALUE);
        }
        if !sub && num(ctx, 2)? != format {
            return self.fail(INVALID_OPERATION);
        }
        if sub {
            let Some(img) = old else {
                return self.fail(INVALID_OPERATION);
            };
            if dx + w > img.w || dy + h > img.h {
                return self.fail(INVALID_VALUE);
            }
            if img.format != format || !copy && img.ty != ty {
                return self.fail(INVALID_OPERATION);
            }
        }
        if copy && !self.surface.alpha && matches!(format, ALPHA | LUMINANCE_ALPHA | RGBA) {
            return self.fail(INVALID_OPERATION);
        }
        let components = match format {
            RGBA => 4,
            RGB => 3,
            LUMINANCE_ALPHA => 2,
            LUMINANCE | ALPHA => 1,
            _ => return self.fail(INVALID_ENUM),
        };
        let bpp = match ty {
            UNSIGNED_BYTE => components,
            FLOAT if ts.float => 4 * components,
            UNSIGNED_SHORT_5_6_5 if format == RGB => 2,
            UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 if format == RGBA => 2,
            UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => {
                return self.fail(INVALID_OPERATION)
            }
            _ => return self.fail(INVALID_ENUM),
        };
        let texel = if ty == FLOAT { 16 } else { 4 };
        if w * h * texel > MAX_BYTES
            || !sub && ts.usage() - old.map_or(0, |img| img.pixels.len()) + w * h * texel > 64 << 20
        {
            return self.fail(OUT_OF_MEMORY);
        }
        // A new image starts transparent outside the framebuffer. A
        // subimage must instead preserve all existing out-of-source texels.
        let mut pixels = vec![0; w * h * texel];
        if copy {
            let k = if sub { 4 } else { 3 };
            let x = num(ctx, k)?;
            let y = num(ctx, k + 1)?;
            if sub {
                let img = old.unwrap();
                for row in 0..h {
                    let offset = texel * ((dy + row) * img.w + dx);
                    pixels[row * w * texel..(row + 1) * w * texel]
                        .copy_from_slice(&img.pixels[offset..offset + w * texel]);
                }
            }
            if ty == FLOAT {
                let mut rgba = vec![0; w * h * 4];
                self.surface.read([x, y, w as i32, h as i32], &mut rgba);
                for (n, c) in rgba.as_chunks::<4>().0.iter().enumerate() {
                    if (x.saturating_add((n % w) as i32) as usize) < self.surface.size[0]
                        && (y.saturating_add((n / w) as i32) as usize) < self.surface.size[1]
                    {
                        write_float(
                            &mut pixels[n * 16..n * 16 + 16],
                            format,
                            c.map(|v| v as f32 / 255.),
                            false,
                        );
                    }
                }
            } else {
                self.surface.read([x, y, w as i32, h as i32], &mut pixels);
            }
        } else if !matches!(view, Null | Undefined) {
            let stride = if source {
                4 * w
            } else {
                (w * bpp).next_multiple_of(ts.unpack as usize)
            };
            let required = if h == 0 {
                0
            } else {
                stride * (h - 1) + if source { 4 * w } else { bpp * w }
            };
            let Some((view, kind, len)) = crate::encoding::pixel_view(ctx, &view)? else {
                return self.fail(INVALID_OPERATION);
            };
            if len < required
                || len > MAX_BYTES
                || if source || ty == UNSIGNED_BYTE {
                    !matches!(kind, 1 | 2)
                } else if ty == FLOAT {
                    kind != 7
                } else {
                    kind != 4
                }
            {
                return self.fail(INVALID_OPERATION);
            }
            let Some(mut bytes) = ctx.typed_array_bytes(&view) else {
                return self.fail(INVALID_OPERATION);
            };
            if source && convert && source_space != self.unpack_space {
                bitmap::convert(&mut bytes, source_space, self.unpack_space);
            }
            for y in 0..h {
                for x in 0..w {
                    let off = (if flip { h - 1 - y } else { y }) * stride
                        + x * if source { 4 } else { bpp };
                    if ty == FLOAT {
                        let src = &bytes[off..];
                        let color = if source {
                            std::array::from_fn(|i| src[i] as f32 / 255.)
                        } else {
                            let c = |i| float_channel(src, i);
                            match format {
                                ALPHA => [0., 0., 0., c(0)],
                                LUMINANCE => [c(0), 0., 0., 1.],
                                LUMINANCE_ALPHA => [c(0), 0., 0., c(1)],
                                RGB => [c(0), c(1), c(2), 1.],
                                _ => [c(0), c(1), c(2), c(3)],
                            }
                        };
                        let k = 16 * (y * w + x);
                        write_float(&mut pixels[k..k + 16], format, color, premultiply);
                        continue;
                    }
                    let mut c = if source {
                        unpack(&bytes[off..], RGBA, UNSIGNED_BYTE)
                    } else {
                        unpack(&bytes[off..], format, ty)
                    };
                    if premultiply {
                        let a = c[3] as u16;
                        for v in &mut c[..3] {
                            *v = ((*v as u16 * a + 127) / 255) as u8
                        }
                    }
                    let k = 4 * (y * w + x);
                    pixels[k..k + 4].copy_from_slice(&c)
                }
            }
        } else if sub && !source {
            return self.fail(INVALID_VALUE);
        } else if ty == FLOAT && matches!(format, RGB | LUMINANCE) {
            for p in pixels.as_chunks_mut::<16>().0 {
                p[12..].copy_from_slice(&1f32.to_ne_bytes());
            }
        }
        if ty != FLOAT && (copy || source) {
            for p in pixels.as_chunks_mut::<4>().0 {
                match format {
                    ALPHA => p[..3].fill(0),
                    LUMINANCE | LUMINANCE_ALPHA => {
                        p[1] = p[0];
                        p[2] = p[0]
                    }
                    _ => (),
                }
                let bits = match ty {
                    UNSIGNED_SHORT_4_4_4_4 => [4; 4],
                    UNSIGNED_SHORT_5_5_5_1 => [5, 5, 5, 1],
                    UNSIGNED_SHORT_5_6_5 => [5, 6, 5, 8],
                    _ => [8; 4],
                };
                for (v, b) in p.iter_mut().zip(bits) {
                    let max = (1u16 << b) - 1;
                    *v = (((*v as u16 * max + 127) / 255) * 255 / max) as u8
                }
            }
        }
        if ty != FLOAT && matches!(format, RGB | LUMINANCE) {
            for c in pixels.as_chunks_mut::<4>().0 {
                c[3] = 255
            }
        }
        if sub {
            let img = ts.pool[i].images.get_mut(&(target, level)).unwrap();
            for y in 0..h {
                let k = texel * ((y + dy) * img.w + dx);
                img.pixels[k..k + w * texel]
                    .copy_from_slice(&pixels[y * w * texel..(y + 1) * w * texel])
            }
        } else {
            ts.pool[i].images.insert(
                (target, level),
                Image {
                    w,
                    h,
                    format,
                    ty,
                    pixels,
                },
            );
        }
        Ok(Undefined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webgl_packed_pixels_and_mipmaps() {
        assert_eq!(
            unpack(&0xf800u16.to_ne_bytes(), RGB, UNSIGNED_SHORT_5_6_5),
            [255, 0, 0, 255]
        );
        assert_eq!(
            unpack(&0x0f08u16.to_ne_bytes(), RGBA, UNSIGNED_SHORT_4_4_4_4),
            [0, 255, 0, 136]
        );
        let image = Image {
            w: 2,
            h: 1,
            format: RGBA,
            ty: UNSIGNED_BYTE,
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 255],
        };
        assert_eq!(image.downsample().pixels, [128, 128, 0, 255]);
    }
}
