//! Candidate selection shared by the image loader and HTMLImageElement.currentSrc.
use dom::ElementData;

fn positive_integer(s: &str) -> Option<f64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<f64>().ok().filter(|n| *n > 0. && n.is_finite())
}

fn density(descriptors: &str, slot: f64) -> Option<(f64, bool)> {
    let (mut width, mut height, mut scale) = (None, None, None);
    for descriptor in descriptors.split_ascii_whitespace() {
        if let Some(w) = descriptor.strip_suffix('w').filter(|_| width.is_none()) {
            width = Some(positive_integer(w)?);
        } else if let Some(h) = descriptor.strip_suffix('h').filter(|_| height.is_none()) {
            height = Some(positive_integer(h)?);
        } else {
            let x = descriptor.strip_suffix('x').filter(|_| scale.is_none())?;
            // HTML floating-point syntax excludes a leading plus and a
            // decimal point without a following digit, unlike Rust's parser.
            if x.starts_with('+') || x.split(['e', 'E']).next()?.ends_with('.') {
                return None;
            }
            let x = x.parse::<f64>().ok()?;
            if !x.is_finite() || x < 0. {
                return None;
            }
            scale = Some(x);
        }
    }
    match (width, scale) {
        (Some(w), None) => Some((w / slot, true)),
        (None, x) if height.is_none() => Some((x.unwrap_or(1.), false)),
        _ => None,
    }
}

fn source_size(img: &ElementData, viewport: f64) -> f64 {
    let Some(size) = img.attrs.get("sizes") else {
        return viewport;
    };
    // Simple source sizes. In the absence of a usable length HTML defaults to 100vw.
    let size = size.trim_ascii();
    let px = size
        .strip_suffix("px")
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| {
            size.strip_suffix("vw")?
                .parse::<f64>()
                .ok()
                .map(|v| v * viewport / 100.)
        });
    px.filter(|n| n.is_finite() && *n >= 0.).unwrap_or(viewport)
}

/// Select the smallest density meeting the device scale, or the largest
/// available below it. Equal densities retain the first candidate.
pub fn image_source(img: &ElementData, viewport: (f32, f32, f32)) -> Option<&str> {
    let src = (img.tag != "source")
        .then_some(&img.attrs)
        .and_then(|attrs| attrs.get("src"))
        .map(|s| s.trim_ascii())
        .filter(|s| !s.is_empty());
    let Some(mut input) = img.attrs.get("srcset").map(String::as_str) else {
        return src;
    };
    let slot = source_size(img, viewport.0.into());
    let target = f64::from(viewport.2);
    let mut best = None;
    let mut consider = |url, scale| {
        if best.is_none_or(|(_, previous)| {
            if previous >= target {
                scale >= target && scale < previous
            } else {
                scale > previous
            }
        }) {
            best = Some((url, scale));
        }
    };
    let mut use_src = true;
    loop {
        input = input.trim_start_matches(|c: char| c == ',' || c.is_ascii_whitespace());
        if input.is_empty() {
            break;
        }
        // Commas within URLs are significant, especially in data URLs.
        let end = input
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(input.len());
        let (url, rest) = input.split_at(end);
        input = rest;
        let (url, descriptors) = if url.ends_with(',') {
            (url.trim_end_matches(','), "")
        } else {
            let mut in_parens = false;
            let end = rest
                .find(|c| {
                    match c {
                        '(' => in_parens = true,
                        ')' => in_parens = false,
                        _ => {}
                    }
                    c == ',' && !in_parens
                })
                .unwrap_or(rest.len());
            input = &rest[end..];
            (url, &rest[..end])
        };
        if let Some((scale, width)) = density(descriptors, slot) {
            use_src &= !width && scale != 1.;
            consider(url, scale);
        }
    }
    if let Some(url) = src.filter(|_| use_src) {
        consider(url, 1.);
    }
    best.map(|(url, _)| url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn candidate_order_and_src_fallback_follow_descriptors() {
        let mut img = ElementData::default();
        img.attrs.insert("src".into(), "fallback".into());
        for (input, dpr, want) in [
            ("large 2x", 1., "fallback"),
            ("large 2x", 2., "large"),
            ("bad 2x 3x, first, second 1x", 1., "first"),
            ("small 400w, large 800w", 1., "large"),
            ("bad (, ignored, ), data:,a 1x", 1., "data:,a"),
            ("bad 2h, bad +2x, bad 1.w", 1., "fallback"),
        ] {
            img.attrs.insert("srcset".into(), input.into());
            assert_eq!(image_source(&img, (600., 400., dpr)), Some(want), "{input}");
        }
        img.attrs.insert("sizes".into(), "50vw".into());
        img.attrs
            .insert("srcset".into(), "small 400w, large 800w".into());
        assert_eq!(image_source(&img, (600., 400., 1.)), Some("small"));
    }
}
