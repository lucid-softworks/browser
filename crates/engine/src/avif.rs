//! Still AVIF decoding. The image crate's default AVIF feature only encodes.
use crate::{DecodedImage, MAX_IMAGE_PIXELS};

pub(super) fn decode(bytes: &[u8]) -> Option<DecodedImage> {
    // Images already decode on resource workers. Bound the frame before
    // allocation and avoid starting a separate thread pool for each photo.
    let options = heifer::Options::default()
        .with_max_pixels(MAX_IMAGE_PIXELS)
        .with_max_threads(1);
    let Ok(image) = heifer::decode_srgb_rgba8(bytes, &options) else {
        return truncated_still(bytes);
    };
    Some(DecodedImage {
        half: Default::default(),
        vector_ratio: None,
        svg_bytes: None,
        animation: None,
        rgba: image.data,
        w: image.width,
        h: image.height,
    })
}

/// A complete primary image description can establish natural size before
/// the AV1 payload is available. In this case Chromium fires load and paints
/// transparent pixels. Without container color information the decoder needs
/// the coded frame, so a short read must still fail.
fn truncated_still(bytes: &[u8]) -> Option<DecodedImage> {
    use heifer_isobmff::boxes::{ColorInfo, Property};
    let mut at = 0;
    loop {
        let remaining = bytes.get(at..)?;
        let header = heifer_isobmff::read_box_header(remaining).ok()?;
        let size = usize::try_from(header.size?).ok()?;
        if size > remaining.len() {
            if header.box_type.0 != *b"mdat" {
                return None;
            }
            break;
        }
        at += size;
    }
    let file = heifer::HeifFile::parse(&bytes[..at]).ok()?;
    let item = file.primary_item().ok()?;
    if item.item_type.0 != *b"av01" || item.location.is_none() {
        return None;
    }
    file.av1_config(item.id).ok()??;
    if !file
        .item_properties(item.id)
        .ok()?
        .any(|prop| matches!(prop, Property::Color(ColorInfo::Nclx { .. })))
    {
        return None;
    }
    let (w, h) = file.image_size(item.id).ok()??;
    let pixels = u64::from(w) * u64::from(h);
    if pixels == 0 || pixels > MAX_IMAGE_PIXELS {
        return None;
    }
    Some(DecodedImage {
        half: Default::default(),
        vector_ratio: None,
        svg_bytes: None,
        animation: None,
        rgba: vec![0; pixels as usize * 4],
        w,
        h,
    })
}

#[cfg(test)]
mod tests {
    use crate::resources::decode_image;
    use image::{codecs::avif::AvifEncoder, ExtendedColorType, ImageEncoder};

    #[test]
    fn short_avif_media_needs_complete_size_and_color_metadata() {
        use heifer_isobmff::{
            boxes::{Av1Config, ColorInfo},
            writer::{Av1ImageSpec, HeifWriter},
        };
        let truncated = |w, h, color| {
            let mut writer = HeifWriter::new();
            let config = Av1Config::parse(&[0x81, 0, 12, 0]).unwrap();
            let mut spec = Av1ImageSpec::new(w, h, config, &[0; 12]);
            spec.color = color;
            writer.add_av1_image(&spec);
            let mut bytes = writer.finish();
            bytes.truncate(bytes.len() - 2);
            bytes
        };
        let color = Some(ColorInfo::Nclx {
            primaries: 1,
            transfer: 13,
            matrix: 1,
            full_range: true,
        });
        let bytes = truncated(8, 4, color.clone());
        let image = decode_image(&bytes).unwrap();
        assert_eq!((image.w, image.h), (8, 4));
        assert_eq!(image.rgba, vec![0; 8 * 4 * 4]);
        assert!(decode_image(&truncated(8, 4, None)).is_none());
        assert!(decode_image(&truncated(8192, 4097, color)).is_none());
        assert!(decode_image(&bytes[..bytes.len() / 2]).is_none());
    }

    #[test]
    fn still_avif_preserves_dimensions_colour_and_alpha() {
        let mut bytes = Vec::new();
        AvifEncoder::new_with_speed_quality(&mut bytes, 10, 100)
            .write_image(
                &[240, 20, 20, 128].repeat(32),
                8,
                4,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        let image = decode_image(&bytes).unwrap();
        assert_eq!((image.w, image.h), (8, 4));
        assert_eq!(image.rgba.len(), 8 * 4 * 4);
        let pixel = &image.rgba[..4];
        assert!(pixel[0] > 220 && pixel[1] < 40 && pixel[2] < 40);
        assert!(pixel[3].abs_diff(128) <= 1);
        assert!(decode_image(&bytes[..16]).is_none());
    }
}
