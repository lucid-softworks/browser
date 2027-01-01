//! CSS filter lists share one grammar for specified and computed values.
use crate::math::{fmt, numeric, parse_with_container, Metrics, Quantity};
use crate::{parse_rgba_ctx, resolve_css_url, rgba_str, tokenize_paren_aware};

// Adjacent functions need no whitespace. Only a closing parenthesis at
// the outer level ends a filter, including when a URL contains parentheses.
fn filter_functions(value: &str) -> Option<Vec<&str>> {
    let mut functions = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        functions.push(value[start..=i].trim_start());
                        start = i + 1;
                    }
                }
                _ => {}
            }
        }
    }
    value[start..].trim().is_empty().then_some(functions)
}

struct Context<'a> {
    metrics: Metrics,
    width: Option<f64>,
    color: (u8, u8, u8),
    base: Option<&'a str>,
    computed: bool,
}

impl Context<'_> {
    fn argument(&self, name: &str, arg: &str, nonnegative: bool) -> Option<String> {
        if arg.is_empty() {
            return Some(
                match name {
                    "blur" => "0px",
                    "hue-rotate" => "0deg",
                    _ => "1",
                }
                .into(),
            );
        }
        let calculation = arg.contains('(');
        if !calculation {
            let (n, unit) = numeric(arg)?;
            if (nonnegative && n < 0.)
                || !unit.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%')
            {
                return None;
            }
        } else if !arg.ends_with(')') {
            return None;
        }
        let q = parse_with_container(arg, self.metrics, None, self.width)?;
        let result = match (name, q) {
            ("blur", Quantity::Length(n, 0.)) if !arg.contains('%') => {
                format!("{}px", fmt(if nonnegative { n.max(0.) } else { n }))
            }
            ("blur", Quantity::Scalar(0.)) if !calculation => "0px".into(),
            ("hue-rotate", Quantity::Angle(n)) => format!("{}deg", fmt(n.to_degrees())),
            ("hue-rotate", Quantity::Scalar(0.)) if !calculation => "0deg".into(),
            ("blur" | "hue-rotate", _) => return None,
            (_, q) => {
                let (n, percent) = match q {
                    Quantity::Scalar(n) => (n, false),
                    Quantity::Length(0., p) if arg.contains('%') => (p / 100., true),
                    _ => return None,
                };
                let n = match name {
                    "brightness" | "contrast" | "saturate" => n.max(0.),
                    "grayscale" | "invert" | "opacity" | "sepia" => n.clamp(0., 1.),
                    _ => return None,
                };
                if percent && !self.computed {
                    format!("{}%", fmt(n * 100.))
                } else {
                    fmt(n)
                }
            }
        };
        if !self.computed {
            if calculation {
                return Some(arg.into());
            }
            let (n, unit) = numeric(arg)?;
            if !unit.is_empty() && unit != "%" {
                return Some(format!("{}{unit}", fmt(n)));
            }
        }
        Some(result)
    }

    fn shadow(&self, arg: &str) -> Option<String> {
        let mut lengths = Vec::new();
        let mut color = None;
        let words = tokenize_paren_aware(arg);
        for (i, word) in words.iter().enumerate() {
            if let Some(c) = parse_rgba_ctx(word, self.color, self.color) {
                if color.is_some() || (i != 0 && i + 1 != words.len()) || word == "inherit" {
                    return None;
                }
                color = Some(if self.computed || word.starts_with('#') {
                    rgba_str((c.r, c.g, c.b), c.a)
                } else {
                    word.clone()
                });
            } else {
                lengths.push(self.argument("blur", word, lengths.len() == 2)?);
            }
        }
        if !(2..=3).contains(&lengths.len()) {
            return None;
        }
        if self.computed {
            lengths.resize(3, "0px".into());
            color.get_or_insert_with(|| rgba_str(self.color, 255));
        }
        if let Some(color) = color {
            lengths.insert(0, color);
        }
        Some(lengths.join(" "))
    }

    fn list(&self, value: &str) -> Option<String> {
        if value.trim().eq_ignore_ascii_case("none") {
            return Some("none".into());
        }
        let mut list = Vec::new();
        for item in filter_functions(value)? {
            let (name, body) = item.strip_suffix(')')?.split_once('(')?;
            let name = name.to_ascii_lowercase();
            let raw = body.trim();
            let arg = raw.to_ascii_lowercase();
            let result = match name.as_str() {
                "url" => {
                    let url = if raw.starts_with(['\'', '"']) {
                        let quote = raw.chars().next()?;
                        let url = raw.strip_prefix(quote)?.strip_suffix(quote)?;
                        if url.contains(quote) {
                            return None;
                        }
                        url
                    } else {
                        if raw.contains(['(', ')', '\'', '"']) || raw.contains(char::is_whitespace)
                        {
                            return None;
                        }
                        raw
                    };
                    let url = if url.starts_with('#') {
                        url.into()
                    } else {
                        resolve_css_url(url, self.base)
                    };
                    format!("\"{}\"", url.replace('"', "\\\""))
                }
                "drop-shadow" => self.shadow(&arg)?,
                "blur" | "hue-rotate" | "brightness" | "contrast" | "saturate" | "grayscale"
                | "invert" | "opacity" | "sepia" => {
                    self.argument(&name, &arg, name != "hue-rotate")?
                }
                _ => return None,
            };
            list.push(format!("{name}({result})"));
        }
        (!list.is_empty()).then(|| list.join(" "))
    }
}

