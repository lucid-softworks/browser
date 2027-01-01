//! Layer storage and pixel transfers for 3D and 2D array textures.
use super::*;

// A layered upload can span more than one drawing buffer.
const MAX_VOLUME_UPLOAD_BYTES: usize = 32 << 20;

impl Images {
    pub(super) fn replace_volume(
        &mut self,
        i: usize,
        level: usize,
        format: i32,
        size: [usize; 3],
        immutable: bool,
    ) -> Result<(), i32> {
        let [w, h, d] = size;
        let old = &self.textures[i];
        if old.immutable && !immutable {
            return Err(INVALID_OPERATION);
        }
        let previous = old
            .layers
            .iter()
            .filter(|((m, _), _)| *m == level)
            .map(|(_, v)| v.bytes())
            .sum::<usize>()
            + if level <= old.levels.len() {
                old.level(level).bytes()
            } else {
                0
            };
        if !self.fits(
            previous,
            compressed::storage_bytes(format, [w, h]) as u64 * d as u64,
        ) {
            return Err(OUT_OF_MEMORY);
        }
        let root = &mut self.textures[i];
        let base = root.level_mut(level);
        base.slices = d;
        base.storage = None;
        for (&(k, _), image) in &mut root.layers {
            if k == level {
                image.storage = None
            }
        }
        if d > 0 {
            let first = Attachment::view(i, level, 0);
            self.allocate(first, [w, h], format, immutable)?;
            // Layers start with identical contents. The shared byte plane
            // becomes private on first write, including framebuffer draws.
            for z in 1..d {
                let storage = self.image(first).storage.clone();
                let layer = self.image_mut(Attachment::view(i, level, z));
                layer.storage = storage;
                layer.format = format;
                layer.immutable = immutable;
            }
        }
        Ok(())
    }
}

