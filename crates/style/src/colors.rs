use crate::*;

/// Parse a color to opaque `(r, g, b)`. Supports hex (`#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa`),
/// named colors, and the functional forms `rgb()`/`rgba()`, `hsl()`/`hsla()`, `oklch()`, and
/// `oklab()` and `lab()`. Alpha is parsed but dropped (treated as opaque). Returns `None` if unrecognized.
///
/// `current` supplies the value of `currentColor`; `inherited` supplies the value used for
/// `inherit`. Keywords `transparent`/`initial` return `None` (caller treats as "no change /
/// no color").
pub(crate) fn parse_color_ctx(
    val: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
) -> Option<(u8, u8, u8)> {
    let v = val.trim();
    let lower = v.to_ascii_lowercase();

    if lower.contains('(') {
        let c = parse_rgba_ctx(&lower, current, inherited)?;
        return Some((c.r, c.g, c.b));
    }
    // Keywords.
    match lower.as_str() {
        "currentcolor" => return Some(current),
        "inherit" => return Some(inherited),
        "transparent" | "initial" | "unset" | "none" | "revert" => return None,
        _ => {}
    }

    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex(hex);
    }

    parse_named_color(&lower)
}

/// Convenience wrapper used where no element context is needed (currentColor/inherit map to a
/// neutral default). Prefer [`parse_color_ctx`] in the cascade.
#[cfg(test)]
pub(crate) fn parse_color(val: &str) -> Option<(u8, u8, u8)> {
    parse_color_ctx(val, (0, 0, 0), (0, 0, 0))
}

/// Parse a color into [`Rgba`], preserving alpha (unlike [`parse_color_ctx`] which drops it).
/// Handles `transparent` (→ alpha 0), `#rgba`/`#rrggbbaa` hex alpha, and the `/ alpha` or
/// 4th-component alpha of `rgba()`/`hsla()`. `currentColor` resolves to `current` (opaque).
/// Used by gradients and box-shadows where alpha matters. Returns `None` if unrecognized.
pub fn parse_rgba_ctx(val: &str, current: (u8, u8, u8), inherited: (u8, u8, u8)) -> Option<Rgba> {
    let v = val.trim();
    let lower = v.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("contrast-color(")
        .and_then(|s| s.strip_suffix(')'))
    {
        if inner.matches('(').take(32).count() >= 32 {
            return None;
        }
        let c = parse_rgba_ctx(inner, current, inherited)?;
        let [r, g, b] = [c.r, c.g, c.b].map(|n| crate::color_mix::linear_channel(n as f32 / 255.));
        // Compare the WCAG contrast ratios of black and white against this color.
        let lightness = 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05;
        let v = if 1.05 / lightness >= lightness / 0.05 {
            255
        } else {
            0
        };
        return Some(Rgba {
            r: v,
            g: v,
            b: v,
            a: 255,
        });
    }
    if lower.starts_with("rgb") && lower.contains("calc(") && !lower.contains("from ") {
        let [r, g, b, a] = crate::relative_rgb::rgb_origin(&lower)?.map(Option::unwrap_or_default);
        return Some(Rgba {
            r: r.round() as u8,
            g: g.round() as u8,
            b: b.round() as u8,
            a: (a * 255.).round() as u8,
        });
    }
    if lower.starts_with("color-mix(")
        || ((lower.starts_with("lab(") || lower.starts_with("oklab(")) && lower.contains("from "))
        || lower.starts_with("hwb(")
        || ((lower.starts_with("oklch(") || lower.starts_with("hsl("))
            && (lower.contains("none") || lower.contains("from ")))
    {
        return crate::color_mix::compute(&lower, current).map(|(c, _)| c);
    }
    if lower.starts_with("color(") || lower.starts_with("lab(") || lower.starts_with("lch(") {
        return crate::absolute_color::compute(&lower, crate::cascade::root_em()).map(|(c, _)| c);
    }
    match lower.as_str() {
        "currentcolor" => {
            return Some(Rgba {
                r: current.0,
                g: current.1,
                b: current.2,
                a: 255,
            })
        }
        "inherit" => {
            return Some(Rgba {
                r: inherited.0,
                g: inherited.1,
                b: inherited.2,
                a: 255,
            })
        }
        "transparent" => {
            return Some(Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            })
        }
        "initial" | "unset" | "none" | "revert" => return None,
        _ => {}
    }
    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex_alpha(hex);
    }
    // Functional form: extract alpha from the args, then defer the rgb to parse_color_function.
    if let Some(open) = v.find('(') {
        if v.ends_with(')') {
            let func = v[..open].trim().to_ascii_lowercase();
            let inner = &v[open + 1..v.len() - 1];
            let (r, g, b) = parse_color_function(&func, inner)?;
            let alpha = parse_func_alpha(inner).unwrap_or(255);
            return Some(Rgba { r, g, b, a: alpha });
        }
    }
    parse_named_color(&lower).map(|(r, g, b)| Rgba { r, g, b, a: 255 })
}

