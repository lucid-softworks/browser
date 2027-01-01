//! Texture and renderbuffer storage is owned by the image, never by the
//! framebuffer. Reallocation therefore affects every attachment immediately.
use super::*;
use tests_and_masks::Planes;
pub(super) mod compressed;
mod dom;
mod volume;
const D: usize = 4;
const S: usize = 5;

fn plane_bits(format: i32) -> [i32; 2] {
    match format {
        DEPTH_COMPONENT16 => [16, 0],
        DEPTH_COMPONENT24 => [24, 0],
        DEPTH_COMPONENT32F => [32, 0],
        DEPTH_STENCIL | DEPTH24_STENCIL8 => [24, 8],
        DEPTH32F_STENCIL8 => [32, 8],
        STENCIL_INDEX8 => [0, 8],
        _ => [0, 0],
    }
}
fn slots(attachment: i32) -> Option<std::ops::RangeInclusive<usize>> {
    Some(match attachment {
        COLOR_ATTACHMENT0..=COLOR_ATTACHMENT3 => {
            let n = (attachment - COLOR_ATTACHMENT0) as usize;
            n..=n
        }
        DEPTH_ATTACHMENT => D..=D,
        STENCIL_ATTACHMENT => S..=S,
        DEPTH_STENCIL_ATTACHMENT => D..=S,
        _ => return None,
    })
}
#[derive(Default)]
pub(super) struct Images {
    pub(super) float_color: Option<Value>,
    compressed: [Option<Value>; 3],
    pub(super) flip: bool,
    pub(super) premultiply: bool,
    pub(super) raw_colors: bool,
    no_read: bool,
    no_draw: bool,
    samplers: Pool<SamplerState>,
    bound_samplers: [Option<usize>; shader::COMBINED_UNITS],
    pub(super) textures: Pool<Image>,
    pub(super) renderbuffers: Pool<Image>,
    pub(super) frames: Pool<Frame>,
    pub(super) texture: Option<usize>,
    pub(super) active: usize,
    units: [Option<usize>; shader::COMBINED_UNITS],
    other_units: [[Option<usize>; 3]; shader::COMBINED_UNITS],
    pub(super) renderbuffer: Option<usize>,
    pub(super) read: Option<usize>,
    pub(super) draw: Option<usize>,
}
#[derive(Default)]
pub(super) struct Image {
    // Only renderbuffers and root textures have wrappers. Native bindings
    // and attachments keep the wrapper alive for identity queries.
    owner: Option<WeakObject>,
    bound: bool,
    deleted: bool,
    immutable: bool,
    level_count: usize,
    // Level zero lives in the object itself. Allocate the other descriptors
    // lazily, even when an attachment names a level before its definition.
    levels: Vec<Image>,
    target: i32,
    layers: std::collections::BTreeMap<(usize, usize), Image>,
    slices: usize,
    format: i32,
    storage: Option<Surface>,
    params: std::collections::HashMap<i32, i32>,
    lod: [Option<f32>; 2],
}
#[derive(Default)]
struct SamplerState {
    deleted: bool,
    params: std::collections::HashMap<i32, i32>,
    lod: [Option<f32>; 2],
}
pub(super) struct Frame {
    owner: Option<WeakObject>,
    bound: bool,
    deleted: bool,
    attachments: [Option<Attachment>; 6],
    read: i32,
    draw: [i32; 4],
}
impl Default for Frame {
    fn default() -> Self {
        Self {
            bound: false,
            deleted: false,
            owner: None,
            attachments: [None; 6],
            read: COLOR_ATTACHMENT0,
            draw: [COLOR_ATTACHMENT0, NONE, NONE, NONE],
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Attachment {
    Texture(usize, usize),
    Layer(usize, usize, usize),
    Renderbuffer(usize),
}
impl Attachment {
    fn view(i: usize, level: usize, layer: usize) -> Self {
        if layer == 0 {
            Self::Texture(i, level)
        } else {
            Self::Layer(i, level, layer)
        }
    }
    fn base(self) -> Self {
        match self {
            Self::Texture(i, _) | Self::Layer(i, _, _) => Self::Texture(i, 0),
            other => other,
        }
    }
}
impl Image {
    fn cube_complete(&self, level: usize) -> bool {
        if level > self.levels.len() {
            return false;
        }
        let first = self.level(level);
        let Some(surface) = &first.storage else {
            return false;
        };
        let [w, h] = surface.size;
        w != 0
            && w == h
            && (1..6).all(|face| {
                self.layers.get(&(level, face)).is_some_and(|image| {
                    formats::same_format(first.format, image.format)
                        && image
                            .storage
                            .as_ref()
                            .is_some_and(|s| s.size == surface.size)
                })
            })
    }

    fn complete_chain(&self, base: usize, max: usize, attached: usize) -> bool {
        if base > self.levels.len() {
            return false;
        }
        let first = self.level(base);
        let Some(surface) = &first.storage else {
            return false;
        };
        let [mut w, mut h] = surface.size;
        if w == 0 || h == 0 {
            return false;
        }
        let mut depth = if self.target == TEXTURE_3D {
            first.slices
        } else {
            1
        };
        let end = max.min(base + w.max(h).max(depth).ilog2() as usize);
        if attached > end || end > self.levels.len() {
            return false;
        }
        for level in base..=end {
            let image = self.level(level);
            if !formats::same_format(image.format, first.format)
                || self.target == TEXTURE_CUBE_MAP && !self.cube_complete(level)
                || image.storage.as_ref().is_none_or(|s| s.size != [w, h])
                || self.target == TEXTURE_3D && image.slices != depth
                || self.target == TEXTURE_2D_ARRAY && image.slices != first.slices
            {
                return false;
            }
            w = (w / 2).max(1);
            h = (h / 2).max(1);
            depth = (depth / 2).max(1);
        }
        true
    }
    fn level(&self, k: usize) -> &Self {
        if k == 0 {
            self
        } else {
            &self.levels[k - 1]
        }
    }
    fn level_mut(&mut self, k: usize) -> &mut Self {
        if k == 0 {
            return self;
        }
        if k > self.levels.len() {
            self.levels.resize_with(k, Self::default)
        }
        &mut self.levels[k - 1]
    }
    fn bytes(&self) -> usize {
        self.storage.as_ref().map_or(0, |s| {
            (s.rgba.len() + s.blocks.len() + s.words.len() * 16) * (1 + s.extra.len())
        })
    }
    fn total(&self) -> usize {
        self.bytes()
            + self
                .levels
                .iter()
                .chain(self.layers.values())
                .map(Self::bytes)
                .sum::<usize>()
    }
}
fn face(target: i32) -> Option<usize> {
    (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z)
        .contains(&target)
        .then(|| (target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize)
}
fn binding_slot(target: i32) -> Option<usize> {
    match target {
        TEXTURE_CUBE_MAP => Some(0),
        TEXTURE_3D => Some(1),
        TEXTURE_2D_ARRAY => Some(2),
        _ => None,
    }
}
impl Owned for Image {
    fn owner(&self) -> Option<&WeakObject> {
        self.owner.as_ref()
    }
}
impl Owned for Frame {
    fn owner(&self) -> Option<&WeakObject> {
        self.owner.as_ref()
    }
}
// A 256-layer 256 x 256 array with a complete RGBA8 mip chain
// occupies just over 85 MiB. Charge even shared layers at full size.
const IMAGE_BUDGET: usize = 96 * 1024 * 1024;

impl Pool<Image> {
    fn collect_images(&mut self, live: &[bool; 1024]) -> Option<usize> {
        let mut free = None;
        for (i, (wrapper, image)) in self.0.iter_mut().enumerate() {
            if live[i] {
                continue;
            }
            *wrapper = Undefined;
            if image.owner().and_then(WeakObject::upgrade).is_none() {
                *image = Image::default();
                free = Some(i);
            }
        }
        free
    }
}

impl Images {
    fn collect_frames(&mut self) -> Option<usize> {
        // An unbound FBO can still be rebound by its wrapper. Once that
        // wrapper dies, its attachments must no longer pin deleted images.
        let mut free = None;
        let mut detached = Vec::new();
        for (i, (wrapper, frame)) in self.frames.0.iter_mut().enumerate() {
            if Some(i) == self.draw || Some(i) == self.read {
                continue;
            }
            *wrapper = Undefined;
            if frame.owner().and_then(WeakObject::upgrade).is_none() {
                detached.extend(std::mem::take(&mut frame.attachments).into_iter().flatten());
                free = Some(i);
            }
        }
        for image in detached {
            self.release_detached(image);
        }
        free
    }
    fn create_frame(&mut self, ctx: &mut Ctx, error: &mut i32) -> Js {
        let slot = self.collect_frames().unwrap_or(self.frames.0.len());
        let wrapper = if slot == self.frames.0.len() {
            self.frames
                .add(ctx, "WebGLFramebuffer", Frame::default(), error)?
        } else {
            let wrapper = instance(ctx, "WebGLFramebuffer")?;
            self.frames.0[slot] = (wrapper.clone(), Frame::default());
            wrapper
        };
        if !matches!(wrapper, Null) {
            self.frames[slot].owner = WeakObject::new(&wrapper);
        }
        Ok(wrapper)
    }
    fn collect_images(&mut self) -> (Option<usize>, Option<usize>) {
        self.collect_frames();
        let mut live = [false; 1024];
        let mut renderbuffers = [false; 1024];
        if let Some(i) = self.renderbuffer {
            renderbuffers[i] = true;
        }
        for (i, unit) in self.units.iter().enumerate() {
            if let Some(index) = if i == self.active {
                self.texture
            } else {
                *unit
            } {
                live[index] = true;
            }
        }
        for &index in self.other_units.iter().flatten().flatten() {
            live[index] = true;
        }
        for (_, frame) in &self.frames.0 {
            for image in frame.attachments.iter().flatten() {
                match *image {
                    Attachment::Renderbuffer(i) => renderbuffers[i] = true,
                    Attachment::Texture(i, _) | Attachment::Layer(i, _, _) => live[i] = true,
                }
            }
        }
        (
            self.textures.collect_images(&live),
            self.renderbuffers.collect_images(&renderbuffers),
        )
    }

    fn create_image(&mut self, ctx: &mut Ctx, texture: bool, error: &mut i32) -> Js {
        let (tex, rb) = self.collect_images();
        let (pool, free, name) = if texture {
            (&mut self.textures, tex, "WebGLTexture")
        } else {
            (&mut self.renderbuffers, rb, "WebGLRenderbuffer")
        };
        let slot = free.unwrap_or(pool.0.len());
        let wrapper = if free.is_some() {
            let value = instance(ctx, name)?;
            pool.0[slot].0 = value.clone();
            value
        } else {
            pool.add(ctx, name, Image::default(), error)?
        };
        if !matches!(wrapper, Null) {
            pool[slot].owner = WeakObject::new(&wrapper);
        }
        Ok(wrapper)
    }

    fn create_sampler(&mut self, ctx: &mut Ctx, error: &mut i32) -> Js {
        self.samplers.add_reusing(
            ctx,
            "WebGLSampler",
            SamplerState::default(),
            error,
            |i, _| self.bound_samplers.contains(&Some(i)),
        )
    }

    pub(super) fn sampler_binding(&self) -> Value {
        self.samplers.value(self.bound_samplers[self.active])
    }
    pub(super) fn bound(&self, target: i32) -> Option<usize> {
        if target == TEXTURE_2D {
            self.texture
        } else {
            self.other_units[self.active][binding_slot(target)?]
        }
    }
    fn image(&self, id: Attachment) -> &Image {
        match id {
            Attachment::Layer(i, k, z) => &self.textures[i].layers[&(k, z)],
            Attachment::Texture(i, k) => self.textures[i].level(k),
            Attachment::Renderbuffer(i) => &self.renderbuffers[i],
        }
    }
    fn image_mut(&mut self, id: Attachment) -> &mut Image {
        match id {
            Attachment::Layer(i, k, z) => self.textures[i].layers.entry((k, z)).or_default(),
            Attachment::Texture(i, k) => self.textures[i].level_mut(k),
            Attachment::Renderbuffer(i) => &mut self.renderbuffers[i],
        }
    }
    fn release_detached(&mut self, id: Attachment) {
        let base = id.base();
        if self.image(base).deleted
            && !self
                .frames
                .0
                .iter()
                .any(|(_, f)| f.attachments.iter().flatten().any(|a| a.base() == base))
        {
            let image = self.image_mut(base);
            image.storage = None;
            image.levels.clear();
            image.layers.clear();
        }
    }
    fn target(&self, target: i32) -> Result<Option<usize>, i32> {
        match target {
            FRAMEBUFFER | DRAW_FRAMEBUFFER => Ok(self.draw),
            READ_FRAMEBUFFER => Ok(self.read),
            _ => Err(INVALID_ENUM),
        }
    }
    fn renderable(&self, format: i32) -> bool {
        formats::renderable(format)
            || self.float_color.is_some() && formats::float_renderable(format)
    }
    fn status(&self, id: Option<usize>) -> i32 {
        let Some(i) = id else {
            return FRAMEBUFFER_COMPLETE;
        };
        let attachments = &self.frames[i].attachments;
        if attachments.iter().all(Option::is_none) {
            return FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
        }
        let mut dimensions = None;
        let mut samples = None;
        for (slot, id) in attachments.iter().enumerate() {
            let Some(id) = *id else { continue };
            let image = self.image(id);
            let bits = plane_bits(image.format);
            if image.storage.as_ref().is_none_or(|s| s.size.contains(&0))
                || match slot {
                    D => bits[0] == 0,
                    S => bits[1] == 0,
                    _ => bits != [0, 0] || !self.renderable(image.format),
                }
            {
                return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
            let surface = image.storage.as_ref().unwrap();
            if samples
                .replace(surface.sample_count())
                .is_some_and(|other| other != surface.sample_count())
            {
                return FRAMEBUFFER_INCOMPLETE_MULTISAMPLE;
            }
            let size = surface.size;
            if let Attachment::Texture(i, k) | Attachment::Layer(i, k, _) = id {
                let root = &self.textures[i];
                // Mutable textures above the base level require a complete
                // mipmap chain, regardless of the current sampling filter.
                if !root.immutable {
                    let base = root.params.get(&TEXTURE_BASE_LEVEL).copied().unwrap_or(0) as usize;
                    let max = root.params.get(&TEXTURE_MAX_LEVEL).copied().unwrap_or(1000) as usize;
                    if k < base || k > max || k > base && !root.complete_chain(base, max, k) {
                        return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
                    }
                }
                if root.target == TEXTURE_CUBE_MAP && !root.cube_complete(k) {
                    return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
                }
            }
            if dimensions
                .replace(size)
                .is_some_and(|previous| previous != size)
            {
                return FRAMEBUFFER_INCOMPLETE_DIMENSIONS;
            }
            if slot < D && attachments[..slot].contains(&Some(id)) {
                return FRAMEBUFFER_UNSUPPORTED;
            }
        }
        if attachments[D].is_some() && attachments[S].is_some() && attachments[D] != attachments[S]
        {
            return FRAMEBUFFER_UNSUPPORTED;
        }
        FRAMEBUFFER_COMPLETE
    }
    pub(super) fn sample_count(&self, id: Option<usize>) -> usize {
        id.and_then(|i| {
            self.frames[i]
                .attachments
                .iter()
                .flatten()
                .find_map(|&a| self.image(a).storage.as_ref())
        })
        .map_or(0, Surface::sample_count)
    }
    fn extent(&self, i: usize) -> [usize; 2] {
        self.frames[i]
            .attachments
            .iter()
            .flatten()
            .filter_map(|&id| self.image(id).storage.as_ref())
            .fold([usize::MAX; 2], |size, s| {
                [size[0].min(s.size[0]), size[1].min(s.size[1])]
            })
    }
    fn plane(&self, i: usize) -> Option<Attachment> {
        let a = &self.frames[i].attachments;
        a[D].or(a[S])
    }
    pub(super) fn read_mode(&self) -> i32 {
        self.read
            .map_or(if self.no_read { NONE } else { BACK }, |i| {
                self.frames[i].read
            })
    }
    pub(super) fn draw_mode(&self, index: usize) -> i32 {
        self.draw.map_or(
            if self.no_draw || index != 0 {
                NONE
            } else {
                BACK
            },
            |i| self.frames[i].draw[index],
        )
    }
    fn source(&self) -> Option<Attachment> {
        let f = &self.frames[self.read?];
        f.attachments
            .get((f.read - COLOR_ATTACHMENT0) as usize)
            .copied()
            .flatten()
    }
    fn used(&self) -> usize {
        self.textures
            .0
            .iter()
            .chain(&self.renderbuffers.0)
            .map(|(_, img)| img.total())
            .sum()
    }
    // Replacement may happen long after object creation. Under pressure,
    // drop unreachable framebuffer attachments before rejecting the request.
    // The image being replaced is pinned by its current binding.
    fn fits(&mut self, previous: usize, requested: u64) -> bool {
        let Some(remaining) = (IMAGE_BUDGET as u64).checked_sub(requested) else {
            return false;
        };
        if (self.used() - previous) as u64 <= remaining {
            return true;
        }
        self.collect_images();
        (self.used() - previous) as u64 <= remaining
    }

    fn allocate(
        &mut self,
        id: Attachment,
        size: [usize; 2],
        format: i32,
        immutable: bool,
    ) -> Result<(), i32> {
        if self.image(id.base()).immutable && !immutable {
            return Err(INVALID_OPERATION);
        }
        self.image_mut(id);
        if !self.fits(
            self.image(id).bytes(),
            compressed::storage_bytes(format, size) as u64,
        ) {
            return Err(OUT_OF_MEMORY);
        }
        let compressed = self.compressed_format(format);
        let mut s = if compressed {
            let mut surface = Surface::new([0, 0]);
            surface.size = size;
            surface.blocks = Rc::new(vec![0; compressed::storage_bytes(format, size)]);
            surface
        } else {
            Surface::new(size)
        };
        let [d, st] = plane_bits(format);
        s.planes = Planes::new(size, d, st);
        if d + st > 0 {
            s.channels = 0;
            s.bits = [0; 4]
        } else {
            let format = compressed::decoded(format);
            let info = formats::describe(format).ok_or(INVALID_ENUM)?;
            s.srgb = formats::srgb(format);
            s.class = info.class;
            s.channels = info.components;
            s.bits = info.bits;
            if matches!(format, ALPHA | 0x1909 | 0x190a) {
                s.channels = 4;
                s.bits = [8; 4]
            }
            if !compressed && info.wide() {
                let alpha = if s.channels == 4 {
                    0
                } else if s.class.integer() {
                    1
                } else {
                    1f32.to_bits()
                };
                s.words = vec![[0, 0, 0, alpha]; size[0] * size[1]];
            }
            if s.channels < 4 || format == 0x1909 {
                for pixel in Rc::make_mut(&mut s.rgba).as_chunks_mut::<4>().0 {
                    pixel[3] = if s.class.integer() { 1 } else { 255 }
                }
            }
        }
        let image = self.image_mut(id);
        image.format = format;
        image.storage = Some(s);
        image.immutable = immutable;
        Ok(())
    }
}
impl Gl {
    pub(in super::super) fn complete(&self, read: bool) -> bool {
        self.v2.as_ref().is_none_or(|v| {
            let imgs = &v.images;
            imgs.status(if read { imgs.read } else { imgs.draw }) == FRAMEBUFFER_COMPLETE
        })
    }
    pub(in super::super) fn attachment_bits(&self) -> [i32; 2] {
        let Some(imgs) = self.v2.as_ref().map(|v| &v.images) else {
            return [32, 0];
        };
        let Some(i) = imgs.draw else {
            return self.surface.planes.bits;
        };
        std::array::from_fn(|k| {
            imgs.frames[i].attachments[D + k].map_or(0, |id| plane_bits(imgs.image(id).format)[k])
        })
    }
    pub(in super::super) fn clear_planes(
        &mut self,
        mut depth: Option<f32>,
        mut stencil: Option<i32>,
    ) {
        if depth.is_none() && stencil.is_none() || self.v2.as_ref().is_some_and(|v| v.discard()) {
            return;
        }
        let state = self.surface.tests;
        let [l, b, r, t] = self.surface.bounds_for(self.draw_extent());
        let surface = if let Some(imgs) = self
            .v2
            .as_mut()
            .map(|v| &mut v.images)
            .filter(|v| v.draw.is_some())
        {
            let i = imgs.draw.unwrap();
            if imgs.frames[i].attachments[D].is_none() {
                depth = None
            }
            if imgs.frames[i].attachments[S].is_none() {
                stencil = None
            }
            let Some(id) = imgs.plane(i) else { return };
            let Some(surface) = imgs.image_mut(id).storage.as_mut() else {
                return;
            };
            surface
        } else {
            &mut self.surface
        };
        for k in 0..=surface.extra.len() {
            let planes = &mut surface.sample_mut(k).planes;
            for y in b..t {
                for x in l..r {
                    planes.clear(x, y, depth, stencil, state)
                }
            }
        }
    }
    fn draw_extent(&self) -> [usize; 2] {
        self.v2
            .as_ref()
            .and_then(|v| v.images.draw.map(|i| v.images.extent(i)))
            .unwrap_or(self.surface.size)
    }
    pub(in super::super) fn draw_targets(&self) -> [bool; 4] {
        let Some(v) = &self.v2 else {
            return [true, false, false, false];
        };
        let imgs = &v.images;
        let Some(i) = imgs.draw else {
            return [!imgs.no_draw, false, false, false];
        };
        std::array::from_fn(|k| {
            imgs.draw_mode(k) != NONE && imgs.frames[i].attachments[k].is_some()
        })
    }
    pub(in super::super) fn rasterize(
        &mut self,
        slot: usize,
        commit: bool,
        mut run: impl FnMut(&mut Surface) -> bool,
    ) -> bool {
        let Some(imgs) = self.v2.as_mut().map(|v| &mut v.images) else {
            return run(&mut self.surface);
        };
        let Some(i) = imgs.draw else {
            return self.surface.rasterize_canvas(imgs.no_draw, run);
        };
        let a = imgs.frames[i].attachments;
        let plane = imgs.plane(i);
        let color = a[slot].filter(|_| imgs.draw_mode(slot) != NONE);
        let Some(id) = color.or(plane) else {
            return true;
        };
        let rect = self.surface.bounds_for(imgs.extent(i));
        // Temporarily lend the depth/stencil samples to the rasterizer. The
        // owning image can be attached to several different framebuffers.
        let separate = plane.filter(|&p| p != id);
        let samples = imgs.image(id).storage.as_ref().unwrap().extra.len() + 1;
        for k in 0..samples {
            let tests = self.surface.tests;
            if samples > 1
                && tests.coverage_enabled
                && ((k as f32 >= (tests.coverage * samples as f32).round()) ^ tests.invert)
            {
                continue;
            }
            // Each color pass starts from the same pre-draw depth and stencil.
            // Only the final pass commits its depth/stencil writes.
            let samples = separate.map(|p| {
                let planes = &mut imgs
                    .image_mut(p)
                    .storage
                    .as_mut()
                    .unwrap()
                    .sample_mut(k)
                    .planes;
                if commit {
                    std::mem::take(planes)
                } else {
                    planes.clone()
                }
            });
            let dst = imgs.image_mut(id).storage.as_mut().unwrap().sample_mut(k);
            if let Some(samples) = samples {
                dst.planes = samples
            }
            dst.scissor = Some([rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]]);
            dst.viewport = self.surface.viewport;
            dst.blend = self.surface.blend;
            dst.depth_test = self.surface.depth_test && a[D].is_some();
            dst.tests = self.surface.tests;
            dst.tests.stencil &= a[S].is_some();
            let result = run(dst);
            if let Some(p) = separate {
                let samples = std::mem::take(&mut dst.planes);
                if commit {
                    imgs.image_mut(p)
                        .storage
                        .as_mut()
                        .unwrap()
                        .sample_mut(k)
                        .planes = samples;
                }
            }
            if !result {
                return false;
            }
        }
        true
    }
    pub(in super::super) fn color_bits(&self, k: usize) -> u8 {
        let Some(imgs) = self.v2.as_ref().map(|v| &v.images) else {
            return 8;
        };
        let Some(i) = imgs.draw else {
            return self.surface.bits[k];
        };
        imgs.frames[i].attachments[0]
            .and_then(|a| imgs.image(a).storage.as_ref())
            .map_or(0, |s| s.bits[k])
    }
    pub(in super::super) fn read_surface(&self) -> Option<&Surface> {
        let Some(v) = &self.v2 else {
            return Some(&self.surface);
        };
        let imgs = &v.images;
        match imgs.read_mode() {
            NONE => None,
            BACK => Some(&self.surface),
            _ => imgs.image(imgs.source()?).storage.as_ref(),
        }
    }
    pub(in super::super) fn draw_surface(&mut self, index: usize) -> Option<&mut Surface> {
        let Some(v) = &mut self.v2 else {
            return (index == 0).then_some(&mut self.surface);
        };
        let imgs = &mut v.images;
        match imgs.draw_mode(index) {
            NONE => return None,
            BACK => return Some(&mut self.surface),
            _ => (),
        }
        let id = imgs.frames[imgs.draw?].attachments[index]?;
        let rect = self.surface.bounds_for(imgs.extent(imgs.draw?));
        let s = imgs.image_mut(id).storage.as_mut()?;
        s.tests = self.surface.tests;
        s.blend = self.surface.blend;
        s.viewport = self.surface.viewport;
        s.scissor = Some([rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]]);
        s.clear_color = self.surface.clear_color;
        // A color-only framebuffer has no depth attachment.
        s.depth_test = false;
        Some(s)
    }
    pub(super) fn image_call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        // Check the DOM source before validating texture bindings, storage
        // or bounds. Even a failed upload must reject a tainted source.
        if matches!(
            (op, args.len()),
            ("texImage2D", 6 | 9)
                | ("texSubImage2D", 7 | 9)
                | ("texImage3D", 10)
                | ("texSubImage3D", 11)
        ) {
            let src = args.last().unwrap();
            if src.as_obj().is_some() && !is_view(ctx, src)? {
                dom::decoded(ctx, src)?;
                let drawing = ctx.member_get(src, "__ctx2d")?;
                if pixels::restricted(ctx, &drawing) {
                    return Err(exception(
                        ctx,
                        "SecurityError",
                        "Canvas pixels are not origin-clean",
                    ));
                }
            }
        }
        let a = arg(args, 0);
        let b = arg(args, 1);
        let n = |ctx: &mut Ctx, i| ctx.coerce_number(arg(args, i)).map(int);
        let current = std::ptr::from_ref(self);
        let state = self.v2.as_mut().unwrap();
        let unpack = state.unpack();
        let conflict = unpack.is_some_and(|id| state.has_feedback_buffer(id));
        let imgs = &mut state.images;
        match op {
            "pixelStorei" => {
                let [param, value] = values(ctx, args)?.map(int);
                match param {
                    PACK_ALIGNMENT | UNPACK_ALIGNMENT if !matches!(value, 1 | 2 | 4 | 8) => {
                        return self.fail(INVALID_VALUE)
                    }
                    PACK_ALIGNMENT => state.pack_params.alignment = Some(value as usize),
                    UNPACK_ALIGNMENT => state.unpack_params.alignment = Some(value as usize),
                    PACK_ROW_LENGTH | PACK_SKIP_ROWS | PACK_SKIP_PIXELS | UNPACK_ROW_LENGTH
                    | UNPACK_SKIP_ROWS | UNPACK_SKIP_PIXELS | UNPACK_IMAGE_HEIGHT
                    | UNPACK_SKIP_IMAGES
                        if value < 0 =>
                    {
                        return self.fail(INVALID_VALUE)
                    }
                    PACK_ROW_LENGTH => state.pack_params.row_length = value as usize,
                    PACK_SKIP_ROWS => state.pack_params.skip_rows = value as usize,
                    PACK_SKIP_PIXELS => state.pack_params.skip_pixels = value as usize,
                    UNPACK_ROW_LENGTH => state.unpack_params.row_length = value as usize,
                    UNPACK_SKIP_ROWS => state.unpack_params.skip_rows = value as usize,
                    UNPACK_SKIP_PIXELS => state.unpack_params.skip_pixels = value as usize,
                    UNPACK_IMAGE_HEIGHT => state.image_height = value as usize,
                    UNPACK_SKIP_IMAGES => state.skip_images = value as usize,
                    UNPACK_FLIP_Y_WEBGL => imgs.flip = value != 0,
                    UNPACK_PREMULTIPLY_ALPHA_WEBGL => imgs.premultiply = value != 0,
                    UNPACK_COLORSPACE_CONVERSION_WEBGL
                        if matches!(value, NONE | BROWSER_DEFAULT_WEBGL) =>
                    {
                        imgs.raw_colors = value == NONE
                    }
                    _ => return self.fail(INVALID_ENUM),
                }
            }
            "activeTexture" => {
                let unit = n(ctx, 0)?.wrapping_sub(TEXTURE0) as usize;
                if unit >= imgs.units.len() {
                    return self.fail(INVALID_ENUM);
                }
                imgs.units[imgs.active] = imgs.texture;
                imgs.active = unit;
                imgs.texture = imgs.units[unit];
            }
            "invalidateFramebuffer" | "invalidateSubFramebuffer" => {
                let Ok(frame) = imgs.target(n(ctx, 0)?) else {
                    return self.fail(INVALID_ENUM);
                };
                if op == "invalidateSubFramebuffer" && (n(ctx, 4)? < 0 || n(ctx, 5)? < 0) {
                    return self.fail(INVALID_VALUE);
                }
                let len = ctx.member_get(b, "length")?.as_num_opt().unwrap_or(0.) as usize;
                if len > MAX_BYTES / 4 {
                    return self.fail(OUT_OF_MEMORY);
                }
                for i in 0..len {
                    let entry = ctx.member_get(b, &i.to_string())?;
                    let attachment = int(ctx.coerce_number(&entry)?);
                    if (COLOR_ATTACHMENT0 + 4..COLOR_ATTACHMENT0 + 32).contains(&attachment) {
                        return self.fail(INVALID_OPERATION);
                    }
                    let valid = if frame.is_some() {
                        matches!(
                            attachment,
                            COLOR_ATTACHMENT0
                                ..=COLOR_ATTACHMENT3
                                    | DEPTH_ATTACHMENT
                                    | STENCIL_ATTACHMENT
                                    | DEPTH_STENCIL_ATTACHMENT
                        )
                    } else {
                        matches!(attachment, COLOR | DEPTH | STENCIL)
                    };
                    if !valid {
                        return self.fail(INVALID_ENUM);
                    }
                }
                // Invalidation is a hint. Retain initialized CPU storage.
            }
            "getRenderbufferParameter" => {
                if n(ctx, 0)? != RENDERBUFFER {
                    return self.fail(INVALID_ENUM);
                }
                let Some(i) = imgs.renderbuffer else {
                    return self.fail(INVALID_OPERATION);
                };
                let image = &imgs.renderbuffers[i];
                let surface = image.storage.as_ref();
                let value = match n(ctx, 1)? {
                    RENDERBUFFER_WIDTH => surface.map_or(0, |s| s.size[0] as i32),
                    RENDERBUFFER_HEIGHT => surface.map_or(0, |s| s.size[1] as i32),
                    RENDERBUFFER_INTERNAL_FORMAT => {
                        if surface.is_some() {
                            image.format
                        } else {
                            0x8056
                        }
                    }
                    key @ RENDERBUFFER_RED_SIZE..=RENDERBUFFER_ALPHA_SIZE => surface
                        .map_or(0, |s| {
                            i32::from(s.bits[(key - RENDERBUFFER_RED_SIZE) as usize])
                        }),
                    RENDERBUFFER_DEPTH_SIZE => plane_bits(image.format)[0],
                    RENDERBUFFER_STENCIL_SIZE => plane_bits(image.format)[1],
                    RENDERBUFFER_SAMPLES => surface.map_or(0, |s| s.sample_count() as i32),
                    _ => return self.fail(INVALID_ENUM),
                };
                return Ok(Num(value.into()));
            }
            "getFramebufferAttachmentParameter" => {
                let Ok(frame) = imgs.target(n(ctx, 0)?) else {
                    return self.fail(INVALID_ENUM);
                };
                let attachment = n(ctx, 1)?;
                let key = n(ctx, 2)?;
                let mut level = 0;
                let mut layer = 0;
                let mut cube_face = 0;
                let (kind, object, surface) = if let Some(i) = frame {
                    let entry = match attachment {
                        COLOR_ATTACHMENT0..=COLOR_ATTACHMENT3 => {
                            imgs.frames[i].attachments[(attachment - COLOR_ATTACHMENT0) as usize]
                        }
                        DEPTH_ATTACHMENT => imgs.frames[i].attachments[D],
                        STENCIL_ATTACHMENT => imgs.frames[i].attachments[S],
                        DEPTH_STENCIL_ATTACHMENT => {
                            let a = imgs.frames[i].attachments;
                            if a[D].map(Attachment::base) != a[S].map(Attachment::base)
                                || key == FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE
                            {
                                self.fail(INVALID_OPERATION)?;
                                return Ok(Null);
                            }
                            a[D]
                        }
                        _ => return self.fail(INVALID_ENUM),
                    };
                    match entry {
                        Some(view @ (Attachment::Texture(j, k) | Attachment::Layer(j, k, _))) => {
                            level = k;
                            let z = if let Attachment::Layer(_, _, z) = view {
                                z as i32
                            } else {
                                0
                            };
                            if imgs.textures[j].target == TEXTURE_CUBE_MAP {
                                cube_face = TEXTURE_CUBE_MAP_POSITIVE_X + z
                            } else {
                                layer = z
                            }
                            (
                                TEXTURE,
                                imgs.textures.value(Some(j)),
                                imgs.image(view).storage.as_ref(),
                            )
                        }
                        Some(Attachment::Renderbuffer(j)) => (
                            RENDERBUFFER,
                            imgs.renderbuffers.value(Some(j)),
                            imgs.renderbuffers[j].storage.as_ref(),
                        ),
                        None => (NONE, Null, None),
                    }
                } else {
                    match attachment {
                        BACK => (FRAMEBUFFER_DEFAULT, Null, Some(&self.surface)),
                        DEPTH | STENCIL => {
                            let bit = usize::from(attachment == STENCIL);
                            (
                                if self.surface.planes.bits[bit] > 0 {
                                    FRAMEBUFFER_DEFAULT
                                } else {
                                    NONE
                                },
                                Null,
                                None,
                            )
                        }
                        _ => return self.fail(INVALID_ENUM),
                    }
                };
                let value = match key {
                    FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => kind,
                    FRAMEBUFFER_ATTACHMENT_OBJECT_NAME if frame.is_some() => return Ok(object),
                    _ if kind == NONE => return self.fail(INVALID_OPERATION),
                    FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL if kind == TEXTURE => level as i32,
                    FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE if kind == TEXTURE => cube_face,
                    FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER if kind == TEXTURE => layer,
                    FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING => {
                        if surface.is_some_and(|s| s.srgb) {
                            SRGB
                        } else {
                            LINEAR
                        }
                    }
                    FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE => {
                        if let Some(s) = surface
                            .filter(|s| s.class.integer() || s.class == formats::Class::Float)
                        {
                            s.class.read_type()
                        } else if attachment == DEPTH
                            || surface.is_some_and(|s| s.planes.bits[0] == 32)
                                && attachment == DEPTH_ATTACHMENT
                        {
                            bindings::FLOAT
                        } else {
                            UNSIGNED_NORMALIZED
                        }
                    }
                    FRAMEBUFFER_ATTACHMENT_RED_SIZE..=FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE => surface
                        .map_or(0, |s| {
                            i32::from(s.bits[(key - FRAMEBUFFER_ATTACHMENT_RED_SIZE) as usize])
                        }),
                    FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE if attachment == DEPTH => 32,
                    FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE => surface.map_or(0, |s| s.planes.bits[0]),
                    FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE if attachment == STENCIL => 8,
                    FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE => surface.map_or(0, |s| s.planes.bits[1]),
                    _ => return self.fail(INVALID_ENUM),
                };
                return Ok(Num(value.into()));
            }
            "readBuffer" => {
                let mode = n(ctx, 0)?;
                if mode != NONE
                    && mode != BACK
                    && !(COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 32).contains(&mode)
                {
                    return self.fail(INVALID_ENUM);
                }
                if let Some(i) = imgs.read {
                    if mode != NONE && !(COLOR_ATTACHMENT0..=COLOR_ATTACHMENT3).contains(&mode) {
                        return self.fail(INVALID_OPERATION);
                    }
                    imgs.frames[i].read = mode;
                } else {
                    if !matches!(mode, NONE | BACK) {
                        return self.fail(INVALID_OPERATION);
                    }
                    imgs.no_read = mode == NONE;
                }
            }
            "drawBuffers" => {
                let len = ctx.member_get(a, "length")?.as_num_opt().unwrap_or(0.) as usize;
                if imgs.draw.is_none() && len != 1 {
                    return self.fail(INVALID_OPERATION);
                }
                if len > 4 {
                    return self.fail(INVALID_VALUE);
                }
                let mut modes = [NONE; 4];
                for (j, slot) in modes.iter_mut().take(len).enumerate() {
                    let value = ctx.member_get(a, &j.to_string())?;
                    let mode = int(ctx.coerce_number(&value)?);
                    if mode != NONE
                        && mode != BACK
                        && !(COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 32).contains(&mode)
                    {
                        return self.fail(INVALID_ENUM);
                    }
                    let allowed = if imgs.draw.is_some() {
                        COLOR_ATTACHMENT0 + j as i32
                    } else {
                        BACK
                    };
                    if mode != NONE && mode != allowed {
                        return self.fail(INVALID_OPERATION);
                    }
                    *slot = mode;
                }
                if let Some(i) = imgs.draw {
                    imgs.frames[i].draw = modes
                } else {
                    imgs.no_draw = modes[0] == NONE
                }
            }
            "createFramebuffer" => return imgs.create_frame(ctx, &mut self.error),
            "createTexture" | "createRenderbuffer" => {
                return imgs.create_image(ctx, op == "createTexture", &mut self.error)
            }
            "bindFramebuffer" => {
                let target = n(ctx, 0)?;
                if imgs.target(target).is_err() {
                    return self.fail(INVALID_ENUM);
                }
                let id = if matches!(b, Null) {
                    None
                } else {
                    let Some(i) = imgs
                        .frames
                        .locate(ctx, b)
                        .filter(|&i| !imgs.frames[i].deleted)
                    else {
                        return self.fail(INVALID_OPERATION);
                    };
                    imgs.frames[i].bound = true;
                    Some(i)
                };
                if target != READ_FRAMEBUFFER {
                    imgs.draw = id
                }
                if target != DRAW_FRAMEBUFFER {
                    imgs.read = id
                }
            }
            "isFramebuffer" | "deleteFramebuffer" => {
                let id = imgs.frames.locate(ctx, a);
                if op == "isFramebuffer" {
                    return Ok(Bool(
                        id.is_some_and(|i| imgs.frames[i].bound && !imgs.frames[i].deleted),
                    ));
                }
                if let Some(i) = id {
                    imgs.frames[i].deleted = true;
                    for image in std::mem::take(&mut imgs.frames[i].attachments)
                        .into_iter()
                        .flatten()
                    {
                        imgs.release_detached(image);
                    }
                    if imgs.draw == id {
                        imgs.draw = None
                    }
                    if imgs.read == id {
                        imgs.read = None
                    }
                } else if !matches!(a, Null) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "isTexture" | "isRenderbuffer" | "deleteTexture" | "deleteRenderbuffer" => {
                let texture = op.ends_with("Texture");
                let id = if texture {
                    imgs.textures
                        .locate(ctx, a)
                        .map(|i| Attachment::Texture(i, 0))
                } else {
                    imgs.renderbuffers
                        .locate(ctx, a)
                        .map(Attachment::Renderbuffer)
                };
                if op.starts_with("is") {
                    return Ok(Bool(id.is_some_and(|id| {
                        imgs.image(id).bound && !imgs.image(id).deleted
                    })));
                }
                if let Some(id) = id {
                    let image = imgs.image_mut(id);
                    if image.deleted {
                        return Ok(Undefined);
                    }
                    image.deleted = true;
                    if texture {
                        for unit in imgs.other_units.iter_mut().flatten() {
                            if unit.map(|i| Attachment::Texture(i, 0)) == Some(id) {
                                *unit = None
                            }
                        }
                        for unit in &mut imgs.units {
                            if unit.map(|i| Attachment::Texture(i, 0)) == Some(id) {
                                *unit = None
                            }
                        }
                    }
                    if texture && imgs.texture.map(|i| Attachment::Texture(i, 0)) == Some(id) {
                        imgs.texture = None
                    }
                    if !texture && imgs.renderbuffer.map(Attachment::Renderbuffer) == Some(id) {
                        imgs.renderbuffer = None
                    }
                    // Deletion only detaches the image from currently bound framebuffers.
                    for i in [imgs.read, imgs.draw].into_iter().flatten() {
                        for slot in &mut imgs.frames[i].attachments {
                            if slot.map(Attachment::base) == Some(id) {
                                *slot = None
                            }
                        }
                    }
                    imgs.release_detached(id);
                } else if !matches!(a, Null) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "bindTexture" | "bindRenderbuffer" => {
                let texture = op == "bindTexture";
                let target = n(ctx, 0)?;
                let (pool, binding) = if texture {
                    let slot = if target == TEXTURE_2D {
                        &mut imgs.texture
                    } else if let Some(slot) = binding_slot(target) {
                        &mut imgs.other_units[imgs.active][slot]
                    } else {
                        return self.fail(INVALID_ENUM);
                    };
                    (&mut imgs.textures, slot)
                } else {
                    if target != RENDERBUFFER {
                        return self.fail(INVALID_ENUM);
                    }
                    (&mut imgs.renderbuffers, &mut imgs.renderbuffer)
                };
                if matches!(b, Null) {
                    *binding = None
                } else if let Some(i) = pool.locate(ctx, b).filter(|&i| !pool[i].deleted) {
                    if pool[i].bound && pool[i].target != target {
                        return self.fail(INVALID_OPERATION);
                    }
                    pool[i].target = target;
                    pool[i].bound = true;
                    *binding = Some(i)
                } else {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "checkFramebufferStatus"
            | "framebufferTexture2D"
            | "framebufferRenderbuffer"
            | "framebufferTextureLayer" => {
                let Ok(id) = imgs.target(n(ctx, 0)?) else {
                    return self.fail(INVALID_ENUM);
                };
                if op == "checkFramebufferStatus" {
                    return Ok(Num(imgs.status(id).into()));
                }
                let Some(i) = id else {
                    return self.fail(INVALID_OPERATION);
                };
                let attachment = n(ctx, 1)?;
                let Some(slots) = slots(attachment) else {
                    return self.fail(INVALID_ENUM);
                };
                let layered = op == "framebufferTextureLayer";
                let obj = arg(args, if layered { 2 } else { 3 });
                let image = if op == "framebufferRenderbuffer" {
                    if n(ctx, 2)? != RENDERBUFFER {
                        return self.fail(INVALID_ENUM);
                    }
                    imgs.renderbuffers
                        .locate(ctx, obj)
                        .map(Attachment::Renderbuffer)
                } else if matches!(obj, Null) {
                    None
                } else {
                    let Some(j) = imgs.textures.locate(ctx, obj) else {
                        return self.fail(INVALID_OPERATION);
                    };
                    let target = imgs.textures[j].target;
                    let (level, z) = if layered {
                        if !matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) {
                            return self.fail(INVALID_OPERATION);
                        }
                        (n(ctx, 3)?, n(ctx, 4)?)
                    } else {
                        let kind = n(ctx, 2)?;
                        let face = face(kind);
                        if kind != TEXTURE_2D && face.is_none() {
                            return self.fail(INVALID_ENUM);
                        }
                        if target
                            != if face.is_some() {
                                TEXTURE_CUBE_MAP
                            } else {
                                TEXTURE_2D
                            }
                        {
                            return self.fail(INVALID_OPERATION);
                        }
                        (n(ctx, 4)?, face.unwrap_or(0) as i32)
                    };
                    if !(0..=if target == TEXTURE_3D {
                        VOLUME_SIDE.ilog2() as i32
                    } else {
                        12
                    })
                        .contains(&level)
                        || !(0..if target == TEXTURE_3D {
                            VOLUME_SIDE
                        } else {
                            ARRAY_LAYERS
                        })
                            .contains(&z)
                    {
                        return self.fail(INVALID_VALUE);
                    }
                    let view = Attachment::view(j, level as usize, z as usize);
                    imgs.image_mut(view);
                    Some(view)
                };
                if !matches!(obj, Null)
                    && image.is_none_or(|id| {
                        !imgs.image(id.base()).bound || imgs.image(id.base()).deleted
                    })
                {
                    return self.fail(INVALID_OPERATION);
                }
                for index in slots {
                    let slot = &mut imgs.frames[i].attachments[index];
                    if let Some(old) = std::mem::replace(slot, image) {
                        imgs.release_detached(old)
                    }
                }
            }
            "createSampler" => return imgs.create_sampler(ctx, &mut self.error),
            "deleteSampler" | "isSampler" => {
                let id = imgs.samplers.find(ctx, a);
                if op == "isSampler" {
                    return Ok(Bool(id.is_some_and(|i| !imgs.samplers[i].deleted)));
                }
                if let Some(i) = id {
                    imgs.samplers[i].deleted = true;
                    for unit in &mut imgs.bound_samplers {
                        if *unit == id {
                            *unit = None
                        }
                    }
                } else if !matches!(a, Null) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "bindSampler" => {
                let unit = n(ctx, 0)? as usize;
                if unit >= imgs.bound_samplers.len() {
                    return self.fail(INVALID_VALUE);
                }
                let id = imgs.samplers.find(ctx, b);
                if !matches!(b, Null) && id.is_none_or(|i| imgs.samplers[i].deleted) {
                    return self.fail(INVALID_OPERATION);
                }
                imgs.bound_samplers[unit] = id;
            }
            "texParameteri"
            | "texParameterf"
            | "getTexParameter"
            | "samplerParameteri"
            | "samplerParameterf"
            | "getSamplerParameter" => {
                let key = n(ctx, 1)?;
                let get = op.starts_with("get");
                let sampler = op.starts_with("sampler") || op == "getSamplerParameter";
                let (params, lod) = if sampler {
                    let Some(i) = imgs
                        .samplers
                        .find(ctx, a)
                        .filter(|&i| !imgs.samplers[i].deleted)
                    else {
                        return self.fail(INVALID_OPERATION);
                    };
                    let s = &mut imgs.samplers[i];
                    (&mut s.params, &mut s.lod)
                } else {
                    let target = n(ctx, 0)?;
                    if target != TEXTURE_2D && binding_slot(target).is_none() {
                        return self.fail(INVALID_ENUM);
                    }
                    let Some(i) = imgs.bound(target) else {
                        return self.fail(INVALID_OPERATION);
                    };
                    let image = &mut imgs.textures[i];
                    if get && key == TEXTURE_IMMUTABLE_FORMAT {
                        return Ok(Bool(image.immutable));
                    }
                    if get && key == TEXTURE_IMMUTABLE_LEVELS {
                        return Ok(Num(image.level_count as f64));
                    }
                    (&mut image.params, &mut image.lod)
                };
                let default = match key {
                    TEXTURE_MIN_FILTER => NEAREST_MIPMAP_LINEAR,
                    TEXTURE_MAG_FILTER => LINEAR,
                    TEXTURE_WRAP_S | TEXTURE_WRAP_T | TEXTURE_WRAP_R => REPEAT,
                    TEXTURE_COMPARE_MODE => NONE,
                    TEXTURE_COMPARE_FUNC => LEQUAL,
                    TEXTURE_BASE_LEVEL if !sampler => 0,
                    TEXTURE_MAX_LEVEL if !sampler => 1000,
                    TEXTURE_MIN_LOD | TEXTURE_MAX_LOD => {
                        let k = usize::from(key == TEXTURE_MAX_LOD);
                        if get {
                            return Ok(Num(lod[k].unwrap_or([-1000., 1000.][k]).into()));
                        }
                        let value = ctx.coerce_number(arg(args, 2))?;
                        lod[k] = Some(if op.ends_with('f') {
                            value as f32
                        } else {
                            int(value) as f32
                        });
                        return Ok(Undefined);
                    }
                    _ => return self.fail(INVALID_ENUM),
                };
                if get {
                    return Ok(Num(params.get(&key).copied().unwrap_or(default).into()));
                }
                let value = if op == "texParameterf"
                    && matches!(key, TEXTURE_BASE_LEVEL | TEXTURE_MAX_LEVEL)
                {
                    (ctx.coerce_number(arg(args, 2))? as f32).round() as i32
                } else {
                    n(ctx, 2)?
                };
                let valid = match key {
                    TEXTURE_BASE_LEVEL | TEXTURE_MAX_LEVEL => {
                        if value < 0 {
                            return self.fail(INVALID_VALUE);
                        }
                        true
                    }
                    TEXTURE_MIN_FILTER => matches!(
                        value,
                        LINEAR
                            | NEAREST
                            | NEAREST_MIPMAP_NEAREST
                            | LINEAR_MIPMAP_NEAREST
                            | NEAREST_MIPMAP_LINEAR
                            | LINEAR_MIPMAP_LINEAR
                    ),
                    TEXTURE_MAG_FILTER => matches!(value, LINEAR | NEAREST),
                    TEXTURE_COMPARE_MODE => matches!(value, NONE | COMPARE_REF_TO_TEXTURE),
                    TEXTURE_COMPARE_FUNC => (NEVER..=ALWAYS).contains(&value),
                    _ => matches!(value, REPEAT | MIRRORED_REPEAT | CLAMP_TO_EDGE),
                };
                if !valid {
                    return self.fail(INVALID_ENUM);
                }
                params.insert(key, value);
            }
            "getInternalformatParameter" => {
                let [target, format, key] = values(ctx, args)?.map(int);
                if target != RENDERBUFFER
                    || key != SAMPLES
                    || !(matches!(format, RGB | RGBA)
                        || (formats::sized(format) && imgs.renderable(format))
                        || plane_bits(format) != [0, 0] && format != DEPTH_STENCIL)
                {
                    self.fail(INVALID_ENUM)?;
                    return Ok(Null);
                }
                let ctor = global(ctx, "Int32Array")?;
                let data = if formats::describe(format).is_some_and(|v| v.class.integer()) {
                    array(ctx, [])
                } else {
                    array(ctx, [4.])
                };
                return ctx.construct_value(ctor, &[data]);
            }
            "renderbufferStorage" | "renderbufferStorageMultisample" | "texStorage2D" => {
                let rb = op != "texStorage2D";
                let multisample = op == "renderbufferStorageMultisample";
                let samples = if multisample { n(ctx, 1)? } else { 0 };
                if samples > 4 {
                    return self.fail(INVALID_OPERATION);
                }
                if samples < 0 {
                    return self.fail(INVALID_VALUE);
                }
                let target = n(ctx, 0)?;
                let cube = target == TEXTURE_CUBE_MAP && !rb;
                if !cube && target != if rb { RENDERBUFFER } else { TEXTURE_2D } {
                    return self.fail(INVALID_ENUM);
                }
                let Some(id) = (if rb {
                    imgs.renderbuffer.map(Attachment::Renderbuffer)
                } else {
                    imgs.bound(target).map(|i| Attachment::Texture(i, 0))
                }) else {
                    return self.fail(INVALID_OPERATION);
                };
                let levels = if rb { 1 } else { n(ctx, 1)? };
                if levels < 1 {
                    return self.fail(INVALID_VALUE);
                }
                let [format, w, h] =
                    values(ctx, &args[if rb && !multisample { 1 } else { 2 }..])?.map(int);
                if samples > 0 && format == DEPTH_STENCIL {
                    return self.fail(INVALID_OPERATION);
                }
                let format = if rb && format == DEPTH_STENCIL {
                    DEPTH24_STENCIL8
                } else {
                    format
                };
                let compressed = !rb && imgs.compressed_format(format);
                if compressed && (w | h) & 3 != 0 {
                    return self.fail(INVALID_OPERATION);
                }
                let color =
                    compressed || formats::sized(format) && (!rb || imgs.renderable(format));
                if !color
                    && (plane_bits(format) == [0, 0]
                        || format == DEPTH_STENCIL
                        || !rb && format == STENCIL_INDEX8)
                {
                    return self.fail(INVALID_ENUM);
                }
                if samples > 0 && formats::describe(format).is_some_and(|v| v.class.integer()) {
                    return self.fail(INVALID_OPERATION);
                }
                if cube && w != h {
                    return self.fail(INVALID_VALUE);
                }
                let Some(size) = bounded_size([w, h]) else {
                    return self.fail(INVALID_VALUE);
                };
                if !rb && size.contains(&0) {
                    return self.fail(INVALID_VALUE);
                }
                if let Attachment::Texture(i, _) = id {
                    if imgs.textures[i].immutable
                        || levels > size[0].max(size[1]).ilog2() as i32 + 1
                    {
                        return self.fail(INVALID_OPERATION);
                    }
                    let sizes: Vec<_> =
                        (0..levels).map(|k| size.map(|v| (v >> k).max(1))).collect();
                    let required = sizes
                        .iter()
                        .map(|s| compressed::storage_bytes(format, *s) * if cube { 6 } else { 1 })
                        .sum::<usize>();
                    if !imgs.fits(imgs.textures[i].total(), required as u64) {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    imgs.textures[i].storage = None;
                    for level in &mut imgs.textures[i].levels {
                        level.storage = None
                    }
                    for layer in imgs.textures[i].layers.values_mut() {
                        layer.storage = None
                    }
                    imgs.textures[i].level_count = levels as usize;
                    for (k, size) in sizes.into_iter().enumerate() {
                        for z in 0..if cube { 6 } else { 1 } {
                            if let Err(e) =
                                imgs.allocate(Attachment::view(i, k, z), size, format, true)
                            {
                                return self.fail(e);
                            }
                        }
                    }
                } else {
                    if samples > 0
                        && !imgs.fits(
                            imgs.image(id).bytes(),
                            (4 * formats::footprint(format) * size[0] * size[1]) as u64,
                        )
                    {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    if let Err(e) = imgs.allocate(id, size, format, false) {
                        return self.fail(e);
                    }
                    if samples > 0 {
                        imgs.image_mut(id)
                            .storage
                            .as_mut()
                            .unwrap()
                            .enable_multisampling()
                    }
                }
            }
            "generateMipmap" => {
                if let Err(e) = imgs.generate_mipmap(n(ctx, 0)?) {
                    return self.fail(e);
                }
            }
            "copyTexImage2D" | "copyTexSubImage2D" => {
                let sub = op == "copyTexSubImage2D";
                let [target, level, a, b, c, d, e, f] = values(ctx, args)?.map(int);
                let (x, y, sx, sy, w, h) = if sub {
                    (a, b, c, d, e, f)
                } else {
                    (0, 0, b, c, d, e)
                };
                let cube = face(target);
                if target != TEXTURE_2D && cube.is_none()
                    || !sub && formats::describe(a).is_none() && !matches!(a, RED | RG)
                {
                    return self.fail(INVALID_ENUM);
                }
                let Some([w, h]) = bounded_size([w, h]) else {
                    return self.fail(INVALID_VALUE);
                };
                if !(0..=12).contains(&level)
                    || w.max(h) > (4096 >> level)
                    || x < 0
                    || y < 0
                    || !sub && (f != 0 || cube.is_some() && w != h)
                {
                    return self.fail(INVALID_VALUE);
                }
                let Some(i) = imgs.bound(if cube.is_some() {
                    TEXTURE_CUBE_MAP
                } else {
                    TEXTURE_2D
                }) else {
                    return self.fail(INVALID_OPERATION);
                };
                let id = Attachment::view(i, level as usize, cube.unwrap_or(0));
                if imgs.status(imgs.read) != FRAMEBUFFER_COMPLETE {
                    return self.fail(INVALID_FRAMEBUFFER_OPERATION);
                }
                if imgs.source() == Some(id) || imgs.read_mode() == NONE {
                    return self.fail(INVALID_OPERATION);
                }
                let format = if sub {
                    let internal = imgs.image_mut(id).format;
                    if imgs.compressed_format(internal) {
                        return self.fail(INVALID_OPERATION);
                    }
                    internal
                } else {
                    match a {
                        RED => R8,
                        RG => RG8,
                        _ => a,
                    }
                };
                let source = if imgs.read.is_none() {
                    &self.surface
                } else {
                    let Some(s) = imgs.source().and_then(|id| imgs.image(id).storage.as_ref())
                    else {
                        return self.fail(INVALID_OPERATION);
                    };
                    s
                };
                if imgs.read.is_some() && !source.extra.is_empty() {
                    return self.fail(INVALID_OPERATION);
                }
                let data =
                    match formats::CopyPixels::read(source, format, [sx, sy, w as i32, h as i32]) {
                        Ok(v) => v,
                        Err(e) => return self.fail(e),
                    };
                if !sub {
                    let format = formats::copy_storage(format, source.bits);
                    if let Err(code) = imgs.allocate(id, [w, h], format, false) {
                        return self.fail(code);
                    }
                }
                let Some(dst) = imgs.image_mut(id).storage.as_mut() else {
                    return self.fail(INVALID_OPERATION);
                };
                if dst.channels == 0 {
                    return self.fail(INVALID_OPERATION);
                }
                if x as usize + w > dst.size[0] || y as usize + h > dst.size[1] {
                    return self.fail(INVALID_VALUE);
                }
                data.write(dst, [x as usize, y as usize]);
            }
            "texImage3D" | "texSubImage3D" | "texStorage3D" | "copyTexSubImage3D" => {
                return self.volume(ctx, op, args)
            }
            "texImage2D" | "texSubImage2D" => {
                let sub = op == "texSubImage2D";
                let dom_source = args.len() == if sub { 7 } else { 6 };
                if !dom_source && args.len() < 9 {
                    return Err(ctx.make_error("TypeError", "Missing texture argument"));
                }
                let src = arg(args, if dom_source { args.len() - 1 } else { 8 });
                let implicit = dom_source;
                let dom_source =
                    implicit || args.len() == 9 && src.as_obj().is_some() && !is_view(ctx, src)?;
                if dom_source && unpack.is_some() {
                    return self.fail(INVALID_OPERATION);
                }
                let [target, level, a, b, c, d, format, ty] = if implicit {
                    let [w, h] = if let Some(image) = dom::decoded(ctx, src)? {
                        dom::image_size(ctx, src, image.as_ref())?
                    } else {
                        dimensions(ctx, src)?
                    };
                    if sub {
                        [
                            n(ctx, 0)?,
                            n(ctx, 1)?,
                            n(ctx, 2)?,
                            n(ctx, 3)?,
                            w,
                            h,
                            n(ctx, 4)?,
                            n(ctx, 5)?,
                        ]
                    } else {
                        [
                            n(ctx, 0)?,
                            n(ctx, 1)?,
                            n(ctx, 2)?,
                            w,
                            h,
                            0,
                            n(ctx, 3)?,
                            n(ctx, 4)?,
                        ]
                    }
                } else {
                    values(ctx, args)?.map(int)
                };
                let depth = matches!(format, DEPTH_COMPONENT | DEPTH_STENCIL);
                let face = face(target);
                if target != TEXTURE_2D && face.is_none() {
                    return self.fail(INVALID_ENUM);
                }
                let Some(i) = imgs.bound(if face.is_some() {
                    TEXTURE_CUBE_MAP
                } else {
                    TEXTURE_2D
                }) else {
                    return self.fail(INVALID_OPERATION);
                };
                let (x, y, w, h) = if sub { (a, b, c, d) } else { (0, 0, b, c) };
                let Some(size) = bounded_size([w, h]) else {
                    return self.fail(INVALID_VALUE);
                };
                if !(0..=12).contains(&level)
                    || size.iter().any(|&d| d > (4096 >> level))
                    || x < 0
                    || y < 0
                    || (!sub && d != 0)
                {
                    return self.fail(INVALID_VALUE);
                }
                if face.is_some() && !sub && w != h {
                    return self.fail(INVALID_VALUE);
                }
                let level = level as usize;
                let view = Attachment::view(i, level, face.unwrap_or(0));
                let internal = if sub {
                    let image = imgs.image_mut(view);
                    let Some(s) = &image.storage else {
                        return self.fail(INVALID_OPERATION);
                    };
                    if x as usize + size[0] > s.size[0] || y as usize + size[1] > s.size[1] {
                        return self.fail(INVALID_VALUE);
                    }
                    image.format
                } else {
                    a
                };
                if sub && imgs.compressed_format(internal) {
                    return self.fail(INVALID_OPERATION);
                }
                let transfer = match formats::Transfer::new(internal, format, ty) {
                    Ok(t) => t,
                    Err(e) => return self.fail(e),
                };
                if depth && dom_source {
                    return self.fail(INVALID_OPERATION);
                }
                if dom_source && !dom::valid_type(internal, ty) {
                    return self.fail(INVALID_ENUM);
                }
                let mut bitmap = false;
                let mut data_channels = if dom_source { 4 } else { transfer.bytes };
                let store = if dom_source {
                    PixelStore::default()
                } else {
                    state.unpack_params
                };
                // Null allocates initialized storage without reading any unpack bytes.
                let (first, mut stride, required) = if matches!(src, Null) && unpack.is_none() {
                    (0, 0, 0)
                } else if let Some(layout) = store.layout(size, data_channels) {
                    layout
                } else {
                    return self.fail(INVALID_OPERATION);
                };
                let data = if let Some(buffer) = unpack {
                    if conflict {
                        return self.fail(INVALID_OPERATION);
                    }
                    let Some(offset) = src.as_num_opt() else {
                        return self.fail(INVALID_OPERATION);
                    };
                    if dom_source || imgs.flip || imgs.premultiply {
                        return self.fail(INVALID_OPERATION);
                    }
                    if offset < 0. || offset > MAX_BYTES as f64 {
                        return self.fail(INVALID_VALUE);
                    }
                    if !(offset as usize).is_multiple_of(transfer.width) {
                        return self.fail(INVALID_OPERATION);
                    }
                    let Some(bytes) = self.buffers[buffer]
                        .bytes
                        .get(offset as usize..)
                        .and_then(|v| v.get(..required))
                    else {
                        return self.fail(INVALID_OPERATION);
                    };
                    Some(bytes.to_vec())
                } else if dom_source {
                    let Some(source) = dom::Source::read(
                        ctx,
                        src,
                        current,
                        &self.surface,
                        ty != UNSIGNED_BYTE,
                        (!imgs.raw_colors).then_some(if state.unpack_p3 {
                            "display-p3"
                        } else {
                            "srgb"
                        }),
                    )?
                    else {
                        return self.fail(INVALID_VALUE);
                    };
                    bitmap = source.bitmap;
                    data_channels = source.bytes;
                    stride = size[0] * data_channels;
                    let Some(data) =
                        source.extract([size[0], size[1], 1], state.unpack_params, 0, 0, imgs.flip)
                    else {
                        return self.fail(INVALID_OPERATION);
                    };
                    Some(data)
                } else if matches!(src, Null) {
                    if sub {
                        return self.fail(INVALID_VALUE);
                    }
                    None
                } else {
                    let offset = if args.len() > 9 {
                        view_offset(ctx.coerce_number(arg(args, 9))?)
                    } else {
                        0
                    };
                    let Some(bytes) = pixel_bytes(ctx, src, transfer, offset, required)? else {
                        return self.fail(INVALID_OPERATION);
                    };
                    Some(bytes)
                };
                if !sub {
                    if let Err(e) = imgs.allocate(view, size, formats::storage(a, ty), false) {
                        return self.fail(e);
                    }
                }
                if let Some(data) = data {
                    let (flip, premultiply) =
                        (imgs.flip && !dom_source, imgs.premultiply && !bitmap);
                    let s = imgs.image_mut(view).storage.as_mut().unwrap();
                    for row in 0..size[1] {
                        for col in 0..size[0] {
                            let source_row = if flip { size[1] - 1 - row } else { row };
                            let start = first + source_row * stride + col * data_channels;
                            transfer.upload(
                                s,
                                x as usize + col,
                                y as usize + row,
                                &data[start..start + data_channels],
                                dom_source,
                                premultiply,
                            )
                        }
                    }
                }
            }
            "clearBufferfi" => {
                if n(ctx, 0)? != DEPTH_STENCIL {
                    return self.fail(INVALID_ENUM);
                }
                if n(ctx, 1)? != 0 {
                    return self.fail(INVALID_VALUE);
                }
                self.clear_planes(
                    Some(ctx.coerce_number(arg(args, 2))? as f32),
                    Some(n(ctx, 3)?),
                );
            }
            "clearBufferfv" | "clearBufferiv" | "clearBufferuiv" => {
                let buffer = n(ctx, 0)?;
                let index = n(ctx, 1)? as usize;
                if buffer != COLOR
                    && !matches!(
                        (op, buffer),
                        ("clearBufferfv", DEPTH) | ("clearBufferiv", STENCIL)
                    )
                {
                    return self.fail(INVALID_ENUM);
                }
                if index >= 4 || buffer != COLOR && index != 0 {
                    return self.fail(INVALID_VALUE);
                }
                let src = arg(args, 2);
                let start = if args.len() > 3 {
                    view_offset(ctx.coerce_number(arg(args, 3))?)
                } else {
                    0
                };
                let len = list_length(ctx, src)?;
                let count = if buffer == COLOR { 4 } else { 1 };
                if start > len || len - start < count {
                    return self.fail(INVALID_VALUE);
                }
                let mut color = [0.; 4];
                for (i, value) in color.iter_mut().enumerate().take(count) {
                    let item = ctx.member_get(src, &(start + i).to_string())?;
                    *value = ctx.coerce_number(&item)?;
                }
                match buffer {
                    DEPTH => self.clear_planes(Some(color[0] as f32), None),
                    STENCIL => self.clear_planes(None, Some(int(color[0]))),
                    _ => {
                        let discard = self.v2.as_ref().is_some_and(|v| v.discard());
                        let Some(s) = self.draw_surface(index) else {
                            return Ok(Undefined);
                        };
                        if s.class.integer() {
                            if op
                                != if s.class == formats::Class::Signed {
                                    "clearBufferiv"
                                } else {
                                    "clearBufferuiv"
                                }
                            {
                                return self.fail(INVALID_OPERATION);
                            }
                            if !discard {
                                s.clear_integer(color.map(|v| int(v) as u32));
                            }
                            return Ok(Undefined);
                        }
                        if op != "clearBufferfv" {
                            return self.fail(INVALID_OPERATION);
                        }
                        if discard {
                            return Ok(Undefined);
                        }
                        let old = std::mem::replace(&mut s.clear_color, color.map(|v| v as f32));
                        s.clear(true, false);
                        s.clear_color = old;
                    }
                }
            }
            "blitFramebuffer" => {
                let [x0, y0, x1, y1, l, b, r, t, mask, filter] = values(ctx, args)?.map(int);
                if [(x0, x1), (y0, y1), (l, r), (b, t)]
                    .iter()
                    .any(|&(a, b)| a.abs_diff(b) > i32::MAX as u32)
                {
                    return self.fail(INVALID_VALUE);
                }
                if filter != NEAREST && filter != LINEAR {
                    return self.fail(INVALID_ENUM);
                }
                if mask & !0x4500 != 0 {
                    return self.fail(INVALID_VALUE);
                }
                if filter != NEAREST && mask & 0x500 != 0 {
                    return self.fail(INVALID_OPERATION);
                }
                if imgs.status(imgs.read) != FRAMEBUFFER_COMPLETE
                    || imgs.status(imgs.draw) != FRAMEBUFFER_COMPLETE
                {
                    return self.fail(INVALID_FRAMEBUFFER_OPERATION);
                }
                if l == r || b == t || x0 == x1 || y0 == y1 {
                    return Ok(Undefined);
                }
                let color = mask & bindings::COLOR_BUFFER_BIT != 0
                    && (0..4).any(|j| {
                        imgs.draw_mode(j) != NONE
                            && imgs
                                .draw
                                .is_none_or(|i| imgs.frames[i].attachments[j].is_some())
                    });
                let multisampled = imgs.sample_count(imgs.read) > 0;
                if imgs.sample_count(imgs.draw) > 0
                    || imgs.draw.is_none() && self.surface.sample_count() > 0
                    || multisampled && [l, b, r, t] != [x0, y0, x1, y1]
                {
                    return self.fail(INVALID_OPERATION);
                }
                if color {
                    let source = imgs.source();
                    if imgs.read_mode() == NONE || imgs.read.is_none() && imgs.draw.is_none() {
                        return self.fail(INVALID_OPERATION);
                    }
                    let class = |a| imgs.image(a).storage.as_ref().unwrap().class;
                    let source_class = source.map_or(formats::Class::Unorm, class);
                    if multisampled && imgs.draw.is_none() {
                        let format = self.surface.drawing_format();
                        if source
                            .is_some_and(|a| !formats::same_format(imgs.image(a).format, format))
                        {
                            return self.fail(INVALID_OPERATION);
                        }
                    }
                    if source_class.integer() && (filter == LINEAR || imgs.draw.is_none()) {
                        return self.fail(INVALID_OPERATION);
                    }
                    if let Some(i) = imgs.draw {
                        for (j, &dst) in imgs.frames[i].attachments[..D].iter().enumerate() {
                            if imgs.draw_mode(j) == NONE || dst.is_none() {
                                continue;
                            }
                            if dst == source
                                || class(dst.unwrap()) != source_class
                                    && (class(dst.unwrap()).integer() || source_class.integer())
                                || multisampled
                                    && !formats::same_format(
                                        source.map_or_else(
                                            || self.surface.drawing_format(),
                                            |a| imgs.image(a).format,
                                        ),
                                        imgs.image(dst.unwrap()).format,
                                    )
                            {
                                return self.fail(INVALID_OPERATION);
                            }
                        }
                    }
                    if imgs.read.is_some() && source.is_none() {
                        return self.fail(INVALID_OPERATION);
                    }
                }
                // Validate all selected attachments before changing any pixels.
                let mut copies = [None; 2];
                for (k, bit) in [bindings::DEPTH_BUFFER_BIT, bindings::STENCIL_BUFFER_BIT]
                    .into_iter()
                    .enumerate()
                {
                    if mask & bit == 0 {
                        continue;
                    }
                    let plane = |f: Option<usize>| -> Option<(Option<Attachment>, i32)> {
                        if let Some(i) = f {
                            let id = imgs.frames[i].attachments[D + k]?;
                            Some((Some(id), imgs.image(id).format))
                        } else {
                            (self.surface.planes.bits[k] != 0).then_some((
                                None,
                                // A canvas with both planes exposes one packed
                                // depth/stencil format, even for a one-plane blit.
                                match self.surface.planes.bits {
                                    [32, 8] => DEPTH32F_STENCIL8,
                                    [32, 0] => DEPTH_COMPONENT32F,
                                    _ => STENCIL_INDEX8,
                                },
                            ))
                        }
                    };
                    if let Some((dst, b)) = plane(imgs.draw) {
                        let Some((src, a)) = plane(imgs.read) else {
                            return self.fail(INVALID_OPERATION);
                        };
                        if src == dst || a != b {
                            return self.fail(INVALID_OPERATION);
                        }
                        copies[k] = Some((src, dst));
                    }
                }
                for (k, pair) in copies.into_iter().enumerate() {
                    let Some((src, dst)) = pair else { continue };
                    let from = if let Some(src) = src {
                        &imgs.image(src).storage.as_ref().unwrap().planes
                    } else {
                        &self.surface.planes
                    };
                    let samples = from.clone();
                    let size = dst.map_or(self.surface.size, |id| {
                        imgs.image(id).storage.as_ref().unwrap().size
                    });
                    let [left, bottom, right, top] = self.surface.bounds_for(size);
                    let to = if let Some(dst) = dst {
                        &mut imgs.image_mut(dst).storage.as_mut().unwrap().planes
                    } else {
                        &mut self.surface.planes
                    };
                    let map = |v: i32, a: i32, b: i32, c: i32, d: i32| {
                        (c as f64
                            + (v as f64 + 0.5 - a as f64) * (d as f64 - c as f64)
                                / (b as f64 - a as f64))
                            .floor() as i64
                    };
                    for y in bottom.max(b.min(t))..top.min(b.max(t)) {
                        let v = map(y, b, t, y0, y1) as usize;
                        if v >= samples.size[1] {
                            continue;
                        }
                        for x in left.max(l.min(r))..right.min(l.max(r)) {
                            let u = map(x, l, r, x0, x1) as usize;
                            if u >= samples.size[0] {
                                continue;
                            }
                            let read = v * samples.size[0] + u;
                            let write = y as usize * size[0] + x as usize;
                            if k == 0 {
                                to.depth[write] = samples.depth[read]
                            } else {
                                to.stencil[write] = samples.stencil[read]
                            }
                        }
                    }
                }
                if !color {
                    return Ok(Undefined);
                }
                let Some(src) = self.read_surface() else {
                    return self.fail(INVALID_OPERATION);
                };
                let size = src.size;
                let source_srgb = src.srgb;
                if src.class.integer() {
                    let words: Vec<_> =
                        (0..size[0] * size[1]).map(|i| src.pixel_words(i)).collect();
                    for index in 0..4 {
                        if let Some(dst) = self.draw_surface(index) {
                            dst.blit_integer(&words, size, [x0, y0, x1, y1], [l, b, r, t])
                        }
                    }
                    return Ok(Undefined);
                }
                let packed = src.resolved_wide();
                let pixels = if packed.is_none() {
                    src.resolved()
                } else {
                    Vec::new()
                };
                for index in 0..4 {
                    let Some(dst) = self.draw_surface(index) else {
                        continue;
                    };
                    dst.blit(
                        |i, k| match &packed {
                            Some(values) => f64::from(values[i][k]),
                            None => f64::from(pixels[4 * i + k]) / 255.,
                        },
                        source_srgb,
                        size,
                        [x0, y0, x1, y1],
                        [l, b, r, t],
                        filter == LINEAR,
                    );
                }
            }
            _ => return self.fail(INVALID_OPERATION),
        }
        Ok(Undefined)
    }
}

mod sampling;

impl Images {
    fn generate_mipmap(&mut self, target: i32) -> Result<(), i32> {
        if target != TEXTURE_2D && binding_slot(target).is_none() {
            return Err(INVALID_ENUM);
        }
        let i = self.bound(target).ok_or(INVALID_OPERATION)?;
        let root = &self.textures[i];
        let immutable = root.immutable;
        let mut base = root.params.get(&TEXTURE_BASE_LEVEL).copied().unwrap_or(0) as usize;
        let mut max = root.params.get(&TEXTURE_MAX_LEVEL).copied().unwrap_or(1000) as usize;
        if immutable {
            let last = root.level_count.saturating_sub(1);
            base = base.min(last);
            max = max.clamp(base, last)
        }
        if base > max || base > root.levels.len() {
            return Err(INVALID_OPERATION);
        }
        let image = root.level(base);
        let source = image.storage.as_ref().ok_or(INVALID_OPERATION)?;
        let format = image.format;
        if source.channels == 0
            || source.size.contains(&0)
            || source.class != formats::Class::Unorm
                && !(source.class == formats::Class::Float && source.bits[0] != 32)
            || self.compressed_format(format)
            || formats::sized(format) && !self.renderable(format)
        {
            return Err(INVALID_OPERATION);
        }
        let mut size = source.size;
        let mut depth = match target {
            TEXTURE_CUBE_MAP => {
                if !root.cube_complete(base) {
                    return Err(INVALID_OPERATION);
                }
                6
            }
            TEXTURE_3D | TEXTURE_2D_ARRAY => image.slices,
            _ => 1,
        };
        let mut chain = Vec::new();
        let mut previous = 0;
        let mut required = 0;
        for k in base + 1..=max {
            if size == [1, 1] && (target != TEXTURE_3D || depth == 1) {
                break;
            }
            size = size.map(|d| (d / 2).max(1));
            let previous_depth = depth;
            if target == TEXTURE_3D {
                depth = (depth / 2).max(1)
            }
            if k <= root.levels.len() {
                previous += root.level(k).bytes()
            }
            previous += root
                .layers
                .range((k, 1)..=(k, usize::MAX))
                .map(|(_, v)| v.bytes())
                .sum::<usize>();
            required += size[0] * size[1] * depth * formats::footprint(format);
            chain.push((k, size, previous_depth, depth));
        }
        if !self.fits(previous, required as u64) {
            return Err(OUT_OF_MEMORY);
        }
        // All mutable destinations are replaced. Release their storage together
        // after validation so a large old level cannot block an earlier one.
        // Keep the descriptors referenced by existing framebuffer attachments.
        if !immutable && previous != 0 {
            let root = &mut self.textures[i];
            for level in root.levels.iter_mut().skip(base).take(chain.len()) {
                level.storage = None;
            }
            for (&(k, _), layer) in &mut root.layers {
                if k > base && k <= base + chain.len() {
                    layer.storage = None;
                }
            }
        }
        for (k, [w, h], prev_depth, d) in chain {
            if !immutable {
                self.replace_volume(i, k, format, [w, h, d], false)?
            }
            for z in 0..d {
                // Borrow all source slices while the destination is detached.
                // The source level is distinct and each slice is immutable
                // during the filter, even for shared array storage.
                let id = Attachment::view(i, k, z);
                let mut dst = self.image_mut(id).storage.take().unwrap();
                let first = z * prev_depth / d;
                let last = (z + 1) * prev_depth / d;
                let layers: Vec<_> = (first..last)
                    .map(|layer| {
                        self.image(Attachment::view(i, k - 1, layer))
                            .storage
                            .as_ref()
                            .unwrap()
                    })
                    .collect();
                let [pw, ph] = layers[0].size;
                dst.scissor = None;
                dst.blit(
                    |i, k| {
                        layers
                            .iter()
                            .map(|s| f64::from(s.linear_channel(i, k)))
                            .sum::<f64>()
                            / layers.len() as f64
                    },
                    false,
                    [pw, ph],
                    [0, 0, pw as i32, ph as i32],
                    [0, 0, w as i32, h as i32],
                    true,
                );
                self.image_mut(id).storage = Some(dst);
            }
        }
        Ok(())
    }
}
