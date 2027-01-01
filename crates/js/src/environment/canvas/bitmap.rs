//! Blob-backed ImageBitmaps keep their source profile until drawing. Converting
//! to sRGB on decode would irreversibly clip pixels destined for Display P3.
use super::*;
use image::ImageDecoder;
use moxcms::{ColorProfile, DataColorSpace, Layout};

pub(super) fn space<'a>(ctx: &mut Ctx, opts: &Value, default: &'a str) -> Js<&'a str> {
    if opts.as_obj().is_none() {
        return Ok(default);
    }
    let v = ctx.member_get(opts, "colorSpace")?;
    if matches!(v, Undefined) {
        return Ok(default);
    }
    match ctx.coerce_string(&v)?.as_ref() {
        "srgb" => Ok("srgb"),
        "display-p3" => Ok("display-p3"),
        _ => Err(ctx.make_error("TypeError", "Invalid canvas color space")),
    }
}
fn profile(space: &str) -> ColorProfile {
    if space == "display-p3" {
        ColorProfile::new_display_p3()
    } else {
        ColorProfile::new_srgb()
    }
}
fn transform(data: &[u8], source: &ColorProfile, dest: &str) -> Option<Vec<u8>> {
    let t = source
        .create_transform_8bit(
            Layout::Rgba,
            &profile(dest),
            Layout::Rgba,
            Default::default(),
        )
        .ok()?;
    let mut out = vec![0; data.len()];
    t.transform(data, &mut out).ok()?;
    Some(out)
}
pub(super) fn convert(data: &mut Vec<u8>, source: &str, dest: &str) {
    if let Some(out) = transform(data, &profile(source), dest) {
        *data = out;
    }
}

struct Bitmap {
    pixels: Vec<u8>,
    icc: Option<ColorProfile>,
    size: [usize; 2],
}
/// The general JPEG decoder flattens CMYK to RGB, losing the ink values
/// needed for the embedded profile. Request the original planes instead.
fn jpeg_inks(bytes: &[u8]) -> Option<Vec<u8>> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace};
    let mut decoder = zune_jpeg::JpegDecoder::new(ZCursor::new(bytes));
    decoder.decode_headers().ok()?;
    let space = decoder.input_colorspace()?;
    if !matches!(space, ColorSpace::CMYK | ColorSpace::YCCK) {
        return None;
    }
    decoder.set_options(decoder.options().jpeg_set_out_colorspace(space));
    let mut pixels = decoder.decode().ok()?;
    for ink in pixels.as_chunks_mut::<4>().0 {
        if space == ColorSpace::YCCK {
            // JPEG YCCK encodes the first three inks as full-range YCbCr,
            // and stores the complement of the black ink.
            let y = ink[0] as f32;
            let cb = ink[1] as f32 - 128.;
            let cr = ink[2] as f32 - 128.;
            ink[0] = (y + 1.402 * cr).round() as u8;
            ink[1] = (y - 0.344136 * cb - 0.714136 * cr).round() as u8;
            ink[2] = (y + 1.772 * cb).round() as u8;
            ink[3] = 255 - ink[3];
        } else {
            for channel in ink {
                *channel = 255 - *channel;
            }
        }
    }
    Some(pixels)
}
fn decode(bytes: &[u8]) -> Option<Bitmap> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 8192 * 8192 {
        return None;
    }
    let icc = decoder
        .icc_profile()
        .ok()
        .flatten()
        .and_then(|p| ColorProfile::new_from_slice(&p).ok())
        .filter(|p| matches!(p.color_space, DataColorSpace::Rgb | DataColorSpace::Cmyk));
    let orientation = decoder.orientation().ok();
    let mut image = if icc
        .as_ref()
        .is_some_and(|p| p.color_space == DataColorSpace::Cmyk)
    {
        // Orient the four ink channels as a unit before color conversion.
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w, h, jpeg_inks(bytes)?)?)
    } else {
        image::DynamicImage::from_decoder(decoder).ok()?
    };
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Some(Bitmap {
        size: [image.width() as usize, image.height() as usize],
        pixels: image.into_rgba8().into_raw(),
        icc,
    })
}
/// Read a loaded HTML image by native wrapper identity. Neither a custom
/// currentSrc nor a forged node property can select another image's pixels.
pub(super) fn loaded(
    ctx: &mut Ctx,
    source: &Value,
    max_pixels: usize,
    texture: bool,
) -> Js<Option<(i32, i32, Value)>> {
    let raw = ctx.member_get(source, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(None);
    };
    let state = host_state(ctx);
    let valid = state
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(|w| w.upgrade())
        .is_some_and(|v| ctx.values_strict_equal(&v, source));
    if !valid {
        return Ok(None);
    }
    let frame = match state.image_readbacks.borrow().get(&id.0) {
        Some(crate::ImageReadback::Clean(frame)) => Some(frame.clone()),
        Some(crate::ImageReadback::Restricted) => None,
        None => return Ok(None),
    };
    let frame =
        frame.ok_or_else(|| exception(ctx, "SecurityError", "Image is not origin-clean"))?;
    let (pixels, w, h) = frame.rgba();
    // A vector image can be rendered at the requested size. A raster
    // image always supplies its intrinsic pixels, regardless of CSS size.
    if texture {
        let dimensions = match &state.doc.borrow().get(id).data {
            dom::NodeData::Element(el) => ["width", "height"]
                .map(|key| el.attrs.get(key).and_then(|v| v.trim().parse::<u32>().ok())),
            _ => [None, None],
        };
        if let Some([tw, th]) = frame.svg_texture_size(dimensions) {
            if tw == 0 || th == 0 {
                return Ok(Some((0, 0, ctx.make_uint8array(&[])?)));
            }
            if tw > 4096 || th > 4096 || tw as u64 * th as u64 > max_pixels as u64 {
                return Ok(Some((-1, -1, Null)));
            }
            if (tw, th) != (w, h) {
                let Some(bytes) = frame.rasterize_svg(tw, th) else {
                    return Ok(Some((-1, -1, Null)));
                };
                return Ok(Some((tw as i32, th as i32, ctx.make_uint8array(&bytes)?)));
            }
        }
    }
    if w as u64 * h as u64 > max_pixels as u64 || pixels.len() != w as usize * h as usize * 4 {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "Invalid image dimensions",
        ));
    }
    Ok(Some((w as i32, h as i32, ctx.make_uint8array(pixels)?)))
}