/// CSSOM serializes hex and absolute numeric RGB colors as sRGB. Preserve
/// keywords, substitutions, relative channels and math for their own serializers.
pub fn serialize_legacy_rgb(value: &str) -> Option<String> {
    let color = if let Some(hex) = value.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        parse_hex_alpha(hex)?
    } else {
        let (name, args) = value.split_once('(')?;
        if !name.eq_ignore_ascii_case("rgb") && !name.eq_ignore_ascii_case("rgba") {
            return None;
        }
        let args = args.strip_suffix(')')?;
        if !args
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_whitespace() || b"+-.,/%eE".contains(&b))
        {
            return None;
        }
        let (r, g, b) = parse_color_function("rgb", args)?;
        let a = parse_func_alpha(args).unwrap_or(255);
        Rgba { r, g, b, a }
    };
    Some(crate::computed_style::rgba_str(
        (color.r, color.g, color.b),
        color.a,
    ))
}

/// Extract the alpha byte from a functional color's argument body (between the parens). Looks for
/// either a `/ <alpha>` segment or a 4th comma/space-separated component. `None` if no alpha.
pub(crate) fn parse_func_alpha(inner: &str) -> Option<u8> {
    // `/ alpha` form (modern syntax).
    if let Some(slash) = inner.split('/').nth(1) {
        return alpha_to_u8(slash.trim());
    }
    // Legacy 4-component form: rgba(r,g,b,a) / hsla(h,s,l,a).
    let toks: Vec<&str> = inner
        .split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if toks.len() >= 4 {
        return alpha_to_u8(toks[3]);
    }
    None
}

