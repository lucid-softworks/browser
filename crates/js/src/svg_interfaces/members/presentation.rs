//! SVG presentation properties layered over the CSS cascade.
use super::*;

fn metadata(name: &str) -> Option<(&'static str, bool)> {
    Some(match name {
        "fill" => ("rgb(0, 0, 0)", true),
        "stroke" => ("none", true),
        "color" => ("rgb(0, 0, 0)", true),
        "stop-color" => ("rgb(0, 0, 0)", false),
        "flood-color" => ("rgb(0, 0, 0)", false),
        "lighting-color" => ("rgb(255, 255, 255)", false),
        "fill-opacity" => ("1", true),
        "stroke-opacity" => ("1", true),
        "stop-opacity" => ("1", false),
        "opacity" => ("1", false),
        "stroke-width" => ("1px", true),
        "stroke-miterlimit" => ("4", true),
        "marker-start" => ("none", true),
        "marker-mid" => ("none", true),
        "marker-end" => ("none", true),
        "marker" => ("none", true),
        "text-anchor" => ("start", true),
        "text-decoration-line" => ("none", false),
        "text-decoration-style" => ("solid", false),
        "text-decoration-color" => ("__cc__", false),
        "stroke-linecap" => ("butt", true),
        "stroke-linejoin" => ("miter", true),
        "fill-rule" => ("nonzero", true),
        "clip-rule" => ("nonzero", true),
        "clip" => ("auto", false),
        "alignment-baseline" | "baseline-shift" => ("baseline", false),
        "dominant-baseline" | "glyph-orientation-vertical" | "kerning" | "cursor" => ("auto", true),
        "flood-opacity" => ("1", false),
        "color-interpolation" => ("srgb", true),
        "color-interpolation-filters" => ("linearrgb", true),
        "image-rendering" => ("auto", true),
        "shape-rendering" => ("auto", true),
        "text-rendering" => ("auto", true),
        "paint-order" => ("normal", true),
        "visibility" => ("visible", true),
        "pointer-events" => ("auto", true),
        "stroke-dasharray" => ("none", true),
        "stroke-dashoffset" => ("0px", true),
        "x" => ("0px", false),
        "y" => ("0px", false),
        "cx" => ("0px", false),
        "cy" => ("0px", false),
        "r" => ("0px", false),
        "rx" => ("auto", false),
        "ry" => ("auto", false),
        _ => return None,
    })
}
fn substitute(ctx: &mut Ctx, el: &Value, name: &str, value: &str) -> Js<String> {
    if !value.contains("var(") {
        return Ok(value.trim().to_owned());
    }
    let id = aria::receiver(ctx, el)?;
    let _host = environment::enter_host(ctx);
    Ok(style_query::with_computed_style(
        &host_state(ctx),
        id,
        |cs| {
            cs.map(|cs| cs.resolve_presentation_value(name, value).trim().to_owned())
                .unwrap_or_default()
        },
    ))
}

fn inline(ctx: &mut Ctx, el: &Value, name: &str) -> Js<Option<String>> {
    let style = ctx.member_get(el, "style")?;
    if let Ok(Value::Str(v)) = invoke(ctx, &style, "getPropertyValue", &[Value::str(name)]) {
        if !v.is_empty() {
            return Ok(Some(substitute(ctx, el, name, &v)?));
        }
    }
    Ok(None)
}
fn raw(ctx: &mut Ctx, el: &Value, name: &str) -> Js<String> {
    // The style cascade resolves author rules and inline styles above
    // presentation attributes. Keep the attribute path for paints that
    // do not have a cascaded CSS value.
    if matches!(name, "fill" | "stroke" | "stop-color") {
        if let Value::Str(value) = computed::query(ctx, el, name)? {
            if !value.is_empty() {
                return Ok(value.to_string());
            }
        }
    }
    if let Some(value) = inline(ctx, el, name)? {
        return Ok(value);
    }
    match attr(ctx, el, name)? {
        Value::Str(v) => substitute(ctx, el, name, &v),
        _ => Ok(String::new()),
    }
}

