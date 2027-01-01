//! Absolute lab(), lch() and color() components stay in their declared space for CSSOM.
//! Only the eight-bit paint value goes through linear sRGB and gamut clipping.
use crate::{
    lengths::eval_color_channel, parse_percent_or_unit, srgb_encode, tokenize_paren_aware, Rgba,
};

struct Color {
    space: String,
    values: [Option<f32>; 4],
    text: String,
}

// Multiplying the color-space matrices in CSS Color 4 into XYZ -> linear
// sRGB (including D50 -> D65 adaptation where needed) avoids intermediate
// rounding. https://www.w3.org/TR/css-color-4/#color-conversion-code
fn paint(space: &str, components: [Option<f32>; 4]) -> Rgba {
    let [r, g, b, alpha] = components.map(Option::unwrap_or_default);
    let byte = |n: f32| (n.clamp(0., 1.) * 255.).round() as u8;
    if space == "lch" {
        let hue = b.to_radians();
        return paint("lab", [r, g * hue.cos(), g * hue.sin(), alpha].map(Some));
    }
    if space == "lab" {
        // CSS Color 4 Lab uses the D50 white point. Reuse the adapted
        // XYZ matrix below so conversion and clipping only happen for paint.
        let fy = (r + 16.) / 116.;
        let inverse = |t: f32| {
            if t > 6. / 29. {
                t * t * t
            } else {
                (116. * t - 16.) * 27. / 24389.
            }
        };
        let x = inverse(fy + g / 500.) * (0.3457 / 0.3585);
        let y = inverse(fy);
        let z = inverse(fy - b / 200.) * (0.2958 / 0.3585);
        return paint("xyz-d50", [Some(x), Some(y), Some(z), Some(alpha)]);
    }
    let linear = [r, g, b].map(|v| {
        let x = v.abs();
        v.signum()
            * match space {
                "display-p3" if x <= 0.04045 => x / 12.92,
                "display-p3" => ((x + 0.055) / 1.055).powf(2.4),
                "prophoto-rgb" if x <= 1. / 32. => x / 16.,
                "prophoto-rgb" => x.powf(1.8),
                "a98-rgb" => x.powf(563. / 256.),
                "rec2020" => x.powf(2.4),
                _ => x,
            }
    });
    let matrix = match space {
        "display-p3" | "display-p3-linear" => [
            [1.22494, -0.22494, 0.],
            [-0.042057, 1.042057, 0.],
            [-0.019638, -0.078636, 1.098274],
        ],
        "xyz-d65" => [
            [3.24097, -1.537383, -0.498611],
            [-0.969244, 1.875968, 0.041555],
            [0.05563, -0.203977, 1.056972],
        ],
        "xyz-d50" => [
            [3.134136, -1.617386, -0.490662],
            [-0.978795, 1.916254, 0.033443],
            [0.071955, -0.228977, 1.405386],
        ],
        "prophoto-rgb" => [
            [2.034381, -0.727636, -0.306745],
            [-0.228826, 1.231743, -0.002917],
            [-0.008559, -0.153267, 1.161826],
        ],
        "a98-rgb" => [
            [1.398356, -0.398356, 0.],
            [0., 1., 0.],
            [0., -0.042929, 1.042929],
        ],
        "rec2020" => [
            [1.660491, -0.587641, -0.07285],
            [-0.12455, 1.1329, -0.008349],
            [-0.018151, -0.100579, 1.11873],
        ],
        _ => [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
    };
    let [r, g, b] = if space == "srgb" {
        [r, g, b].map(byte)
    } else {
        matrix.map(|row| srgb_encode(row.into_iter().zip(linear).map(|(a, x)| a * x).sum()))
    };
    Rgba {
        r,
        g,
        b,
        a: byte(alpha),
    }
}

// Keep font-dependent math symbolic at specified-value time, ordering
// numeric factors before functions as CSSOM requires.
fn specified_calc(token: &str) -> Option<String> {
    if let Some(start) = token.find("sign(") {
        let Some((function, tail)) = token[start..].split_once(" * ") else {
            return Some(token.into());
        };
        let (factor, rest) = tail.split_once(')')?;
        if parse_percent_or_unit(factor).is_some() {
            return Some(format!("{}{factor} * {function}){rest}", &token[..start]));
        }
        return Some(token.into());
    }
    let percent = token.contains('%');
    let n = eval_color_channel(token, 0., if percent { 100. } else { 1. })?;
    if n.is_infinite() {
        return Some(format!(
            "calc({}infinity)",
            if n.is_sign_negative() { "-" } else { "" }
        ));
    }
    Some(format!("calc({n}{})", if percent { "%" } else { "" }))
}

fn parse(value: &str, em: Option<f32>) -> Option<Color> {
    let (function, body) = value.strip_suffix(')')?.split_once('(')?;
    let (main, alpha) = crate::relative_rgb::split_alpha(body)?;
    let mut tokens = tokenize_paren_aware(main).into_iter();
    let space = match function {
        "lab" | "lch" => function.to_owned(),
        "color" => match tokens.next()?.as_str() {
            "xyz" => "xyz-d65".to_owned(),
            s @ ("srgb" | "srgb-linear" | "display-p3" | "display-p3-linear" | "a98-rgb"
            | "prophoto-rgb" | "rec2020" | "xyz-d50" | "xyz-d65") => s.to_owned(),
            _ => return None,
        },
        _ => return None,
    };
    if tokens.len() != 3 {
        return None;
    }
    let mut values = [None; 4];
    let lab = matches!(space.as_str(), "lab" | "lch");
    let mut text = if lab {
        format!("{space}(")
    } else {
        format!("color({space}")
    };
    for (i, token) in tokens
        .chain([alpha.unwrap_or_else(|| "1".into())])
        .enumerate()
    {
        let calc = token.starts_with("calc(");
        let word = if token == "none" {
            token
        } else if calc && em.is_none() {
            specified_calc(&token)?
        } else {
            let basis = match (lab, i) {
                (true, 0) => 100.,
                (true, 1) if space == "lch" => 150.,
                (true, 1 | 2) => 125.,
                _ => 1.,
            };
            let n = if calc {
                let result = eval_color_channel(&token, em?, basis)?;
                if result.is_nan() {
                    0.
                } else {
                    result.clamp(f32::MIN, f32::MAX)
                }
            } else {
                let raw = token.strip_suffix('%').unwrap_or(&token);
                if lab && (raw.ends_with('.') || raw.trim_end() != raw) {
                    return None;
                }
                let n = if space == "lch" && i == 2 {
                    crate::parse_number(&token)?.rem_euclid(360.)
                } else if lab && i < 3 && token.ends_with('%') {
                    raw.parse::<f32>().ok()? * (basis / 100.)
                } else {
                    parse_percent_or_unit(&token)?
                };
                if !n.is_finite() {
                    return None;
                }
                n
            };
            let n = match i {
                3 => n.clamp(0., 1.),
                0 if lab => n.clamp(0., 100.),
                1 if space == "lch" => n.max(0.),
                _ => n,
            };
            let n = if n == 0. { 0. } else { n };
            values[i] = Some(n);
            if i == 3 && n == 1. {
                break;
            }
            n.to_string()
        };
        if !lab || i != 0 {
            text.push_str(if i == 3 { " / " } else { " " });
        }
        text.push_str(&word);
    }
    text.push(')');
    Some(Color {
        space,
        values,
        text,
    })
}

pub fn serialize_absolute_color(value: &str) -> Option<String> {
    Some(parse(&value.to_ascii_lowercase(), None)?.text)
}

pub(crate) fn srgb_channels(value: &str) -> Option<[Option<f32>; 4]> {
    let color = parse(value, Some(crate::cascade::root_em()))?;
    (color.space == "srgb").then_some(color.values)
}

pub(crate) fn compute(value: &str, em: f32) -> Option<(Rgba, String)> {
    let color = parse(value, Some(em))?;
    Some((paint(&color.space, color.values), color.text))
}

#[test]
fn absolute_color_paint_converts_linear_channels_and_preserves_cssom_precision() {
    let (rgba, text) = compute("color(srgb-linear 50% 0% 100% / 25%)", 16.).unwrap();
    assert_eq!([rgba.r, rgba.g, rgba.b, rgba.a], [188, 0, 255, 64]);
    assert_eq!(text, "color(srgb-linear 0.5 0 1 / 0.25)");
    let (rgba, text) = compute("color(display-p3 120% -10% 0)", 16.).unwrap();
    assert_eq!([rgba.r, rgba.g, rgba.b, rgba.a], [255, 0, 0, 255]);
    assert_eq!(text, "color(display-p3 1.2 -0.1 0)");
}

#[test]
fn lab_preserves_coordinates_and_alpha_until_paint() {
    let (rgba, text) = compute("lab(50% 0% -0 / 50%)", 16.).unwrap();
    assert_eq!(text, "lab(50 0 0 / 0.5)");
    assert_eq!([rgba.r, rgba.g, rgba.b, rgba.a], [119, 119, 119, 128]);
    for invalid in [
        "lab(0 0 0 /)",
        "lab(0 0 0 / 1 / 2)",
        "lab(0 NaN 0)",
        "lab(0 0 0 / 2 %)",
        "lab(0 💚 0)",
    ] {
        assert_eq!(serialize_absolute_color(invalid), None);
    }
}