/// Parse an alpha token (`0.5`, `50%`, `1`) into a 0..=255 byte.
pub(crate) fn alpha_to_u8(tok: &str) -> Option<u8> {
    let t = tok.trim();
    let f = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else {
        t.parse::<f32>().ok()?
    };
    Some((f.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Parse a hex color preserving alpha (`#rgba`/`#rrggbbaa` carry alpha; `#rgb`/`#rrggbb` → opaque).
pub(crate) fn parse_hex_alpha(hex: &str) -> Option<Rgba> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let h = hex;
    let hx = |s: &str| u8::from_str_radix(s, 16).ok();
    match h.len() {
        3 => {
            let (r, g, b) = parse_hex(h)?;
            Some(Rgba { r, g, b, a: 255 })
        }
        4 => {
            let (r, g, b) = parse_hex(&h[0..3])?;
            let a = hx(&h[3..4])?;
            Some(Rgba { r, g, b, a: a * 17 })
        }
        6 => {
            let (r, g, b) = parse_hex(h)?;
            Some(Rgba { r, g, b, a: 255 })
        }
        8 => {
            let (r, g, b) = parse_hex(&h[0..6])?;
            let a = hx(&h[6..8])?;
            Some(Rgba { r, g, b, a })
        }
        _ => None,
    }
}

/// Parse a functional color body (the text between the parens), given the lowercased function
/// name. Handles `rgb`/`rgba`/`hsl`/`hsla`/`oklch`/`oklab`.
pub(crate) fn parse_color_function(func: &str, inner: &str) -> Option<(u8, u8, u8)> {
    // Relative-color syntax (`rgb(from red r g b)`) and other exotic forms are not supported;
    // bail out so the caller can fall back rather than mis-parse.
    if inner.trim_start().to_ascii_lowercase().starts_with("from ") {
        return None;
    }
    // Split on commas and/or whitespace; also strip an optional `/ alpha` segment.
    let main = inner.split('/').next().unwrap_or(inner);
    let toks: Vec<&str> = main
        .split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    match func {
        "rgb" | "rgba" => {
            if main.contains(',') {
                // Legacy RGB syntax requires homogeneous channel units.
                let parts: Vec<_> = main.split(',').map(str::trim).collect();
                if !matches!(parts.len(), 3 | 4)
                    || inner.contains('/')
                    || parts.len() != toks.len()
                    || parts[..3]
                        .iter()
                        .any(|v| v.ends_with('%') != parts[0].ends_with('%'))
                    || parts.get(3).is_some_and(|v| alpha_to_u8(v).is_none())
                {
                    return None;
                }
            } else if toks.len() != 3
                || inner
                    .split_once('/')
                    .is_some_and(|(_, alpha)| alpha_to_u8(alpha).is_none())
            {
                return None;
            }
            Some((
                parse_rgb_component(toks[0])?,
                parse_rgb_component(toks[1])?,
                parse_rgb_component(toks[2])?,
            ))
        }
        "hsl" | "hsla" => {
            // Legacy comma-separated HSL requires percentages for both
            // saturation and lightness, even when the value is zero.
            if toks.len() < 3
                || (inner.contains(',') && (!toks[1].ends_with('%') || !toks[2].ends_with('%')))
            {
                return None;
            }
            let h = parse_number(toks[0])?;
            let s = parse_percent_or_unit(toks[1])?; // 0..1
            let l = parse_percent_or_unit(toks[2])?; // 0..1
            Some(hsl_to_rgb(h, s, l))
        }
        "oklch" => {
            if toks.len() < 3 {
                return None;
            }
            let l = parse_percent_or_unit(toks[0])?; // 0..1 (or %)
            let c = parse_number(toks[1])?;
            let h = parse_number(toks[2])?;
            Some(oklch_to_srgb(l, c, h))
        }
        "oklab" => {
            if toks.len() < 3 {
                return None;
            }
            let l = parse_percent_or_unit(toks[0])?;
            let a = parse_number(toks[1])?;
            let b = parse_number(toks[2])?;
            Some(oklab_to_srgb(l, a, b))
        }
        _ => None,
    }
}

/// Parse an rgb channel: `0..255` integer/float, or a percentage `0%..100%`.
pub(crate) fn parse_rgb_component(tok: &str) -> Option<u8> {
    if let Some(p) = tok.strip_suffix('%') {
        let pct = p.trim().parse::<f32>().ok()?;
        return Some((pct / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8);
    }
    let n = tok.parse::<f32>().ok()?;
    Some(n.round().clamp(0.0, 255.0) as u8)
}

/// Parse a bare number (drops a trailing `deg`/`rad`/`turn` unit on angles, treating the value
/// as already in the natural unit for the caller — degrees for hue, etc.).
pub(crate) fn parse_number(tok: &str) -> Option<f32> {
    let t = tok.trim();
    for unit in ["deg", "grad", "rad", "turn"] {
        if let Some(stripped) = t.strip_suffix(unit) {
            let v = stripped.trim().parse::<f32>().ok()?;
            return Some(match unit {
                "deg" => v,
                "grad" => v * 0.9,
                "rad" => v.to_degrees(),
                "turn" => v * 360.0,
                _ => v,
            });
        }
    }
    t.parse::<f32>().ok()
}

/// Parse a value that may be a percentage (`50%` → 0.5) or a unitless number used as-is.
/// Parse a bare `<percentage>` token (`"50%"` → `Some(50.0)`); `None` for anything else.
pub(crate) fn parse_percent(val: &str) -> Option<f32> {
    val.trim()
        .strip_suffix('%')
        .and_then(|p| p.trim().parse::<f32>().ok())
}

pub(crate) fn parse_percent_or_unit(tok: &str) -> Option<f32> {
    if let Some(p) = tok.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| v / 100.0);
    }
    tok.trim().parse::<f32>().ok()
}

/// HSL (h in degrees, s/l in 0..1) → sRGB 8-bit.
pub(crate) fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let [r, g, b] = hsl_to_srgb(h, s, l).map(|n| (n * 255.).round() as u8);
    (r, g, b)
}

