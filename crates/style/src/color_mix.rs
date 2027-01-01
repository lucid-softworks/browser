//! CSS Color interpolation. Preserve missing channels until the colors
//! are paired, and postpone conversion to paint bytes until after mixing.
use crate::*;

type Rgb = (u8, u8, u8);
#[derive(Clone, Copy)]
struct Polar {
    space: Space,
    h: Option<f32>,
    // Saturation in HSL, chroma in OKLCH.
    c: Option<f32>,
    l: Option<f32>,
    a: Option<f32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Space {
    Hsl,
    Oklch,
}

pub(crate) fn linear_channel(x: f32) -> f32 {
    if x.abs() <= 0.04045 {
        x / 12.92
    } else {
        x.signum() * ((x.abs() + 0.055) / 1.055).powf(2.4)
    }
}

impl Polar {
    fn from_rgb(c: Rgba) -> Self {
        Self::from_srgb(
            [c.r, c.g, c.b].map(|v| v as f32 / 255.),
            Some(c.a as f32 / 255.),
        )
    }

    fn from_srgb([r, g, b]: [f32; 3], alpha: Option<f32>) -> Self {
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        let l = (max + min) * 0.5;
        let mut h = (d > 0.000001).then(|| {
            let sector = if r == max {
                (g - b) / d
            } else if g == max {
                (b - r) / d + 2.
            } else {
                (r - g) / d + 4.
            };
            (60. * sector).rem_euclid(360.)
        });
        let mut s = if h.is_none() || l == 0. || l == 1. {
            0.
        } else {
            d / (1. - (2. * l - 1.).abs())
        };
        if s < 0. {
            s = -s;
            h = h.map(|h| (h + 180.).rem_euclid(360.));
        }
        Self {
            space: Space::Hsl,
            h,
            c: Some(s),
            l: Some(l),
            a: alpha,
        }
    }
    fn in_space(self, space: Space) -> Self {
        if self.space == space {
            return self;
        }
        if space == Space::Hsl {
            let mut hsl = Self::from_srgb(self.rgb(), self.a);
            if self.h.is_none() {
                hsl.h = None;
            }
            if self.c.is_none() {
                hsl.c = None;
            }
            if self.l.is_none() {
                hsl.l = None;
            }
            return hsl;
        }
        // Extended sRGB → linear RGB → OKLab. Retain floating-point
        // channels until the final paint conversion, including gamut excess.
        let [r, g, b] = self.rgb().map(linear_channel);
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let light = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
        let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        let chroma = a.hypot(b);
        Self {
            space,
            h: (chroma > 0.000_004).then(|| b.atan2(a).to_degrees().rem_euclid(360.)),
            c: self.c.map(|_| chroma),
            l: self.l.map(|_| light),
            a: self.a,
        }
    }
    fn rgb(self) -> [f32; 3] {
        if self.space == Space::Oklch {
            let angle = self.h.unwrap_or_default().to_radians();
            let chroma = self.c.unwrap_or_default();
            return oklab_to_linear(
                self.l.unwrap_or_default(),
                chroma * angle.cos(),
                chroma * angle.sin(),
            )
            .map(srgb_transfer);
        }
        hsl_to_srgb(
            self.h.unwrap_or_default(),
            self.c.unwrap_or_default(),
            self.l.unwrap_or_default(),
        )
    }
    fn paint(self) -> Rgba {
        let [r, g, b] = self.rgb().map(|x| (x * 255.).round() as u8);
        Rgba {
            r,
            g,
            b,
            a: (self.a.unwrap_or_default() * 255.).round() as u8,
        }
    }
    fn serialize(self, computed: bool) -> String {
        let alpha = match self.a {
            None => " / none".to_string(),
            Some(1.) => String::new(),
            Some(a) => format!(" / {}", num(a)),
        };
        if self.space == Space::Oklch {
            let channel = |n: Option<f32>| n.map_or_else(|| "none".into(), num);
            return format!(
                "oklch({} {} {}{alpha})",
                channel(self.l),
                channel(self.c),
                channel(self.h)
            );
        }
        if self.h.is_none() || self.c.is_none() || self.l.is_none() || self.a.is_none() {
            // Express the fraction as percentage points with enough guard
            // digits to round-trip even very large out-of-gamut saturations.
            let percent = |v: Option<f32>| {
                v.map_or_else(
                    || "none".into(),
                    |p| {
                        let points = format!("{:.3}", p * 100.);
                        format!("{}%", points.trim_end_matches('0').trim_end_matches('.'))
                    },
                )
            };
            let h = self.h.map_or_else(|| "none".into(), num);
            return format!("hsl({h} {} {}{alpha})", percent(self.c), percent(self.l));
        }
        if computed {
            let [r, g, b] = self.rgb().map(num);
            format!("color(srgb {r} {g} {b}{alpha})")
        } else {
            let c = self.paint();
            rgba_str((c.r, c.g, c.b), c.a)
        }
    }
}

fn component(value: &str, parser: impl FnOnce(&str) -> Option<f32>) -> Option<Option<f32>> {
    if value == "none" {
        Some(None)
    } else {
        Some(Some(parser(value).filter(|v| v.is_finite())?))
    }
}

fn parse_hsl(body: &str) -> Option<Polar> {
    let normalized = body.replace(',', " ").replace('/', " / ");
    let parts: Vec<_> = normalized.split_ascii_whitespace().collect();
    let [h, s, l, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let a = match rest {
        [] => Some(1.),
        ["/", a] | [a] if *a != "/" && (rest.len() == 2 || body.contains(',')) => {
            component(a, parse_percent_or_unit)?.map(|a| a.clamp(0., 1.))
        }
        _ => return None,
    };
    let channel = |v: &str| {
        component(v, |v| {
            Some((v.strip_suffix('%').unwrap_or(v).parse::<f32>().ok()? / 100.).clamp(0., 1.))
        })
    };
    Some(Polar {
        space: Space::Hsl,
        h: component(h, parse_number)?.map(|h| h.rem_euclid(360.)),
        c: if body.contains("none") {
            component(s, |v| {
                Some(v.strip_suffix('%').unwrap_or(v).parse::<f32>().ok()? / 100.)
            })?
        } else {
            channel(s)?
        },
        l: channel(l)?,
        a,
    })
}

fn parse_oklch(body: &str) -> Option<Polar> {
    let normalized = body.replace('/', " / ");
    let parts: Vec<_> = normalized.split_ascii_whitespace().collect();
    let [l, c, h, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let a = match rest {
        [] => Some(1.),
        ["/", v] => component(v, parse_percent_or_unit)?.map(|n| n.clamp(0., 1.)),
        _ => return None,
    };
    let c = component(c, |s| {
        parse_percent(s)
            .map(|v| v * 0.004)
            .or_else(|| s.parse().ok())
    })?
    .map(|v| v.max(0.));
    let h = component(h, parse_angle_deg)?.map(|v| v.rem_euclid(360.));
    Some(Polar {
        space: Space::Oklch,
        l: component(l, parse_percent_or_unit)?.map(|v| v.clamp(0., 1.)),
        c,
        h: if c == Some(0.) { None } else { h },
        a,
    })
}

struct Stop {
    missing_rgb: [bool; 3],
    color: Polar,
    text: String,
    weight: Option<f32>,
    calculation: Option<String>,
}

// Conversion precedes interpolation. Fill absent channels with zero only
// for the conversion itself, then restore missing analogous channels.
fn wide_stop(value: &str) -> Option<(Polar, String)> {
    let (space, body) = value.strip_suffix(')')?.split_once('(')?;
    let parts = body.split_ascii_whitespace().collect::<Vec<_>>();
    match parts.as_slice() {
        [l, a, b] if matches!(space, "lab" | "lch" | "oklab" | "oklch") => {
            let ok = space.starts_with("ok");
            let max = if ok { 1. } else { 100. };
            let polar = space.ends_with("lch");
            let missing_l = *l == "none";
            let missing_a = *a == "none";
            let missing_b = *b == "none";
            let light = if missing_l {
                0.
            } else {
                parse_percent(l)
                    .map(|v| v * max / 100.)
                    .or_else(|| l.parse().ok())?
                    .clamp(0., max)
            };
            let text = format!(
                "{space}({} {a} {b})",
                if missing_l { "none".into() } else { num(light) }
            );
            let x = if missing_a {
                0.
            } else {
                a.parse::<f32>().ok()?
            };
            let y = if missing_b { 0. } else { parse_number(b)? };
            let (a, b) = if polar {
                (x * y.to_radians().cos(), x * y.to_radians().sin())
            } else {
                (x, y)
            };
            let color = if ok {
                oklab_to_linear(light, a, b)
            } else {
                let inv = |v: f32| {
                    if v > 6. / 29. {
                        v.powi(3)
                    } else {
                        (116. * v - 16.) / 903.2963
                    }
                };
                let f = (light + 16.) / 116.;
                let (x, y, z) = (
                    (0.3457 / 0.3585) * inv(f + a / 500.),
                    inv(f),
                    (0.2958 / 0.3585) * inv(f - b / 200.),
                );
                // D50 XYZ to linear sRGB, including chromatic adaptation.
                [
                    3.134_135_7 * x - 1.617_386 * y - 0.490_662_22 * z,
                    -0.978_795_47 * x + 1.916_254_4 * y + 0.033_442_88 * z,
                    0.071_955_39 * x - 0.228_976_76 * y + 1.405_386 * z,
                ]
            };
            let mut c = Polar::from_srgb(color.map(srgb_transfer), Some(1.));
            if missing_l {
                c.l = None;
            }
            if missing_a && (polar || missing_b) {
                c.c = None;
            }
            if (polar && missing_b) || (a == 0. && b == 0.) {
                c.h = None;
            }
            Some((c, text))
        }
        [profile @ ("display-p3" | "srgb"), r, g, b] if space == "color" => {
            let channels = [
                component(r, parse_percent_or_unit)?,
                component(g, parse_percent_or_unit)?,
                component(b, parse_percent_or_unit)?,
            ];
            let mut rgb = channels.map(Option::unwrap_or_default);
            if *profile == "display-p3" {
                let [r, g, b] = rgb.map(|n| {
                    if n <= 0.04045 {
                        n / 12.92
                    } else {
                        ((n + 0.055) / 1.055).powf(2.4)
                    }
                });
                rgb = [
                    1.22494 * r - 0.22494 * g,
                    -0.042057 * r + 1.042057 * g,
                    -0.019638 * r - 0.078636 * g + 1.098274 * b,
                ]
                .map(srgb_transfer);
            }
            let mut c = Polar::from_srgb(rgb, Some(1.));
            if channels.iter().all(Option::is_none) {
                c.c = None;
                c.l = None;
            }
            Some((c, value.into()))
        }
        _ => None,
    }
}

fn stop(raw: &str, current: Rgb, depth: usize) -> Option<Stop> {
    let tokens = tokenize_paren_aware(raw);
    let (value, weight, calculation) = match tokens.as_slice() {
        [color] => (color.as_str(), None, None),
        [a, b] => {
            let percentage = |token: &str| parse_percent(token).or_else(|| eval_mix_weight(token));
            let (value, weight, p) = if let Some(p) = percentage(a) {
                (b, a, p)
            } else {
                (a, b, percentage(b)?)
            };
            if !(0.0..=100.).contains(&p) {
                return None;
            }
            (
                value.as_str(),
                Some(p),
                weight.starts_with("calc(").then(|| weight.clone()),
            )
        }
        _ => return None,
    };
    let rgb = crate::relative_rgb::rgb_origin(value);
    let (color, text) = if let Some([r, g, b, a]) = rgb {
        let channels = [r, g, b];
        let mut c = Polar::from_srgb(channels.map(|v| v.unwrap_or_default() / 255.), a);
        if channels.iter().all(Option::is_none) {
            c.c = None;
            c.l = None;
        }
        let paint = c.paint();
        let text = if channels.iter().any(Option::is_none) || a.is_none() {
            value.into()
        } else {
            rgba_str((paint.r, paint.g, paint.b), paint.a)
        };
        (c, text)
    } else if let Some(body) = value
        .strip_prefix("hsl(")
        .or_else(|| value.strip_prefix("hsla("))
        .and_then(|s| s.strip_suffix(')'))
    {
        if body.trim_start().starts_with("from ") {
            (relative_hsl(body, current, depth + 1)?, value.into())
        } else {
            let c = parse_hsl(body)?;
            (c, c.serialize(false))
        }
    } else if let Some(body) = value.strip_prefix("hwb(").and_then(|v| v.strip_suffix(')')) {
        // HWB uses the same hue and alpha syntax. In the achromatic
        // region, the sum of whiteness and blackness normalizes to one.
        let c = if body.trim_start().starts_with("from ") {
            if depth >= 16 {
                return None;
            }
            let parsed = crate::relative_rgb::parse_body(body)?;
            let origin = stop(&parsed.origin, current, depth + 1)?
                .color
                .in_space(Space::Hsl);
            let [r, g, b] = origin.rgb();
            let [h, w, k, a] = parsed.substitute(
                [
                    origin.h,
                    Some(100. * r.min(g).min(b)),
                    Some(100. * (1. - r.max(g).max(b))),
                    origin.a,
                ],
                ["h", "w", "b", "alpha"],
                [360., 100., 100., 1.],
            )?;
            Polar {
                space: Space::Hsl,
                h,
                c: w.map(|n| n / 100.),
                l: k.map(|n| n / 100.),
                a,
            }
        } else {
            parse_hsl(body)?
        };
        let white = c.c.unwrap_or_default();
        let black = c.l.unwrap_or_default();
        let mut hsl = if white + black >= 1. {
            Polar {
                space: Space::Hsl,
                h: None,
                c: Some(0.),
                l: Some(white / (white + black)),
                a: c.a,
            }
        } else {
            let light = (1. + white - black) * 0.5;
            let saturation = (1. - white - black) / (1. - (2. * light - 1.).abs());
            Polar {
                space: Space::Hsl,
                h: c.h,
                c: Some(saturation),
                l: Some(light),
                a: c.a,
            }
        };
        if c.c.is_none() && c.l.is_none() {
            hsl.c = None;
            hsl.l = None;
        }
        (hsl, value.to_string())
    } else if let Some(body) = value
        .strip_prefix("oklch(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let c = if body.trim_start().starts_with("from ") {
            relative_oklch(body, current, depth + 1)?
        } else {
            parse_oklch(body)?
        };
        (c, c.serialize(false))
    } else if let Some(wide) = wide_stop(value) {
        wide
    } else if value.starts_with("color-mix(") {
        mix(value, current, depth + 1)?
    } else {
        if matches!(value, "inherit" | "unset" | "initial" | "revert") {
            return None;
        }
        let rgba = parse_rgba_ctx(value, current, current)?;
        let text = if value.starts_with('#') || value.starts_with("rgb") {
            rgba_str((rgba.r, rgba.g, rgba.b), rgba.a)
        } else {
            value.to_string()
        };
        (Polar::from_rgb(rgba), text)
    };
    Some(Stop {
        missing_rgb: rgb.map_or([false; 3], |[r, g, b, _]| [r, g, b].map(|c| c.is_none())),
        color,
        text,
        weight,
        calculation,
    })
}

fn hue_delta(delta: f32, mode: &str) -> f32 {
    match mode {
        "longer" if delta > 0. && delta < 180. => delta - 360.,
        "longer" if delta <= 0. && delta > -180. => delta + 360.,
        "increasing" if delta < 0. => delta + 360.,
        "decreasing" if delta > 0. => delta - 360.,
        "shorter" if delta > 180. => delta - 360.,
        "shorter" if delta < -180. => delta + 360.,
        _ => delta,
    }
}

// Rectangular spaces interpolate all three coordinates with the same
// premultiplied weights. In particular, OKLab a and b are Cartesian,
// so no hue arc is involved.
fn rectangular_mix(name: &str, stops: &[Stop], share: f32, total: f32) -> (Polar, [f32; 3]) {
    let mut sums = [0.; 3];
    let mut alpha = 0.;
    let fallback = stops.iter().find_map(|s| s.color.a);
    // Carry analogous missing channels forward from the other stop before premultiplication.
    let mut replacement = [0.; 3];
    if name != "oklab" && stops.iter().any(|s| s.missing_rgb.contains(&true)) {
        for (i, v) in replacement.iter_mut().enumerate() {
            if let Some(other) = stops.iter().find(|s| !s.missing_rgb[i]) {
                *v = other.color.rgb()[i];
            }
        }
    }
    for stop in stops {
        let rgb = || {
            let mut rgb = stop.color.rgb();
            for (i, missing) in stop.missing_rgb.iter().enumerate() {
                if *missing {
                    rgb[i] = replacement[i];
                }
            }
            rgb
        };
        let weight = stop.weight.unwrap_or(share) * stop.color.a.or(fallback).unwrap_or(1.);
        let coords = match name {
            "oklab" => {
                let color = stop.color.in_space(Space::Oklch);
                let h = color.h.unwrap_or_default().to_radians();
                let c = color.c.unwrap_or_default();
                [color.l.unwrap_or_default(), c * h.cos(), c * h.sin()]
            }
            "srgb-linear" => rgb().map(linear_channel),
            _ => rgb(),
        };
        for (sum, channel) in sums.iter_mut().zip(coords) {
            *sum += weight * channel;
        }
        alpha += weight;
    }
    let [x, y, z] = sums.map(|n| if alpha > 0. { n / alpha } else { 0. });
    let rgb = match name {
        "oklab" => oklab_to_linear(x, y, z).map(srgb_transfer),
        "srgb-linear" => [x, y, z].map(srgb_transfer),
        _ => [x, y, z],
    };
    (
        Polar::from_srgb(rgb, fallback.map(|_| alpha / total.max(100.))),
        [x, y, z],
    )
}

fn mix(value: &str, current: Rgb, depth: usize) -> Option<(Polar, String)> {
    mix_serialized(value, current, depth, false)
}

fn mix_serialized(
    value: &str,
    current: Rgb,
    depth: usize,
    computed: bool,
) -> Option<(Polar, String)> {
    if depth >= 16 {
        return None;
    }
    let parts = split_top_level_commas(value.strip_prefix("color-mix(")?.strip_suffix(')')?);
    let [method, inputs @ ..] = parts.as_slice() else {
        return None;
    };
    let mut method = method.split_ascii_whitespace();
    if method.next()? != "in" {
        return None;
    }
    let name = method.next()?;
    let polar = match name {
        "hsl" => Some(Space::Hsl),
        "oklch" => Some(Space::Oklch),
        "srgb" | "srgb-linear" | "oklab" => None,
        _ => return None,
    };
    let mode = match (method.next(), method.next(), method.next()) {
        (None, None, None) => "shorter",
        (Some(mode @ ("shorter" | "longer" | "increasing" | "decreasing")), Some("hue"), None)
            if polar.is_some() =>
        {
            mode
        }
        _ => return None,
    };
    if inputs.is_empty() {
        return None;
    }
    let stops = inputs
        .iter()
        .map(|v| stop(v, current, depth))
        .collect::<Option<Vec<_>>>()?;
    let explicit: f32 = stops.iter().filter_map(|s| s.weight).sum();
    let omitted = stops.iter().filter(|s| s.weight.is_none()).count();
    let share = (100. - explicit).max(0.) / omitted.max(1) as f32;
    let total = explicit + share * omitted as f32;
    if total == 0. {
        return None;
    }
    let method = if mode == "shorter" {
        format!("in {name}")
    } else {
        format!("in {name} {mode} hue")
    };
    let mut text = format!("color-mix({method}");
    let calculated = stops.iter().any(|s| s.calculation.is_some());
    let equal = stops
        .iter()
        .all(|s| s.weight.unwrap_or(share) == 100. / stops.len() as f32);
    let mut result = polar.map(|space| stops[0].color.in_space(space));
    let mut used = 0.;
    for (i, stop) in stops.iter().enumerate() {
        let p = stop.weight.unwrap_or(share);
        text.push_str(", ");
        text.push_str(&stop.text);
        if let Some(calc) = &stop.calculation {
            text.push(' ');
            text.push_str(calc);
        } else if (!equal && !calculated) || (calculated && stop.weight.is_some()) {
            text.push_str(&format!(" {}%", num(p)));
        }
        used += p;
        if let Some(previous) = result.filter(|_| i > 0) {
            let t = if used == 0. {
                1. / (i + 1) as f32
            } else {
                p / used
            };
            result = Some(interpolate(
                previous,
                stop.color.in_space(previous.space),
                t,
                mode,
            ));
        }
    }
    text.push(')');
    if let Some(mut c) = result {
        c.a = c.a.map(|a| a * (total / 100.).min(1.));
        return Some((c, if computed { c.serialize(true) } else { text }));
    }
    let (color, coordinates) = rectangular_mix(name, &stops, share, total);
    if computed {
        let [x, y, z] = coordinates.map(num);
        let alpha = match color.a {
            None => " / none".to_owned(),
            Some(1.) => String::new(),
            Some(a) => format!(" / {}", num(a)),
        };
        text = if name == "oklab" {
            format!("oklab({x} {y} {z}{alpha})")
        } else {
            format!("color({name} {x} {y} {z}{alpha})")
        };
    }
    Some((color, text))
}

fn interpolate(a: Polar, b: Polar, t: f32, mode: &str) -> Polar {
    let blend = |x: f32, y: f32| x * (1. - t) + y * t;
    let alpha_a = a.a.or(b.a).unwrap_or(1.);
    let alpha_b = b.a.or(a.a).unwrap_or(1.);
    let alpha = blend(alpha_a, alpha_b);
    // Hue follows the selected arc without premultiplication. Saturation
    // and lightness are alpha-premultiplied before interpolation.
    let channel = |x: Option<f32>, y: Option<f32>| {
        let (x, y) = (x.or(y)?, y.or(x)?);
        Some(if alpha > 0. {
            blend(x * alpha_a, y * alpha_b) / alpha
        } else {
            blend(x, y)
        })
    };
    let h = a
        .h
        .or(b.h)
        .map(|start| (start + t * hue_delta(b.h.unwrap_or(start) - start, mode)).rem_euclid(360.));
    Polar {
        space: a.space,
        h,
        c: channel(a.c, b.c),
        l: channel(a.l, b.l),
        a: a.a.or(b.a).map(|_| alpha),
    }
}

/// Validate and serialize a specified color mix for CSSOM.
pub fn serialize_color_mix(value: &str) -> Option<String> {
    mix(&value.trim().to_ascii_lowercase(), (0, 0, 0), 0).map(|(_, s)| s)
}

fn relative_hsl(body: &str, current: Rgb, depth: usize) -> Option<Polar> {
    if depth >= 16 {
        return None;
    }
    let parsed = crate::relative_rgb::parse_body(body)?;
    let origin = stop(&parsed.origin, current, depth)?
        .color
        .in_space(Space::Hsl);
    let channels = [
        origin.h,
        origin.c.map(|n| n * 100.),
        origin.l.map(|n| n * 100.),
        origin.a,
    ];
    let [h, s, l, a] =
        parsed.substitute(channels, ["h", "s", "l", "alpha"], [360., 100., 100., 1.])?;
    Some(Polar {
        space: Space::Hsl,
        h: h.map(|n| n.rem_euclid(360.)),
        c: s.map(|n| n / 100.),
        l: l.map(|n| n / 100.),
        a,
    })
}

fn relative_oklch(body: &str, current: Rgb, depth: usize) -> Option<Polar> {
    if depth >= 16 {
        return None;
    }
    let parsed = crate::relative_rgb::parse_body(body)?;
    let origin = stop(&parsed.origin, current, depth)?
        .color
        .in_space(Space::Oklch);
    let [l, c, h, a] = parsed.substitute(
        [origin.l, origin.c, origin.h, origin.a],
        ["l", "c", "h", "alpha"],
        [1., 0.4, 360., 1.],
    )?;
    Some(Polar {
        space: Space::Oklch,
        l: l.map(|n| n.clamp(0., 1.)),
        c: c.map(|n| n.max(0.)),
        h: h.map(|n| n.rem_euclid(360.)),
        a,
    })
}

// Convert the origin to Cartesian Lab coordinates before channel substitution.
// CIE Lab uses a D50 white point, while OKLab shares OKLCH's D65 conversion.
fn relative_lab(space: &str, body: &str, current: Rgb) -> Option<(Rgba, String)> {
    let parsed = crate::relative_rgb::parse_body(body)?;
    let origin = stop(&parsed.origin, current, 0)?.color;
    let (channels, scales) = if space == "oklab" {
        let ok = origin.in_space(Space::Oklch);
        let h = ok.h.unwrap_or_default().to_radians();
        (
            [
                ok.l,
                ok.c.map(|c| c * h.cos()),
                ok.c.map(|c| c * h.sin()),
                ok.a,
            ],
            [1., 0.4, 0.4, 1.],
        )
    } else {
        let [r, g, b] = origin.rgb().map(linear_channel);
        let f = |x: f32| {
            if x > 216. / 24389. {
                x.cbrt()
            } else {
                (24389. / 27. * x + 16.) / 116.
            }
        };
        let x = f((0.436066 * r + 0.385151 * g + 0.143078 * b) * 0.3585 / 0.3457);
        let y = f(0.222493 * r + 0.716887 * g + 0.06062 * b);
        let z = f((0.013924 * r + 0.097081 * g + 0.7141 * b) * 0.3585 / 0.2958);
        (
            [
                Some(116. * y - 16.),
                Some(500. * (x - y)),
                Some(200. * (y - z)),
                origin.a,
            ],
            [100., 125., 125., 1.],
        )
    };
    let [l, a, b, alpha] = parsed.substitute(channels, ["l", "a", "b", "alpha"], scales)?;
    let light = l.unwrap_or_default().clamp(0., scales[0]);
    let alpha = alpha.unwrap_or_default();
    let suffix = if alpha == 1. {
        String::new()
    } else {
        format!(" / {}", num(alpha))
    };
    let text = format!(
        "{space}({} {} {}{suffix})",
        num(light),
        num(a.unwrap_or_default()),
        num(b.unwrap_or_default())
    );
    Some((parse_rgba_ctx(&text, current, current)?, text))
}

pub(crate) fn compute(value: &str, current: Rgb) -> Option<(Rgba, String)> {
    if let Some((space @ ("lab" | "oklab"), body)) =
        value.strip_suffix(')').and_then(|s| s.split_once('('))
    {
        if body.trim_start().starts_with("from ") && body.matches('(').take(32).count() < 32 {
            return relative_lab(space, body, current);
        }
    }
    if let Some(body) = value
        .strip_prefix("oklch(")
        .and_then(|v| v.strip_suffix(')'))
        .filter(|s| s.trim_start().starts_with("from ") || s.contains("none"))
    {
        let c = if body.trim_start().starts_with("from ") {
            relative_oklch(body, current, 0)?
        } else {
            parse_oklch(body)?
        };
        return Some((c.paint(), c.serialize(true)));
    }
    if value.starts_with("hwb(") && value.ends_with(')') {
        let c = stop(value, current, 0)?.color.paint();
        return Some((c, rgba_str((c.r, c.g, c.b), c.a)));
    }
    if let Some(body) = value
        .strip_prefix("hsl(")
        .and_then(|s| s.strip_suffix(')'))
        .filter(|s| s.trim_start().starts_with("from ") || s.contains("none"))
    {
        let c = if body.trim_start().starts_with("from ") {
            relative_hsl(body, current, 0)?
        } else {
            parse_hsl(body)?
        };
        return Some((c.paint(), c.serialize(true)));
    }
    let (c, text) = mix_serialized(value, current, 0, true)?;
    Some((c.paint(), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computed_color_round_trips_through_srgb_paint() {
        for (input, expected) in [
            ("hwb(120 20% 20%)", [51, 204, 51, 255]),
            ("hwb(90 80% 80% / 0.5)", [128, 128, 128, 128]),
            ("lch(50% 0 1turn)", [119, 119, 119, 255]),
            ("color(srgb-linear 0.5 0 1)", [188, 0, 255, 255]),
            ("color-mix(in srgb, red 25%, blue)", [64, 0, 191, 255]),
            (
                "color-mix(in srgb-linear, black, white)",
                [188, 188, 188, 255],
            ),
            ("color-mix(in oklab, black, white)", [99, 99, 99, 255]),
            ("color-mix(in srgb, red, transparent)", [255, 0, 0, 128]),
            ("color-mix(in hsl longer hue, red, blue)", [0, 255, 0, 255]),
            ("contrast-color(black)", [255, 255, 255, 255]),
            ("contrast-color(white)", [0, 0, 0, 255]),
            ("oklch(from white .5 c h)", [99, 99, 99, 255]),
            ("hsl(from red calc(h + 120) s l)", [0, 255, 0, 255]),
            ("rgb(from #123456 b g r)", [86, 52, 18, 255]),
        ] {
            let doc = html::parse(&format!("<div style='color:{input}'></div>"));
            let map = cascade(&doc, &[]);
            let color = &map[&find_element(&doc, "div").unwrap()];
            let text = color.get_property("color");
            let paint = parse_rgba_ctx(&text, (0, 0, 0), (0, 0, 0)).unwrap();
            for (channel, target) in [paint.r, paint.g, paint.b, paint.a]
                .into_iter()
                .zip(expected)
            {
                assert!(
                    channel.abs_diff(target) <= 1,
                    "{input} => {text} => {paint:?}"
                );
            }
        }
        assert!(serialize_color_mix("color-mix(in srgb longer hue, red, blue)").is_none());
        assert!(serialize_color_mix("color-mix(in oklab, red 0%, blue 0%)").is_none());
    }

    #[test]
    fn oklch_mix_keeps_accent_hue_and_scales_lightness_against_black() {
        for (weight, lightness) in [(28, 0.2408), (55, 0.473), (80, 0.688)] {
            let value = format!("color-mix(in oklch, oklch(86% .19 145) {weight}%, #000)");
            let (mix, specified) = mix(&value, (0, 0, 0), 0).unwrap();
            assert!(specified.starts_with("color-mix(in oklch, "));
            assert!((mix.l.unwrap() - lightness).abs() < 1e-6);
            assert_eq!(mix.h, Some(145.));
            let expected = oklch_to_srgb(lightness, 0.19 * weight as f32 / 100., 145.);
            let (paint, computed) = compute(&value, (0, 0, 0)).unwrap();
            assert_eq!((paint.r, paint.g, paint.b), expected);
            assert!(computed.starts_with("oklch("));
        }
        let (paint, _) = compute(
            "color-mix(in oklch, oklch(.86 .19 145) 40%, transparent)",
            (0, 0, 0),
        )
        .unwrap();
        assert_eq!(paint.a, 102);
        assert_eq!((paint.r, paint.g, paint.b), oklch_to_srgb(0.86, 0.19, 145.));
    }

    #[test]
    fn preserves_missing_channels_and_premultiplies_opacity() {
        let (_, text) = compute(
            "color-mix(in hsl, hsl(none 100% 50% / .5) 25%, hsl(120 100% 50%) 25%)",
            (0, 0, 0),
        )
        .unwrap();
        assert_eq!(text, "color(srgb 0 1 0 / 0.375)");
        assert_eq!(
            serialize_color_mix("color-mix(in hsl, red calc(20%), blue)").as_deref(),
            Some("color-mix(in hsl, red calc(20%), blue)")
        );
        assert!(serialize_color_mix("color-mix(in hsl, red 42% 1%, blue)").is_none());
    }
}

#[test]
fn rectangular_missing_channels_and_relative_color_math() {
    for (value, expected) in [
        (
            "color-mix(in srgb, rgb(20 none 80), rgb(40 60 100))",
            [30, 60, 90],
        ),
        ("rgb(calc(100 / 2) 0 calc(3 * 15))", [50, 0, 45]),
        ("hwb(from blue calc(h + 120) w b)", [255, 0, 0]),
        ("oklab(from white .75 a b)", [174, 174, 174]),
        ("lab(from black 75 a b)", [185, 185, 185]),
        ("lab(from red l a b)", [255, 0, 0]),
    ] {
        let c = parse_rgba_ctx(value, (0, 0, 0), (0, 0, 0)).unwrap();
        assert_eq!([c.r, c.g, c.b], expected, "{value}");
    }
}