fn from_source(ctx: &mut Ctx, source: &Value) -> Js<Bitmap> {
    if flag(ctx, source, "__blobBytes")? {
        return decode(&blob::bytes(ctx, source)?)
            .ok_or_else(|| exception(ctx, "InvalidStateError", "Cannot decode the image"));
    }
    let (w, h, raw) = if let Some(loaded) = loaded(ctx, source, 8192 * 8192, false)? {
        loaded
    } else {
        let w = int(number(ctx, source, "width")?);
        let h = int(number(ctx, source, "height")?);
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 8192 * 8192 {
            return Err(exception(
                ctx,
                "InvalidStateError",
                "Invalid image dimensions",
            ));
        }
        let data = ctx.member_get(source, "data")?;
        let rgba = if ctx.member_get(source, "__bitmapSnapshot")?.is_callable() {
            let encoded = invoke(ctx, source, "__bitmapSnapshot", &[Value::str("srgb")])?;
            let bytes = primitives::base64_decode(&ctx.coerce_string(&encoded)?)
                .ok_or_else(|| exception(ctx, "InvalidStateError", "Invalid bitmap"))?;
            ctx.make_uint8array(&bytes)?
        } else if !matches!(data, Undefined) {
            data
        } else if let Some(bytes) = webgl::snapshot(ctx, source)? {
            ctx.make_uint8array(&bytes)?
        } else if flag(ctx, source, "__rgba")? {
            ctx.member_get(source, "__rgba")?
        } else {
            let canvas = global(ctx, "HTMLCanvasElement")?;
            let offscreen = global(ctx, "OffscreenCanvas")?;
            if !ctx.instance_of_value(source, &canvas)?
                && !ctx.instance_of_value(source, &offscreen)?
            {
                return Err(ctx.make_error("TypeError", "Expected an image source"));
            }
            let context = ctx.member_get(source, "__ctx2d")?;
            pixels::bitmap(ctx, &context, w, h)?
        };
        (w, h, rgba)
    };
    if !matches!(ctx.typed_array_raw(&raw),Some((1|2,n,_)) if n==w as usize*h as usize*4) {
        return Err(exception(ctx, "InvalidStateError", "Invalid image data"));
    }
    let pixels = ctx
        .typed_array_bytes(&raw)
        .ok_or_else(|| exception(ctx, "InvalidStateError", "Detached image data"))?;
    Ok(Bitmap {
        pixels,
        size: [w as usize, h as usize],
        icc: None,
    })
}