pub(crate) fn hsl_to_srgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r1 + m, g1 + m, b1 + m]
}

/// OKLCH (L 0..1, C chroma, H degrees) → sRGB 8-bit.
pub(crate) fn oklch_to_srgb(l: f32, c: f32, h: f32) -> (u8, u8, u8) {
    let hr = h.to_radians();
    oklab_to_srgb(l, c * hr.cos(), c * hr.sin())
}

/// OKLab (L 0..1, a, b) → sRGB 8-bit. Uses the standard OKLab→linear-sRGB matrices, then the
/// sRGB transfer function, clamped to [0, 255].
pub(crate) fn oklab_to_srgb(l: f32, a: f32, b: f32) -> (u8, u8, u8) {
    let [r, g, b] = oklab_to_linear(l, a, b).map(srgb_encode);
    (r, g, b)
}

pub(crate) fn oklab_to_linear(l: f32, a: f32, b: f32) -> [f32; 3] {
    // OKLab → LMS' (cube of intermediate).
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let lc = l_ * l_ * l_;
    let mc = m_ * m_ * m_;
    let sc = s_ * s_ * s_;

    // LMS → linear sRGB.
    let lr = 4.076_741_7 * lc - 3.307_711_6 * mc + 0.230_969_94 * sc;
    let lg = -1.268_438 * lc + 2.609_757_4 * mc - 0.341_319_38 * sc;
    let lb = -0.004_196_086 * lc - 0.703_418_6 * mc + 1.707_614_7 * sc;

    [lr, lg, lb]
}

/// Linear sRGB component (0..1, may be out of range) → gamma-encoded 8-bit, clamped.
pub(crate) fn srgb_encode(c: f32) -> u8 {
    (srgb_transfer(c.clamp(0., 1.)) * 255.).round() as u8
}

/// Extended sRGB retains negative and out-of-gamut values during conversion.
pub(crate) fn srgb_transfer(c: f32) -> f32 {
    let sign = c.signum();
    let c = c.abs();
    let v = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    sign * v
}

pub(crate) fn parse_named_color(lower: &str) -> Option<(u8, u8, u8)> {
    named_color(lower).or_else(|| system_color(lower))
}