impl Gl {
    pub(super) fn volume(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let n = |ctx: &mut Ctx, i| ctx.coerce_number(arg(args, i)).map(int);
        let target = n(ctx, 0)?;
        let is_3d = target == TEXTURE_3D;
        if !is_3d && target != TEXTURE_2D_ARRAY {
            return self.fail(INVALID_ENUM);
        }
        let current = std::ptr::from_ref(self);
        let state = self.v2.as_mut().unwrap();
        let unpack = state.unpack();
        let conflict = unpack.is_some_and(|id| state.has_feedback_buffer(id));
        let imgs = &mut state.images;
        let Some(i) = imgs.bound(target) else {
            return self.fail(INVALID_OPERATION);
        };
        let storage = op == "texStorage3D";
        let copy = op == "copyTexSubImage3D";
        let sub = op == "texSubImage3D" || copy;
        let level = if storage { 0 } else { n(ctx, 1)? };
        let max = if is_3d { VOLUME_SIDE } else { 4096 };
        if !(0..=max.ilog2() as i32).contains(&level) {
            return self.fail(INVALID_VALUE);
        }
        let [x, y, z] = if sub {
            values(ctx, &args[2..])?.map(int)
        } else {
            [0; 3]
        };
        let [w, h, d] = if copy {
            [n(ctx, 7)?, n(ctx, 8)?, 1]
        } else {
            values(ctx, &args[if sub { 5 } else { 3 }..])?.map(int)
        };
        if [x, y, z, w, h, d].iter().any(|&v| v < 0)
            || w.max(h) > max >> level
            || d > if is_3d { max >> level } else { ARRAY_LAYERS }
            || !storage && !sub && n(ctx, 6)? != 0
        {
            return self.fail(INVALID_VALUE);
        }
        let [x, y, z, w, h, d] = [x, y, z, w, h, d].map(|v| v as usize);
        let level = level as usize;
        let internal = if sub {
            let image = imgs.textures[i].level_mut(level);
            let Some(s) = image.storage.as_ref() else {
                return self.fail(INVALID_OPERATION);
            };
            if x + w > s.size[0] || y + h > s.size[1] || z + d > image.slices {
                return self.fail(INVALID_VALUE);
            }
            image.format
        } else {
            n(ctx, 2)?
        };
        let depth = plane_bits(internal) != [0, 0];
        if depth && (is_3d || matches!(internal, STENCIL_INDEX8 | DEPTH_STENCIL)) {
            return self.fail(INVALID_OPERATION);
        }
        if matches!(internal, RED | RG) {
            return self.fail(INVALID_OPERATION);
        }
        let compressed = imgs.compressed_format(internal);
        if compressed && (sub || storage && (is_3d || (w | h) & 3 != 0)) {
            return self.fail(INVALID_OPERATION);
        }
        if !depth && !(storage && compressed) && formats::describe(internal).is_none() {
            return self.fail(if storage { INVALID_ENUM } else { INVALID_VALUE });
        }
        if storage {
            let levels = n(ctx, 1)?;
            if levels < 1 || [w, h, d].contains(&0) {
                return self.fail(INVALID_VALUE);
            }
            if !depth && !compressed && !formats::sized(internal) {
                return self.fail(INVALID_ENUM);
            }
            if imgs.textures[i].immutable
                || levels > (w.max(h).max(if is_3d { d } else { 1 }).ilog2() + 1) as i32
            {
                return self.fail(INVALID_OPERATION);
            }
            let sizes: Vec<_> = (0..levels)
                .map(|k| {
                    [
                        (w >> k).max(1),
                        (h >> k).max(1),
                        if is_3d { (d >> k).max(1) } else { d },
                    ]
                })
                .collect();
            let required = sizes
                .iter()
                .map(|&[w, h, d]| compressed::storage_bytes(internal, [w, h]) as u64 * d as u64)
                .sum::<u64>();
            if !imgs.fits(imgs.textures[i].total(), required) {
                return self.fail(OUT_OF_MEMORY);
            }
            let root = &mut imgs.textures[i];
            root.storage = None;
            for image in root.levels.iter_mut().chain(root.layers.values_mut()) {
                image.storage = None
            }
            root.level_count = levels as usize;
            for (k, size) in sizes.into_iter().enumerate() {
                if let Err(code) = imgs.replace_volume(i, k, internal, size, true) {
                    return self.fail(code);
                }
            }
            return Ok(Undefined);
        }
        if copy && w as u64 * h as u64 * d as u64 * 4 > MAX_BYTES as u64 {
            return self.fail(OUT_OF_MEMORY);
        }
        if copy {
            if depth
                || imgs.source() == Some(Attachment::view(i, level, z))
                || imgs.read_mode() == NONE
            {
                return self.fail(INVALID_OPERATION);
            }
            if imgs.status(imgs.read) != FRAMEBUFFER_COMPLETE {
                return self.fail(INVALID_FRAMEBUFFER_OPERATION);
            }
            let Some(src) = (if imgs.read.is_none() {
                Some(&self.surface)
            } else {
                imgs.source().and_then(|a| imgs.image(a).storage.as_ref())
            }) else {
                return self.fail(INVALID_OPERATION);
            };
            if imgs.read.is_some() && !src.extra.is_empty() {
                return self.fail(INVALID_OPERATION);
            }
            let data = match formats::CopyPixels::read(
                src,
                internal,
                [n(ctx, 5)?, n(ctx, 6)?, w as i32, h as i32],
            ) {
                Ok(v) => v,
                Err(e) => return self.fail(e),
            };
            let dst = imgs
                .image_mut(Attachment::view(i, level, z))
                .storage
                .as_mut()
                .unwrap();
            data.write(dst, [x, y]);
            return Ok(Undefined);
        }
        let idx = if sub { 10 } else { 9 };
        let format = n(ctx, idx - 2)?;
        let ty = n(ctx, idx - 1)?;
        let transfer = match formats::Transfer::new(internal, format, ty) {
            Ok(t) => t,
            Err(e) => return self.fail(e),
        };
        let src = arg(args, idx);
        let dom_source = args.len() == idx + 1 && src.as_obj().is_some() && !is_view(ctx, src)?;
        let mut bytes = if dom_source { 4 } else { transfer.bytes };
        let mut premultiply = false;
        let empty = matches!(src, Null) && unpack.is_none();
        if empty && sub || !empty && !dom_source && (imgs.flip || imgs.premultiply) {
            return self.fail(INVALID_OPERATION);
        }
        let mut layout = None;
        if dom_source {
            if unpack.is_some() || depth {
                return self.fail(INVALID_OPERATION);
            }
            if !dom::valid_type(internal, ty) {
                return self.fail(INVALID_ENUM);
            }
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
            bytes = source.bytes;
            premultiply = imgs.premultiply && !source.bitmap;
            let Some(data) = source.extract(
                [w, h, d],
                state.unpack_params,
                state.image_height,
                state.skip_images,
                imgs.flip,
            ) else {
                return self.fail(INVALID_OPERATION);
            };
            layout = Some((data, 0, w * bytes, w * h * bytes));
        } else if !empty && ![w, h, d].contains(&0) {
            let store = state.unpack_params;
            let height = if state.image_height == 0 {
                h
            } else {
                state.image_height
            };
            let Some((first, stride, end)) = store.layout([w, h], bytes) else {
                return self.fail(INVALID_OPERATION);
            };
            if height < h + store.skip_rows {
                return self.fail(INVALID_OPERATION);
            }
            let Some(step) = height.checked_mul(stride) else {
                return self.fail(INVALID_OPERATION);
            };
            let Some(required) = step
                .checked_mul(state.skip_images + d - 1)
                .and_then(|a| a.checked_add(end))
                .filter(|&v| v <= MAX_VOLUME_UPLOAD_BYTES)
            else {
                return self.fail(INVALID_OPERATION);
            };
            let data = if let Some(b) = unpack {
                if conflict {
                    return self.fail(INVALID_OPERATION);
                }
                let Some(offset) = src.as_num_opt() else {
                    return self.fail(INVALID_OPERATION);
                };
                if offset < 0. {
                    return self.fail(INVALID_VALUE);
                }
                if !(offset as usize).is_multiple_of(transfer.width) {
                    return self.fail(INVALID_OPERATION);
                }
                let Some(slice) = self.buffers[b]
                    .bytes
                    .get(offset as usize..)
                    .and_then(|s| s.get(..required))
                else {
                    return self.fail(INVALID_OPERATION);
                };
                slice.to_vec()
            } else {
                let offset = if args.len() > idx + 1 {
                    view_offset(ctx.coerce_number(arg(args, idx + 1))?)
                } else {
                    0
                };
                let Some(bytes) = pixel_bytes(ctx, src, transfer, offset, required)? else {
                    return self.fail(INVALID_OPERATION);
                };
                bytes
            };
            layout = Some((data, first + step * state.skip_images, stride, step));
        }
        if !sub {
            if let Err(code) =
                imgs.replace_volume(i, level, formats::storage(internal, ty), [w, h, d], false)
            {
                return self.fail(code);
            }
        }
        if let Some((data, first, stride, step)) = layout {
            for layer in 0..d {
                let dst = imgs
                    .image_mut(Attachment::view(i, level, z + layer))
                    .storage
                    .as_mut()
                    .unwrap();
                for row in 0..h {
                    for col in 0..w {
                        let start = first + layer * step + row * stride + col * bytes;
                        let pixel = &data[start..start + bytes];
                        transfer.upload(dst, x + col, y + row, pixel, dom_source, premultiply)
                    }
                }
            }
        }
        Ok(Undefined)
    }
}
