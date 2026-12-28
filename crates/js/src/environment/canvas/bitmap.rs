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
    let pixels = if icc
        .as_ref()
        .is_some_and(|p| p.color_space == DataColorSpace::Cmyk)
    {
        jpeg_inks(bytes)?
    } else {
        image::DynamicImage::from_decoder(decoder)
            .ok()?
            .into_rgba8()
            .into_raw()
    };
    Some(Bitmap {
        pixels,
        icc,
        size: [w as usize, h as usize],
    })
}
fn create(ctx: &mut Ctx, args: &[Value]) -> Js {
    let source = arg(args, 0);
    if source.as_obj().is_none() || !flag(ctx, source, "__blobBytes")? {
        return Err(ctx.make_error("TypeError", "Expected an image Blob"));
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
    let bytes = blob::bytes(ctx, source)?;
    let image = decode(&bytes)
        .ok_or_else(|| exception(ctx, "InvalidStateError", "Cannot decode the image"))?;
    let size = rect.map_or(image.size, |(_, size)| size);
    if size[0].checked_mul(size[1]).is_none_or(|n| n > 8192 * 8192) {
        return Err(ctx.make_error("RangeError", "Image bitmap is too large"));
    }
    let bitmap = instance(ctx, "ImageBitmap")?;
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