/// CSS Color 4 named sRGB colors, keyed by their ASCII-lowercase spelling.
/// The transparent and currentColor keywords have separate alpha and inheritance rules.
pub fn named_color(lower: &str) -> Option<(u8, u8, u8)> {
    Some(match lower {
        "aliceblue" => (240, 248, 255),
        "antiquewhite" => (250, 235, 215),
        "aqua" | "cyan" => (0, 255, 255),
        "aquamarine" => (127, 255, 212),
        "azure" => (240, 255, 255),
        "beige" => (245, 245, 220),
        "bisque" => (255, 228, 196),
        "black" => (0, 0, 0),
        "blanchedalmond" => (255, 235, 205),
        "blue" => (0, 0, 255),
        "blueviolet" => (138, 43, 226),
        "brown" => (165, 42, 42),
        "burlywood" => (222, 184, 135),
        "cadetblue" => (95, 158, 160),
        "chartreuse" => (127, 255, 0),
        "chocolate" => (210, 105, 30),
        "coral" => (255, 127, 80),
        "cornflowerblue" => (100, 149, 237),
        "cornsilk" => (255, 248, 220),
        "crimson" => (220, 20, 60),
        "darkblue" => (0, 0, 139),
        "darkcyan" => (0, 139, 139),
        "darkgoldenrod" => (184, 134, 11),
        "darkgray" | "darkgrey" => (169, 169, 169),
        "darkgreen" => (0, 100, 0),
        "darkkhaki" => (189, 183, 107),
        "darkmagenta" => (139, 0, 139),
        "darkolivegreen" => (85, 107, 47),
        "darkorange" => (255, 140, 0),
        "darkorchid" => (153, 50, 204),
        "darkred" => (139, 0, 0),
        "darksalmon" => (233, 150, 122),
        "darkseagreen" => (143, 188, 143),
        "darkslateblue" => (72, 61, 139),
        "darkslategray" | "darkslategrey" => (47, 79, 79),
        "darkturquoise" => (0, 206, 209),
        "darkviolet" => (148, 0, 211),
        "deeppink" => (255, 20, 147),
        "deepskyblue" => (0, 191, 255),
        "dimgray" | "dimgrey" => (105, 105, 105),
        "dodgerblue" => (30, 144, 255),
        "firebrick" => (178, 34, 34),
        "floralwhite" => (255, 250, 240),
        "forestgreen" => (34, 139, 34),
        "fuchsia" | "magenta" => (255, 0, 255),
        "gainsboro" => (220, 220, 220),
        "ghostwhite" => (248, 248, 255),
        "gold" => (255, 215, 0),
        "goldenrod" => (218, 165, 32),
        "gray" | "grey" => (128, 128, 128),
        "green" => (0, 128, 0),
        "greenyellow" => (173, 255, 47),
        "honeydew" => (240, 255, 240),
        "hotpink" => (255, 105, 180),
        "indianred" => (205, 92, 92),
        "indigo" => (75, 0, 130),
        "ivory" => (255, 255, 240),
        "khaki" => (240, 230, 140),
        "lavender" => (230, 230, 250),
        "lavenderblush" => (255, 240, 245),
        "lawngreen" => (124, 252, 0),
        "lemonchiffon" => (255, 250, 205),
        "lightblue" => (173, 216, 230),
        "lightcoral" => (240, 128, 128),
        "lightcyan" => (224, 255, 255),
        "lightgoldenrodyellow" => (250, 250, 210),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "lightgreen" => (144, 238, 144),
        "lightpink" => (255, 182, 193),
        "lightsalmon" => (255, 160, 122),
        "lightseagreen" => (32, 178, 170),
        "lightskyblue" => (135, 206, 250),
        "lightslategray" | "lightslategrey" => (119, 136, 153),
        "lightsteelblue" => (176, 196, 222),
        "lightyellow" => (255, 255, 224),
        "lime" => (0, 255, 0),
        "limegreen" => (50, 205, 50),
        "linen" => (250, 240, 230),
        "maroon" => (128, 0, 0),
        "mediumaquamarine" => (102, 205, 170),
        "mediumblue" => (0, 0, 205),
        "mediumorchid" => (186, 85, 211),
        "mediumpurple" => (147, 112, 219),
        "mediumseagreen" => (60, 179, 113),
        "mediumslateblue" => (123, 104, 238),
        "mediumspringgreen" => (0, 250, 154),
        "mediumturquoise" => (72, 209, 204),
        "mediumvioletred" => (199, 21, 133),
        "midnightblue" => (25, 25, 112),
        "mintcream" => (245, 255, 250),
        "mistyrose" => (255, 228, 225),
        "moccasin" => (255, 228, 181),
        "navajowhite" => (255, 222, 173),
        "navy" => (0, 0, 128),
        "oldlace" => (253, 245, 230),
        "olive" => (128, 128, 0),
        "olivedrab" => (107, 142, 35),
        "orange" => (255, 165, 0),
        "orangered" => (255, 69, 0),
        "orchid" => (218, 112, 214),
        "palegoldenrod" => (238, 232, 170),
        "palegreen" => (152, 251, 152),
        "paleturquoise" => (175, 238, 238),
        "palevioletred" => (219, 112, 147),
        "papayawhip" => (255, 239, 213),
        "peachpuff" => (255, 218, 185),
        "peru" => (205, 133, 63),
        "pink" => (255, 192, 203),
        "plum" => (221, 160, 221),
        "powderblue" => (176, 224, 230),
        "purple" => (128, 0, 128),
        "rebeccapurple" => (102, 51, 153),
        "red" => (255, 0, 0),
        "rosybrown" => (188, 143, 143),
        "royalblue" => (65, 105, 225),
        "saddlebrown" => (139, 69, 19),
        "salmon" => (250, 128, 114),
        "sandybrown" => (244, 164, 96),
        "seagreen" => (46, 139, 87),
        "seashell" => (255, 245, 238),
        "sienna" => (160, 82, 45),
        "silver" => (192, 192, 192),
        "skyblue" => (135, 206, 235),
        "slateblue" => (106, 90, 205),
        "slategray" | "slategrey" => (112, 128, 144),
        "snow" => (255, 250, 250),
        "springgreen" => (0, 255, 127),
        "steelblue" => (70, 130, 180),
        "tan" => (210, 180, 140),
        "teal" => (0, 128, 128),
        "thistle" => (216, 191, 216),
        "tomato" => (255, 99, 71),
        "turquoise" => (64, 224, 208),
        "violet" => (238, 130, 238),
        "wheat" => (245, 222, 179),
        "white" => (255, 255, 255),
        "whitesmoke" => (245, 245, 245),
        "yellow" => (255, 255, 0),
        "yellowgreen" => (154, 205, 50),
        _ => return None,
    })
}

