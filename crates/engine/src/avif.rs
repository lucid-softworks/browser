//! Still AVIF decoding. The image crate's default AVIF feature only encodes.
use crate::{DecodedImage, MAX_IMAGE_PIXELS};

pub(super) fn decode(bytes: &[u8]) -> Option<DecodedImage> {
    // Images already decode on resource workers. Bound the frame before
    // allocation and avoid starting a separate thread pool for each photo.
    let options = heifer::Options::default()
        .with_max_pixels(MAX_IMAGE_PIXELS)
        .with_max_threads(1);
    let image = heifer::decode_srgb_rgba8(bytes, &options).ok()?;
    Some(DecodedImage {
        vector_ratio: None,
        svg_bytes: None,
        animation: None,
        rgba: image.data,
        w: image.width,
        h: image.height,
    })
}

#[cfg(test)]
mod tests {
    use crate::resources::decode_image;
    use image::{codecs::avif::AvifEncoder, ExtendedColorType, ImageEncoder};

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
