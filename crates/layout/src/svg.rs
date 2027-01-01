//! Shared SVG sizing and attribute parsing for layout and rasterization.

pub mod geometry;

/// Parse a whitespace/comma separated number list (used by transforms, points, viewBox).
pub fn parse_numbers(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // skip separators
        while i < bytes.len() && matches!(bytes[i], b' ' | b',' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        let start = i;
        if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
            i += 1;
        }
        let mut seen = false;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
            seen = true;
        }
        // exponent
        if seen && i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if seen {
            if let Ok(n) = s[start..i].parse::<f32>() {
                out.push(n);
            }
        } else if i == start {
            i += 1; // no progress; force advance past unknown byte
        }
    }
    out
}

pub fn attr<'a>(el: &'a dom::ElementData, name: &str) -> Option<&'a str> {
    if let Some(s) = el.attrs.get(name) {
        return Some(s.as_str());
    }
    // SVG keeps camelCase attribute names (viewBox, gradientUnits, …) in their canonical case, but
    // the rasterizer asks for them in lowercase; fall back to a case-insensitive match. SVG has no
    // attributes that differ only by case, so this is unambiguous.
    el.attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub fn parse_len(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Ok(value) = s.strip_suffix("px").unwrap_or(s).trim().parse::<f32>() {
        return value.is_finite().then_some(value);
    }
    // Only absolute CSS units have a basis-independent SVG viewport size.
    let (_, unit) = style::math::numeric(s)?;
    match unit.to_ascii_lowercase().as_str() {
        "px" | "cm" | "mm" | "q" | "in" | "pt" | "pc" => {
            style::math::Metrics::default().length(&s.to_ascii_lowercase(), None)
        }
        _ => None,
    }
}

/// A pair of definite lengths takes precedence. If either is missing or
/// relative, only the viewBox can supply the natural aspect ratio.
pub fn intrinsic_ratio(el: &dom::ElementData) -> Option<f32> {
    let length = |name| attr(el, name).and_then(parse_len);
    if let (Some(w), Some(h)) = (length("width"), length("height")) {
        return (w > 0. && h > 0.).then_some(w / h);
    }
    view_box_ratio(el)
}

/// The aspect ratio of a nonempty SVG coordinate system.
pub fn view_box_ratio(el: &dom::ElementData) -> Option<f32> {
    let vb = parse_numbers(attr(el, "viewbox")?);
    (vb.len() == 4 && vb[2] > 0. && vb[3] > 0.).then(|| vb[2] / vb[3])
}

/// Compute an inline `<svg>`'s intrinsic pixel size from `width`/`height` attrs, else the `viewBox`
/// w/h, else the spec default 300×150. Returns `(w, h)` (both ≥ 1).
pub fn intrinsic_size(el: &dom::ElementData) -> (f32, f32) {
    let w = attr(el, "width").and_then(parse_len);
    let h = attr(el, "height").and_then(parse_len);
    if let (Some(w), Some(h)) = (w, h) {
        return (w.max(1.0), h.max(1.0));
    }
    if let Some(vb) = attr(el, "viewbox").map(parse_numbers) {
        if vb.len() == 4 && vb[2] > 0.0 && vb[3] > 0.0 {
            let vw = vb[2];
            let vh = vb[3];
            // A viewBox supplies a ratio, not an independent length
            // for the missing dimension of a partially sized image.
            return match (w, h) {
                (Some(width), None) => (width.max(1.), (width * (vh / vw)).max(1.)),
                (None, Some(height)) => ((height * (vw / vh)).max(1.), height.max(1.)),
                _ => (vw.max(1.), vh.max(1.)),
            };
        }
    }
    (w.unwrap_or(300.0).max(1.0), h.unwrap_or(150.0).max(1.0))
}