impl crate::ComputedStyle {
    /// An opaque background supplies a rounded border-box silhouette. Avoid
    /// inventing a rectangular shadow for transparent images, masks or text.
    pub fn opaque_drop_shadow(&self) -> Option<crate::BoxShadow> {
        if self.background_color.is_none()
            || self.background_alpha != 255
            || self.mask_image.is_some()
            || self.mask_gradient.is_some()
            || self.clip_rect.is_some()
            || !self.box_shadows.is_empty()
        {
            return None;
        }
        let value = self.extra_properties.get("filter")?;
        let arg = value.strip_prefix("drop-shadow(")?.strip_suffix(')')?;
        // Only a single filter can use this fast path. Computed values have
        // a color followed by three px lengths, with no spread or inset.
        if !arg.ends_with("px") {
            return None;
        }
        let mut shadows =
            crate::parse_props::parse_box_shadows(arg, self.color, self.color, self.font_size);
        let mut shadow = shadows.pop()?;
        // The filter takes a standard deviation, box-shadow a blur radius.
        shadow.blur *= 2.;
        Some(shadow)
    }
}

pub fn serialize_filter(value: &str) -> Option<String> {
    Context {
        metrics: Metrics::current(16.),
        width: None,
        color: (0, 0, 0),
        base: None,
        computed: false,
    }
    .list(value)
}

pub(crate) fn computed_filter(
    value: &str,
    font_size: f32,
    width: Option<f32>,
    color: (u8, u8, u8),
    base: Option<&str>,
) -> Option<String> {
    Context {
        metrics: Metrics::current(font_size),
        width: width.map(f64::from),
        color,
        base,
        computed: true,
    }
    .list(value)
}

#[test]
fn adjacent_filters_preserve_nested_functions_and_quoted_parentheses() {
    assert_eq!(
        serialize_filter("brightness(.4)contrast(1.6)").as_deref(),
        Some("brightness(0.4) contrast(1.6)")
    );
    assert_eq!(
        filter_functions(r#"url("a)b")blur(calc(1px + 2px))"#).unwrap(),
        [r#"url("a)b")"#, "blur(calc(1px + 2px))"]
    );
    for invalid in [
        "blur(1px))",
        "invert(1)garbage",
        "invert(1),contrast(2)",
        "brightness(1)blur(",
    ] {
        assert!(serialize_filter(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn filter_percentages_and_container_units_have_independent_bases() {
    assert_eq!(
        computed_filter(
            "blur(10cqw) brightness(50%)",
            16.,
            Some(200.),
            (0, 0, 0),
            None
        )
        .as_deref(),
        Some("blur(20px) brightness(0.5)")
    );
    assert_eq!(
        computed_filter("blur(10vw)", 16., Some(200.), (0, 0, 0), None),
        computed_filter("blur(10vw)", 16., Some(300.), (0, 0, 0), None)
    );
}

/// A computed sRGB operation, with offsets in the last column.
pub type ColorMatrix = [[f32; 4]; 3];

impl crate::ComputedStyle {
    /// Compile component-wise image filters once, outside the pixel loop.
    /// Leave unsupported spatial effects to the group painter.
    pub fn image_filters(&self) -> Option<Box<[ColorMatrix]>> {
        Self::color_filters(
            self.extra_properties
                .get("filter")?
                .split_ascii_whitespace(),
        )
    }

    /// Compile a leading blur and its trailing color operations together.
    /// Reject the whole chain when another spatial operation intervenes.
    pub fn backdrop_filters(&self) -> Option<(f32, Box<[ColorMatrix]>)> {
        let mut functions = self
            .extra_properties
            .get("backdrop-filter")?
            .split_ascii_whitespace();
        let blur = functions
            .next()?
            .strip_prefix("blur(")?
            .strip_suffix("px)")?
            .parse::<f32>()
            .ok()?;
        if !blur.is_finite() || blur <= 0. {
            return None;
        }
        Some((blur, Self::color_filters(functions)?))
    }

    fn color_filters<'a>(functions: impl Iterator<Item = &'a str>) -> Option<Box<[ColorMatrix]>> {
        functions
            .map(|function| {
                let (name, value) = function.strip_suffix(')')?.split_once('(')?;
                let n = value
                    .strip_suffix("deg")
                    .unwrap_or(value)
                    .parse::<f32>()
                    .ok()?;
                let diagonal = |scale, offset| {
                    [
                        [scale, 0., 0., offset],
                        [0., scale, 0., offset],
                        [0., 0., scale, offset],
                    ]
                };
                let identity = diagonal(1., 0.);
                let mix = |matrix: ColorMatrix, t: f32| {
                    std::array::from_fn(|i| {
                        std::array::from_fn(|j| {
                            identity[i][j] + t * (matrix[i][j] - identity[i][j])
                        })
                    })
                };
                Some(match name {
                    "brightness" => diagonal(n, 0.),
                    "contrast" => diagonal(n, (1. - n) * 0.5),
                    "invert" => diagonal(1. - 2. * n, n),
                    "sepia" => mix(
                        [
                            [0.393, 0.769, 0.189, 0.],
                            [0.349, 0.686, 0.168, 0.],
                            [0.272, 0.534, 0.131, 0.],
                        ],
                        n,
                    ),
                    "grayscale" => mix([[0.2126, 0.7152, 0.0722, 0.]; 3], n),
                    "saturate" => mix([[0.213, 0.715, 0.072, 0.]; 3], 1. - n),
                    "hue-rotate" => {
                        let (s, c) = n.to_radians().sin_cos();
                        let luma = [0.213, 0.715, 0.072, 0.];
                        let rotation = [
                            [-0.213, -0.715, 0.928, 0.],
                            [0.143, 0.140, -0.283, 0.],
                            [-0.787, 0.715, 0.072, 0.],
                        ];
                        std::array::from_fn(|i| {
                            std::array::from_fn(|j| {
                                luma[j] + c * (identity[i][j] - luma[j]) + s * rotation[i][j]
                            })
                        })
                    }
                    _ => return None,
                })
            })
            .collect()
    }
}
