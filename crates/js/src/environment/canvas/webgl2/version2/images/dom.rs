//! DOM uploads use the source's own row stride. Unpack skips select a
//! rectangle (or a vertical stack of rectangles for volume uploads).
use super::*;

pub(super) struct Source {
    pub pixels: Vec<u8>,
    pub size: [usize; 2],
    pub bitmap: bool,
    pub bytes: usize,
}
// Raster sources use their intrinsic extent. SVG has no fixed pixel grid.
pub(super) fn image_size(
    ctx: &mut Ctx,
    src: &Value,
    image: &dyn crate::ImagePixels,
) -> Js<[i32; 2]> {
    let (_, w, h) = image.rgba();
    let size = ["width", "height"].map(|k| number(ctx, src, k).ok().map(|n| n as u32));
    Ok(image
        .svg_texture_size(size)
        .unwrap_or([w, h])
        .map(|n| n as i32))
}
pub(super) fn decoded(ctx: &mut Ctx, src: &Value) -> Js<Option<Arc<dyn crate::ImagePixels>>> {
    let Some(id) =
        bitmap::element_node(ctx, src, "img")?.or(bitmap::element_node(ctx, src, "video")?)
    else {
        return Ok(None);
    };
    let state = host_state(ctx);
    let images = state.image_readbacks.borrow();
    match images.get(&id.0) {
        Some(crate::ImageReadback::Clean(frame)) => Ok(Some(frame.clone())),
        Some(crate::ImageReadback::Restricted) => {
            Err(exception(ctx, "SecurityError", "Image is not origin-clean"))
        }
        None => Ok(None),
    }
}
impl Source {
    pub(super) fn read(
        ctx: &mut Ctx,
        src: &Value,
        current: *const Gl,
        drawing: &Surface,
        _wide: bool,
        dest: Option<&str>,
    ) -> Js<Option<Self>> {
        if let Some(image) = decoded(ctx, src)? {
            let Some(size) = bounded_size(image_size(ctx, src, image.as_ref())?) else {
                return Ok(None);
            };
            let extent = size.map(|v| v as u32);
            let (rgba, w, h) = image.rgba();
            let mut pixels = if size.contains(&0) {
                Vec::new()
            } else if extent == [w, h] {
                rgba.to_vec()
            } else if let Some(data) = image.rasterize_svg(extent[0], extent[1]) {
                data
            } else {
                return Ok(None);
            };
            if let Some(dest) = dest.filter(|s| *s != "srgb") {
                bitmap::convert(&mut pixels, "srgb", dest);
            }
            return Ok((size[0] * size[1] * 4 == pixels.len()).then_some(Self {
                pixels,
                size,
                bitmap: false,
                bytes: 4,
            }));
        }
        // A native image or video with no decoded frame is a valid source type
        // with invalid pixel data. Never treat its expandos as ImageData.
        if bitmap::element_node(ctx, src, "img")?.is_some()
            || bitmap::element_node(ctx, src, "video")?.is_some()
        {
            return Ok(None);
        }
        let [w, h] = dimensions(ctx, src)?;
        // A 2D source may stack many slices for an array texture. Only
        // each destination slice is subject to MAX_TEXTURE_SIZE.
        if w < 0 || h < 0 || (w as u64) * (h as u64) > (MAX_BYTES / 4) as u64 {
            return Ok(None);
        }
        let size = [w as usize, h as usize];
        let bytes = size[0] * size[1] * 4;
        let snapshot = ctx.member_get(src, "__bitmapSnapshot")?.is_callable();
        let transferred = ctx.member_get(src, "__rgba")?;
        let bitmap = snapshot || ctx.typed_array_raw(&transferred).is_some();
        let canvas = ctx.member_get(src, "__ctx2d")?;
        let gl = ctx.member_get(src, "__webgl")?;
        let mut source_space = "srgb";
        let mut pixels = if snapshot {
            if number(ctx, src, "width")? == 0. || number(ctx, src, "height")? == 0. {
                return Ok(None);
            }
            let encoded = invoke(
                ctx,
                src,
                "__bitmapSnapshot",
                &[Value::str(dest.unwrap_or("none"))],
            )?;
            let mut pixels =
                primitives::base64_decode(&encoded.to_rust_string_lossy(ctx)).unwrap_or_default();
            // Canvas snapshots are straight RGBA. ImageBitmap selects its alpha
            // representation at creation, independently of WebGL unpack flags.
            if flag(ctx, src, "__bitmapPremultiplied")? {
                for pixel in pixels.chunks_exact_mut(4) {
                    let alpha = u16::from(pixel[3]);
                    for channel in &mut pixel[..3] {
                        *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
                    }
                }
            }
            pixels
        } else if bitmap {
            if ctx
                .typed_array_raw(&transferred)
                .is_none_or(|(_, len, _)| len != bytes)
            {
                return Ok(None);
            }
            ctx.typed_array_bytes(&transferred).unwrap_or_default()
        } else if gl.boolean_value(ctx) {
            if bounded_size([w, h]).is_none() {
                return Ok(None);
            }
            // A self-upload already holds the context's mutable borrow.
            // All other canvases can use the shared snapshot path.
            if ctx
                .realm_resource_for_host::<Contexts>(&ctx.global_this())
                .and_then(|c| c.lookup(ctx, &gl))
                .is_some_and(|state| std::ptr::eq(current, state.as_ref().as_ptr()))
            {
                source_space = drawing.color_space();
                drawing.canvas_pixels_at(size)
            } else {
                source_space = dest.unwrap_or("srgb");
                let Some(bytes) = webgl::snapshot_in(ctx, src, source_space)? else {
                    return Ok(None);
                };
                bytes
            }
        } else if !canvas.boolean_value(ctx)
            && field(ctx, src, "tagName")?.eq_ignore_ascii_case("canvas")
        {
            vec![0; bytes]
        } else {
            let view = if canvas.boolean_value(ctx) {
                if &*field(ctx, &canvas, "__colorSpace")? == "display-p3" {
                    source_space = "display-p3";
                }
                pixels::bitmap(ctx, &canvas, w, h)?
            } else {
                if &*field(ctx, src, "colorSpace")? == "display-p3" {
                    source_space = "display-p3";
                }
                ctx.member_get(src, "data")?
            };
            if ctx
                .typed_array_raw(&view)
                .is_none_or(|(kind, len, _)| !matches!(kind, 1 | 2) || len != bytes)
            {
                return Err(ctx.make_error("TypeError", "Unsupported WebGL texture source"));
            }
            ctx.typed_array_bytes(&view).unwrap_or_default()
        };
        if let Some(dest) = dest.filter(|s| !snapshot && *s != source_space) {
            bitmap::convert(&mut pixels, source_space, dest);
        }
        Ok((pixels.len() == bytes).then_some(Self {
            pixels,
            size,
            bitmap,
            bytes: 4,
        }))
    }
    pub(super) fn extract(
        self,
        [w, h, d]: [usize; 3],
        store: PixelStore,
        image_height: usize,
        skip_images: usize,
        flip: bool,
    ) -> Option<Vec<u8>> {
        let [width, height] = self.size;
        let step = if image_height == 0 { h } else { image_height };
        let start = step
            .checked_mul(skip_images)?
            .checked_add(store.skip_rows)?;
        let end = start
            .checked_add(step.checked_mul(d.saturating_sub(1))?)?
            .checked_add(h)?;
        if store.skip_pixels + w > width || end > height || step < h {
            return None;
        }
        let total = w.checked_mul(h)?.checked_mul(d)?.checked_mul(self.bytes)?;
        if total > MAX_BYTES {
            return None;
        }
        let mut result = Vec::with_capacity(total);
        for layer in 0..d {
            for y in 0..h {
                let row = start + step * layer + y;
                let row = if flip && !self.bitmap {
                    height - 1 - row
                } else {
                    row
                };
                let first = (row * width + store.skip_pixels) * self.bytes;
                result.extend_from_slice(&self.pixels[first..first + w * self.bytes]);
            }
        }
        Some(result)
    }
}

pub(super) fn valid_type(internal: i32, ty: i32) -> bool {
    formats::describe(internal).is_some_and(|info| match info.class {
        formats::Class::Signed | formats::Class::Snorm => false,
        formats::Class::Unsigned => ty == UNSIGNED_BYTE,
        _ => true,
    })
}