/// Foreign children in an SVG graphics tree do not produce SVG rendering
/// boxes. Preserve their cascaded presentation tokens without applying the
/// color, URL and keyword conversions used by rendered SVG graphics.
pub(crate) fn foreign(ctx: &mut Ctx, el: &Value, name: &str) -> Js<Option<String>> {
    let initial = match name {
        "font-family" => "Times New Roman",
        "font-size-adjust" => "none",
        "font-stretch" => "100%",
        "writing-mode" => "lr-tb",
        "pointer-events" => "visiblePainted",
        "fill" => "black",
        "stroke"
        | "flood-color"
        | "lighting-color"
        | "stop-color"
        | "color-interpolation-filters" => "",
        _ => match metadata(name) {
            Some((v, _)) => v,
            None => return Ok(None),
        },
    };
    Ok(Some(
        inline(ctx, el, name)?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| initial.to_owned()),
    ))
}
fn parent(ctx: &mut Ctx, el: &Value) -> Js<Option<Value>> {
    let p = ctx.member_get(el, "parentElement")?;
    if p.boolean_value(ctx)
        && matches!(ctx.member_get(&p,"namespaceURI")?,Value::Str(ns) if &*ns==elements::NS)
    {
        Ok(Some(p))
    } else {
        Ok(None)
    }
}
fn rgba(s: &str) -> Option<Vec<f64>> {
    let c = style::parse_rgba_ctx(s, (0, 0, 0), (0, 0, 0))?;
    Some(vec![c.r as f64, c.g as f64, c.b as f64, c.a as f64 / 255.])
}
fn format_color(v: &[f64]) -> String {
    let [r, g, b, a] = std::array::from_fn(|i| v.get(i).copied().unwrap_or(1.));
    let [r, g, b] = [r, g, b].map(|n| n.round().clamp(0., 255.) as u8);
    if a >= 1. {
        format!("rgb({r}, {g}, {b})")
    } else {
        format!("rgba({r}, {g}, {b}, {})", (a * 100.).round() / 100.)
    }
}
fn current(ctx: &mut Ctx, el: &Value) -> Vec<f64> {
    if let Ok(Value::Str(v)) = computed::query(ctx, el, "color") {
        if let Some(c) = rgba(&v) {
            return c;
        }
    }
    vec![0., 0., 0., 1.]
}
fn color(ctx: &mut Ctx, el: &Value, name: &str, value: &str, initial: &str) -> Js<String> {
    let parse = |ctx: &mut Ctx, s: &str| {
        if s.eq_ignore_ascii_case("currentcolor") {
            current(ctx, el)
        } else {
            rgba(s)
                .or_else(|| rgba(initial))
                .unwrap_or_else(|| vec![0., 0., 0., 1.])
        }
    };
    let base = parse(ctx, value);
    let v = animation::evaluate(ctx, el, name, base, |ctx, s| Ok(parse(ctx, s)))?;
    Ok(format_color(&v))
}
fn resolve(ctx: &mut Ctx, url: &str) -> Js<String> {
    let g = ctx.global_this();
    let doc = ctx.member_get(&g, "document")?;
    let base = ctx.member_get(&doc, "baseURI")?;
    let ctor = ctx.member_get(&g, "URL")?;
    let u = ctx.construct_value(ctor, &[Value::str(url), base])?;
    let v = ctx.member_get(&u, "href")?;
    Ok(ctx.coerce_string(&v)?.to_string())
}
fn paint(ctx: &mut Ctx, el: &Value, name: &str, value: &str) -> Js<String> {
    if value.eq_ignore_ascii_case("none") {
        return Ok("none".into());
    }
    if value
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("url("))
    {
        if let Some((url, fallback)) = value[4..].split_once(')') {
            let url = url.trim().trim_matches(['\'', '"']);
            let url = resolve(ctx, url).unwrap_or_else(|_| url.into());
            let mut result = format!("url(\"{url}\")");
            let fallback = fallback.trim();
            if !fallback.is_empty() && !name.starts_with("marker-") {
                result.push(' ');
                if fallback.eq_ignore_ascii_case("none") {
                    result.push_str("none")
                } else if fallback.eq_ignore_ascii_case("currentcolor") {
                    result.push_str(&format_color(&current(ctx, el)))
                } else {
                    result.push_str(
                        &rgba(fallback)
                            .map(|c| format_color(&c))
                            .unwrap_or_else(|| "rgb(0, 0, 0)".into()),
                    )
                }
            }
            return Ok(result);
        }
    }
    if name.starts_with("marker-") {
        return Ok(value.into());
    }
    if value.eq_ignore_ascii_case("currentcolor") {
        return Ok(format_color(&current(ctx, el)));
    }
    Ok(rgba(value)
        .map(|c| format_color(&c))
        .unwrap_or_else(|| value.to_owned()))
}
fn font_size(ctx: &mut Ctx, el: &Value) -> f64 {
    if let Ok(Value::Str(v)) = computed::query(ctx, el, "font-size") {
        let n = geometry::length(&v).0;
        if n > 0. {
            return n;
        }
    }
    16.
}
fn length(ctx: &mut Ctx, el: &Value, raw: &str, nonnegative: bool) -> Js<String> {
    let g = ctx.global_this();
    use crate::environment::cssom::calc::{compute, Metrics};
    let doc = ctx.member_get(el, "ownerDocument")?;
    let root = ctx.member_get(&doc, "documentElement")?;
    let metrics = Metrics {
        ch: None,
        lh: None,
        fs: font_size(ctx, el),
        rfs: font_size(ctx, &root),
        vw: ctx
            .member_get(&g, "innerWidth")?
            .as_num_opt()
            .unwrap_or_default(),
        vh: ctx
            .member_get(&g, "innerHeight")?
            .as_num_opt()
            .unwrap_or_default(),
    };
    let Some(s) = compute(raw, metrics) else {
        return Ok(raw.into());
    };
    Ok(if nonnegative && s.starts_with('-') && s.ends_with("px") {
        "0px".into()
    } else {
        s
    })
}
pub(crate) fn paint_order(v: &str) -> String {
    let default = ["fill", "stroke", "markers"];
    let mut full = vec![];
    for t in v.split_whitespace() {
        if !default.contains(&t) || full.contains(&t) {
            return "normal".into();
        }
        full.push(t)
    }
    if full.is_empty() {
        return "normal".into();
    }
    for t in default {
        if !full.contains(&t) {
            full.push(t)
        }
    }
    let mut rest = default.into_iter().filter(|t| *t != full[0]);
    if rest.next() == Some(full[1]) {
        full[0].into()
    } else {
        full[..2].join(" ")
    }
}
fn decoration(v: &str) -> String {
    if matches!(v, "spelling-error" | "grammar-error") {
        return v.into();
    }
    let words = ["underline", "overline", "line-through", "blink"]
        .into_iter()
        .filter(|t| v.split_whitespace().any(|w| w == *t))
        .collect::<Vec<_>>();
    if words.is_empty() {
        "none".into()
    } else {
        words.join(" ")
    }
}
fn dash(ctx: &mut Ctx, el: &Value, s: &str) -> Js<String> {
    let mut depth = 0usize;
    let mut parts = vec![];
    for part in s
        .split(|c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && (c.is_whitespace() || c == ',')
        })
        .filter(|s| !s.is_empty())
    {
        parts.push(length(ctx, el, part, true)?)
    }
    Ok(parts.join(", "))
}
pub(crate) fn computed(ctx: &mut Ctx, el: &Value, name: &str) -> Js<Option<String>> {
    let Some((initial, inherited)) = metadata(name) else {
        return Ok(None);
    };
    let mut el = el.clone();
    let (value, lower) = loop {
        let value = raw(ctx, &el, name)?;
        let lower = value.to_ascii_lowercase();
        if name == "text-decoration-color" {
            let mut color = value;
            if lower == "inherit" {
                color = if let Some(p) = parent(ctx, &el)? {
                    raw(ctx, &p, name)?
                } else {
                    String::new()
                };
            }
            let c = if color.eq_ignore_ascii_case("currentcolor") {
                current(ctx, &el)
            } else {
                rgba(&color).unwrap_or_else(|| current(ctx, &el))
            };
            return Ok(Some(format_color(&c)));
        }
        if lower == "initial" {
            return Ok(Some(initial.into()));
        }
        if lower == "inherit" || (inherited && matches!(lower.as_str(), "" | "unset" | "revert")) {
            if let Some(p) = parent(ctx, &el)? {
                if !value.is_empty() || animation::samples(ctx, &el, name)?.is_empty() {
                    el = p;
                    continue;
                }
            }
        }
        if matches!(lower.as_str(), "inherit" | "unset" | "revert") {
            return Ok(Some(initial.into()));
        }
        break (value, lower);
    };
    let result = match name {
        "clip" if lower.starts_with("rect(") && lower.ends_with(')') => {
            let mut parts = Vec::new();
            for raw in value[5..value.len() - 1]
                .split([',', ' ', '\t', '\n', '\r', '\x0c'])
                .filter(|v| !v.is_empty())
            {
                parts.push(length(ctx, &el, raw, false)?);
            }
            if parts.len() == 4 {
                format!("rect({})", parts.join(", "))
            } else {
                initial.into()
            }
        }
        "marker" => {
            let a = computed(ctx, &el, "marker-start")?;
            return Ok(
                if a == computed(ctx, &el, "marker-mid")? && a == computed(ctx, &el, "marker-end")?
                {
                    a
                } else {
                    Some(String::new())
                },
            );
        }
        "color" | "stop-color" | "flood-color" | "lighting-color" => {
            color(ctx, &el, name, &value, initial)?
        }
        "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" => {
            let base = if value.is_empty() {
                1.
            } else {
                geometry::length(&value).0
            };
            let v =
                animation::evaluate(ctx, &el, name, vec![base], |_, s| Ok(animation::vector(s)))?;
            v.first().copied().unwrap_or(base).clamp(0., 1.).to_string()
        }
        _ if value.is_empty() => initial.into(),
        "fill" | "stroke" | "marker-start" | "marker-mid" | "marker-end" => {
            paint(ctx, &el, name, &value)?
        }
        "stroke-width" | "x" | "y" | "cx" | "cy" | "r" | "rx" | "ry" | "stroke-dashoffset"
            if lower != "auto" =>
        {
            length(
                ctx,
                &el,
                &value,
                matches!(name, "stroke-width" | "r" | "rx" | "ry"),
            )?
        }
        "stroke-dasharray" if lower != "none" => dash(ctx, &el, &value)?,
        "stroke-miterlimit" => geometry::length(&value).1.to_string(),
        "text-decoration-line" => decoration(&lower),
        "paint-order" => paint_order(&lower),
        _ => lower,
    };
    Ok(Some(result))
}