fn option(ctx: &mut Ctx, options: &Value, key: &str, allowed: &[&str]) -> Js<usize> {
    if matches!(options, Undefined | Null) {
        return Ok(0);
    }
    let value = ctx.member_get(options, key)?;
    if matches!(value, Undefined) {
        return Ok(0);
    }
    let text = ctx.coerce_string(&value)?;
    allowed
        .iter()
        .position(|s| *s == text.as_ref())
        .ok_or_else(|| ctx.make_error("TypeError", "Invalid image bitmap option"))
}
fn create(ctx: &mut Ctx, args: &[Value]) -> Js {
    let source = arg(args, 0);
    if source.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected an image source"));
    }
    let rect = match args.len() {
        1 | 2 => None,
        3 | 4 => return Err(ctx.make_error("TypeError", "Incomplete crop rectangle")),
        _ => {
            let [mut x, mut y, w, h] = values(ctx, &args[1..])?.map(int);
            if w == 0 || h == 0 {
                return Err(ctx.make_error("RangeError", "Empty crop rectangle"));
            }
            if w < 0 {
                x = x.saturating_add(w);
            }
            if h < 0 {
                y = y.saturating_add(h);
            }
            Some((
                [x, y],
                [w.unsigned_abs() as usize, h.unsigned_abs() as usize],
            ))
        }
    };
    let opts = arg(args, if rect.is_some() { 5 } else { 1 });
    let flip = option(
        ctx,
        opts,
        "imageOrientation",
        &["from-image", "flipY", "none"],
    )? == 1;
    let premultiply = option(
        ctx,
        opts,
        "premultiplyAlpha",
        &["default", "premultiply", "none"],
    )? != 2;
    let image = from_source(ctx, source)?;
    let size = rect.map_or(image.size, |(_, size)| size);
    if size[0].checked_mul(size[1]).is_none_or(|n| n > 8192 * 8192) {
        return Err(ctx.make_error("RangeError", "Image bitmap is too large"));
    }
    make_bitmap(ctx, image, rect, size, flip, premultiply)
}

pub(super) fn transfer(ctx: &mut Ctx, rgba: Vec<u8>, size: [usize; 2]) -> Js {
    make_bitmap(
        ctx,
        Bitmap {
            pixels: rgba,
            icc: None,
            size,
        },
        None,
        size,
        false,
        true,
    )
}

fn make_bitmap(
    ctx: &mut Ctx,
    image: Bitmap,
    rect: Option<([i32; 2], [usize; 2])>,
    size: [usize; 2],
    flip: bool,
    premultiply: bool,
) -> Js {
    let bitmap = instance(ctx, "ImageBitmap")?;
    webgl::lifetime::mark(ctx, &bitmap, "ImageBitmap");
    hidden(ctx, &bitmap, "__bitmapPremultiplied", Bool(premultiply))?;
    let state = Rc::new(RefCell::new(Some(image)));
    for (i, name) in ["width", "height"].into_iter().enumerate() {
        let image = state.clone();
        let get = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |_, _, _| Ok(Num(image.borrow().as_ref().map_or(0, |_| size[i]) as f64))),
        );
        ctx.define_accessor_value(&bitmap, name, Some(get), None, true);
    }
    let image = state.clone();
    let close = ctx.new_native_fn(
        "close",
        0,
        Rc::new(move |_, _, _| {
            image.borrow_mut().take();
            Ok(Undefined)
        }),
    );
    hidden(ctx, &bitmap, "close", close)?;
    let snapshot = ctx.new_native_fn(
        "__bitmapSnapshot",
        1,
        Rc::new(move |ctx, _, args| {
            let dest = ctx.coerce_string(arg(args, 0))?;
            let state = state.borrow();
            let b = state
                .as_ref()
                .ok_or_else(|| exception(ctx, "InvalidStateError", "The bitmap is closed"))?;
            let converted = match &b.icc {
                _ if &*dest == "none" => None,
                Some(profile) => transform(&b.pixels, profile, &dest),
                None if &*dest != "srgb" => transform(&b.pixels, &profile("srgb"), &dest),
                None => None,
            };
            let bytes = converted.as_deref().unwrap_or(&b.pixels);
            let mut cropped;
            let snapshot = if let Some((origin, size)) = rect {
                cropped = pixels::buffer(ctx, size[0], size[1])?;
                pixels::crop(&mut cropped, size, bytes, b.size, origin);
                &cropped[..]
            } else {
                bytes
            };
            if flip {
                let mut flipped = Vec::with_capacity(snapshot.len());
                for row in snapshot.chunks_exact(size[0] * 4).rev() {
                    flipped.extend_from_slice(row);
                }
                return Ok(Value::str(primitives::base64_encode(&flipped)));
            }
            Ok(Value::str(primitives::base64_encode(snapshot)))
        }),
    );
    hidden(ctx, &bitmap, "__bitmapSnapshot", snapshot)?;
    Ok(bitmap)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let factory = ctx.new_native_fn(
        "createImageBitmap",
        1,
        Rc::new(|ctx, _, args| {
            let result = create(ctx, args);
            promise(ctx, result)
        }),
    );
    hidden(ctx, &ctx.global_this(), "createImageBitmap", factory)
}

#[cfg(feature = "experimental-webgl")]
pub(super) fn element_node(ctx: &mut Ctx, source: &Value, tag: &str) -> Js<Option<dom::NodeId>> {
    let number = ctx.member_get(source, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &number) else {
        return Ok(None);
    };
    let state = host_state(ctx);
    if !state
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(|w| w.upgrade())
        .is_some_and(|v| ctx.values_strict_equal(&v, source))
        || !matches!(&state.doc.borrow().get(id).data,dom::NodeData::Element(el) if el.tag==tag)
    {
        return Ok(None);
    }
    Ok(Some(id))
}