/// CSS system colors (a light-theme palette). Only resolved when forced colors mode is active —
/// outside it, returning `None` (unknown) keeps these keywords inert so they don't change rendering
/// for pages that aren't being run in forced colors. The exact values only need to be self-consistent
/// so a property forced to `CanvasText` renders the same as an element that names `CanvasText`.
/// Whether `lower` (already lowercased) is a CSS system color keyword — independent of forced
/// colors mode (used to detect author-specified system colors, which forced colors preserves).
pub fn is_system_color_keyword(lower: &str) -> bool {
    matches!(
        lower,
        "canvas"
            | "window"
            | "buttonface"
            | "field"
            | "infobackground"
            | "canvastext"
            | "windowtext"
            | "buttontext"
            | "fieldtext"
            | "infotext"
            | "menutext"
            | "captiontext"
            | "graytext"
            | "linktext"
            | "visitedtext"
            | "activetext"
            | "highlight"
            | "selecteditem"
            | "accentcolor"
            | "highlighttext"
            | "selecteditemtext"
            | "accentcolortext"
            | "buttonborder"
            | "threedface"
            | "buttonshadow"
            | "mark"
            | "marktext"
    )
}

pub fn system_color(lower: &str) -> Option<(u8, u8, u8)> {
    Some(match lower {
        "canvas" | "window" | "buttonface" | "field" | "infobackground" => (255, 255, 255),
        "canvastext" | "windowtext" | "buttontext" | "fieldtext" | "infotext" | "menutext"
        | "captiontext" => (0, 0, 0),
        "graytext" => (128, 128, 128),
        "linktext" => (0, 0, 238),
        "visitedtext" => (85, 26, 139),
        "activetext" => (255, 0, 0),
        "highlight" | "selecteditem" | "accentcolor" => (0, 120, 215),
        "highlighttext" | "selecteditemtext" | "accentcolortext" => (255, 255, 255),
        "buttonborder" | "threedface" | "buttonshadow" => (128, 128, 128),
        "mark" => (255, 255, 0),
        "marktext" => (0, 0, 0),
        _ => return None,
    })
}

pub(crate) fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let h = hex;
    let hx = |s: &str| u8::from_str_radix(s, 16).ok();
    match h.len() {
        // #rgb
        3 => {
            let r = hx(&h[0..1])?;
            let g = hx(&h[1..2])?;
            let b = hx(&h[2..3])?;
            Some((r * 17, g * 17, b * 17))
        }
        // #rgba — drop alpha.
        4 => {
            let r = hx(&h[0..1])?;
            let g = hx(&h[1..2])?;
            let b = hx(&h[2..3])?;
            Some((r * 17, g * 17, b * 17))
        }
        // #rrggbb
        6 => {
            let r = hx(&h[0..2])?;
            let g = hx(&h[2..4])?;
            let b = hx(&h[4..6])?;
            Some((r, g, b))
        }
        // #rrggbbaa — drop alpha.
        8 => {
            let r = hx(&h[0..2])?;
            let g = hx(&h[2..4])?;
            let b = hx(&h[4..6])?;
            Some((r, g, b))
        }
        _ => None,
    }
}

#[test]
fn malformed_color_tokens_do_not_override_the_cascade() {
    for invalid in ["# ff0000", "#éé", "rgb(100%, 0, 0)", "rgb(0,0,0,)"] {
        assert_eq!(parse_color(invalid), None, "{invalid}");
    }
    assert_eq!(parse_color("rgb(100% 0 0)"), Some((255, 0, 0)));
}
