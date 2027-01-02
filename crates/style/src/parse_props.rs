use crate::*;

/// Parse a `content` value into the string a pseudo-element should render, or `None` when the
/// value generates no box. Handles: a quoted string (with minimal escape handling — `\"`, `\\`,
/// and `\XXXX`/`\XX…` hex unicode escapes); `none`/`normal` → `None`; and `attr(name)`, which is
/// returned verbatim (`attr(name)`) for [`resolve_content_attr`] to resolve once the element is
/// known. The document-order generated-content pass resolves multi-token lists,
/// quotes and counters after the element and pseudo cascades are complete.
pub(crate) fn parse_content(val: &str) -> Option<String> {
    // Only the content before a top-level slash is painted. Quoted
    // slashes and URL path separators belong to the content itself.
    let parts;
    let v = if val.contains('/') {
        parts = css::split_top_level(val, '/');
        parts[0].trim()
    } else {
        val.trim()
    };
    let lower = v.to_ascii_lowercase();
    if lower == "none" || lower == "normal" {
        return None;
    }
    // A single quoted string.
    if (v.starts_with('"') && v.ends_with('"') && v.len() >= 2)
        || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2)
    {
        return Some(unescape_content_string(&v[1..v.len() - 1]));
    }
    // `attr(name)` — kept verbatim; resolved against the element later.
    if lower.starts_with("attr(") && v.ends_with(')') {
        return Some(v.to_string());
    }
    // Keep a box for non-text content and tokens awaiting the document-order pass.
    Some(String::new())
}

/// CSS strings share the same escape and escaped-newline rules as quoted
/// family names, including CRLF and whitespace following hex escapes.
pub(crate) fn unescape_content_string(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_owned();
    }
    css::decode_family_string(&s.chars().collect::<Vec<_>>()).unwrap_or_else(|| s.to_owned())
}

#[test]
fn content_escapes_consume_crlf_and_hex_terminators() {
    assert_eq!(
        unescape_content_string("a\\\r\nb\\41\tc\\0 "),
        "abAc\u{fffd}"
    );
}

/// Resolve a parsed `content` string against the originating element: if it's an `attr(name)`
/// reference, return the element's `name` attribute value (or empty string when absent);
/// otherwise return it unchanged.
pub(crate) fn resolve_content_attr(content: &str, el: &dom::ElementData) -> String {
    let lower = content.to_ascii_lowercase();
    if lower.starts_with("attr(") && content.ends_with(')') {
        let name = content[5..content.len() - 1].trim();
        // The HTML parser normalizes attribute names. XML, including
        // namespaced XHTML, retains their spelling and matches exactly.
        if el.namespace.is_some() {
            return el.attrs.get(name).cloned().unwrap_or_default();
        }
        return el
            .attrs
            .get(&name.to_ascii_lowercase())
            .or_else(|| {
                el.attrs
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v)
            })
            .cloned()
            .unwrap_or_default();
    }
    content.to_string()
}

/// Parse a `min-width`/`max-width`/`min-height`/`max-height` value. `none`/`auto`/empty → `None`
/// (no constraint). Resolve font-relative lengths against the element and retain percentages.
pub(crate) fn parse_size_constraint(val: &str, font_size: f32) -> Option<SizeConstraint> {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() || v == "none" || v == "auto" {
        return None;
    }
    if let Some(p) = v.strip_suffix('%') {
        return p
            .trim()
            .parse::<f32>()
            .ok()
            .map(|x| SizeConstraint::Pct(x / 100.0));
    }
    if (v.starts_with("min(") || v.starts_with("max(")) && v.ends_with(')') && v.contains('%') {
        if let Some((a, b)) = v[4..v.len() - 1].split_once(',') {
            let (pct, len) = if a.trim().ends_with('%') {
                (a, b)
            } else {
                (b, a)
            };
            if let (Some(fraction), Some(length)) = (
                parse_percent(pct.trim()),
                parse_length_fs(len.trim(), font_size).filter(|_| !len.contains('%')),
            ) {
                return Some(SizeConstraint::Compare {
                    minimum: v.starts_with("min("),
                    fraction: fraction / 100.,
                    length,
                });
            }
        }
    }
    if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(&v, font_size) {
        return Some(SizeConstraint::Calc {
            fraction: pct / 100.,
            px,
        });
    }
    parse_length_fs(val, font_size).map(SizeConstraint::Px)
}

/// Keep percentage padding separate until layout knows the containing width.
/// Expand shorthands before committing so one invalid side rejects the rule.
pub(crate) fn apply_padding(style: &mut ComputedStyle, prop: &str, val: &str) {
    // Padding is non-inherited. Reset the absolute and percentage components together.
    let reset =
        val.trim().eq_ignore_ascii_case("initial") || val.trim().eq_ignore_ascii_case("unset");
    let parts = tokenize_paren_aware(if reset { "0" } else { val });
    let sides: &[usize] = match prop {
        "padding" => &[0, 1, 2, 3],
        "padding-block" | "padding-inline" => style.logical_pair(prop == "padding-inline"),
        "padding-top" | "padding-block-start" => &[0],
        "padding-right" | "padding-inline-end" => &[1],
        "padding-bottom" | "padding-block-end" => &[2],
        "padding-left" | "padding-inline-start" => &[3],
        _ => return,
    };
    if parts.is_empty() || parts.len() > sides.len() {
        return;
    }
    let mut values = [(0., 0.); 4];
    for (i, part) in parts.iter().enumerate() {
        values[i] = if let Some(p) = parse_percent(part).filter(|p| p.is_finite() && *p >= 0.) {
            (0., p / 100.)
        } else if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(part, style.font_size)
        {
            (if pct == 0. { px.max(0.) } else { px }, pct / 100.)
        } else if let Some(px) = parse_length_fs(part, style.font_size).filter(|n| *n >= 0.) {
            (px, 0.)
        } else {
            return;
        };
    }
    let px = &mut style.padding;
    let pct = &mut style.padding_pct;
    for (i, side) in sides.iter().enumerate() {
        let index = if i == 3 && parts.len() == 3 {
            1
        } else {
            i % parts.len()
        };
        let value = values[index];
        style.padding_ch[*side] = ch_count(&parts[index]).unwrap_or(0.);
        match side {
            0 => (px.top, pct.top) = value,
            1 => (px.right, pct.right) = value,
            2 => (px.bottom, pct.bottom) = value,
            _ => (px.left, pct.left) = value,
        }
    }
}

/// A calculated number inherits as a multiplier, even if it came from
/// dividing two dimensions. Lengths and percentages inherit as pixels.
pub(crate) fn line_height_ratio(value: &str, font_size: f32) -> Option<f32> {
    if has_math_func(value) {
        math::Metrics::current(font_size)
            .number(value, None)
            .map(|n| n as f32)
    } else {
        value.trim().parse().ok()
    }
}

/// Parse `line-height`: unitless number (× font-size), `px`, or `%`/`em`/`rem` (× font-size,
/// rem × 16). `normal` → `None` (use the font metric). Returns resolved px.
pub(crate) fn parse_line_height(val: &str, font_size: f32) -> Option<f32> {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() || v == "normal" {
        return None;
    }
    if has_math_func(&v) {
        return line_height_ratio(&v, font_size)
            .map(|ratio| ratio * font_size)
            .or_else(|| font_length(&v, font_size));
    }
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|x| x / 100.0 * font_size);
    }
    if let Some(e) = v.strip_suffix("rem") {
        return e
            .trim()
            .parse::<f32>()
            .ok()
            .map(|x| x * crate::cascade::root_em());
    }
    if let Some(e) = v.strip_suffix("em") {
        return e.trim().parse::<f32>().ok().map(|x| x * font_size);
    }
    if let Some(px) = v.strip_suffix("px") {
        return px.trim().parse::<f32>().ok();
    }
    if let Some(pt) = v.strip_suffix("pt") {
        return pt.trim().parse::<f32>().ok().map(|x| x * 4.0 / 3.0);
    }
    // Unitless: a multiple of the font size.
    v.parse::<f32>()
        .ok()
        .map(|x| x * font_size)
        .or_else(|| parse_length_fs(&v, font_size))
}

/// Apply a `text-decoration`/`text-decoration-line` value: detect `underline` / `line-through` /
/// `overline` / `none` keywords (color/style tokens ignored). `none` clears both flags.
pub(crate) fn apply_text_decoration(style: &mut ComputedStyle, val: &str) {
    let lower = val.to_ascii_lowercase();
    if lower.split_whitespace().any(|t| t == "none") {
        style.underline = false;
        style.line_through = false;
        style.overline = false;
        return;
    }
    for tok in lower.split_whitespace() {
        match tok {
            "underline" => style.underline = true,
            "line-through" => style.line_through = true,
            "overline" => style.overline = true,
            _ => {}
        }
    }
}

/// Parse the uniform radius after handling multi-length values (mixed percentages
/// and elliptical `/` syntax are simplified away). `%` resolves to `None` here (can't resolve
/// without box size) → falls back to 0; px/unitless resolve directly.
pub(crate) fn parse_border_radius(val: &str) -> Option<f32> {
    // A single math function (which may itself contain spaces / a `/`) is evaluated whole.
    if has_math_func(val) {
        return eval_length(val, 16.0).map(|r| r.max(0.0));
    }
    // Ignore the elliptical `a / b` part: use the horizontal radii before `/`.
    let main = val.split('/').next().unwrap_or(val);
    let first = main.split_whitespace().next()?;
    let lower = first.trim().to_ascii_lowercase();
    if lower.ends_with('%') {
        // Percentage radius unsupported (needs box size); approximate as 0 → square.
        return Some(0.0);
    }
    parse_length(first).map(|r| r.max(0.0))
}

/// Percentage component of the simplified uniform border radius, retained until box geometry is
/// known. Elliptical/per-corner syntax still uses its first horizontal component.
pub(crate) fn parse_border_radius_pct(val: &str) -> Option<f32> {
    let main = val.split('/').next().unwrap_or(val);
    let first = main.split_whitespace().next()?.trim();
    first
        .strip_suffix('%')
        .and_then(|p| p.trim().parse::<f32>().ok())
        .map(|p| (p / 100.0).max(0.0))
}

/// Split `s` on top-level commas (not inside parens). Returns trimmed non-empty parts.
pub(crate) fn split_top_commas(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                let p: String = chars[start..i].iter().collect();
                let p = p.trim();
                if !p.is_empty() {
                    parts.push(p.to_string());
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let p: String = chars[start..].iter().collect();
    let p = p.trim();
    if !p.is_empty() {
        parts.push(p.to_string());
    }
    parts
}

/// Parse an angle token (`90deg`, `0.5turn`, `1.57rad`, bare number=deg) to degrees.
pub(crate) fn parse_angle_deg(tok: &str) -> Option<f32> {
    if tok.contains('(') {
        if let math::Quantity::Angle(n) =
            math::parse_with_container(tok, math::Metrics::default(), None, None)?
        {
            return Some(n.to_degrees() as f32);
        }
    }
    let t = tok.trim().to_ascii_lowercase();
    if let Some(n) = t.strip_suffix("deg") {
        n.trim().parse::<f32>().ok()
    } else if let Some(n) = t.strip_suffix("grad") {
        n.trim().parse::<f32>().ok().map(|x| x * 0.9)
    } else if let Some(n) = t.strip_suffix("rad") {
        n.trim().parse::<f32>().ok().map(|x| x.to_degrees())
    } else if let Some(n) = t.strip_suffix("turn") {
        n.trim().parse::<f32>().ok().map(|x| x * 360.0)
    } else {
        t.parse::<f32>().ok()
    }
}

/// Return the first CSS url() and the text after its closing parenthesis.
/// A quoted argument is a CSS string, so a ')' inside a data URL is ordinary
/// payload. Escaped quotes and escaped unquoted ')' must not end the token.
fn css_url_and_tail(value: &str) -> Option<(String, &str)> {
    let start = value.to_ascii_lowercase().find("url(")?;
    let arg = value[start + 4..].trim_start();
    let quote = arg.chars().next().filter(|c| matches!(c, '"' | '\''));
    let body = if quote.is_some() { &arg[1..] } else { arg };
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next()?;
        } else if quote.is_none()
            && (matches!(c, '"' | '\'' | '(')
                || (c.is_ascii_whitespace() && !body[i..].trim_start().starts_with(')')))
        {
            return None;
        } else if c == quote.unwrap_or(')') {
            let mut tail = &body[i + 1..];
            if quote.is_some() {
                tail = tail.trim_start().strip_prefix(')')?;
            }
            let raw = body[..i].trim();
            return (!raw.is_empty()).then(|| (unescape_content_string(raw), tail));
        }
    }
    None
}

/// A single CSS image can replace an element. Lists and strings are distinct.
pub(crate) fn single_content_url(value: &str) -> Option<String> {
    if !value.get(..4)?.eq_ignore_ascii_case("url(") {
        return None;
    }
    let (url, tail) = css_url_and_tail(value)?;
    tail.trim().is_empty().then_some(url)
}

pub(crate) fn extract_css_url(val: &str) -> Option<String> {
    css_url_and_tail(val).map(|(url, _)| url)
}

/// Resolve a relative CSS `url(...)` value against the stylesheet's `base` URL, returning an
/// absolute URL. `data:` URLs and anything that fails to resolve (e.g. no base, or `base` isn't a
/// valid absolute URL) are returned unchanged — the engine then falls back to resolving against the
/// document URL. This is what makes `url('../icons/x.svg')` in an external sheet load from the
/// sheet's directory, not the document's.
pub(crate) fn resolve_css_url(url: &str, base: Option<&str>) -> String {
    let trimmed = url.trim();
    // `data:` URLs are already self-contained; never rewrite them.
    if trimmed.to_ascii_lowercase().starts_with("data:") {
        return trimmed.to_string();
    }
    let Some(base) = base else {
        return trimmed.to_string();
    };
    wurl::resolve(trimmed, base).unwrap_or_else(|| trimmed.to_string())
}

/// Parse a `mask` / `mask-image` value into a [`MaskImage`]. Extracts the first `url(...)` source
/// (with surrounding quotes stripped) and scans for a `contain` / `cover` size keyword (the part
/// after `/` in the shorthand). Other tokens (`no-repeat`, `center`, position, etc.) are ignored.
/// Returns `None` when there's no `url(...)` (e.g. a gradient-as-mask, which is out of scope).
pub(crate) fn parse_mask(val: &str) -> Option<MaskImage> {
    let (url, tail) = css_url_and_tail(val)?;
    let after_url = tail.to_ascii_lowercase();
    let size = if after_url.contains("cover") {
        MaskSize::Cover
    } else if after_url.contains("contain") {
        MaskSize::Contain
    } else {
        MaskSize::Stretch
    };
    Some(MaskImage { url, size })
}

/// A validated single background layer. Omitted components take their initial values.
pub(crate) struct BgShorthand {
    pub origin: Option<String>,
    pub clip: Option<String>,
    pub fixed: bool,
    pub color: Option<String>,
    pub gradient: Option<Gradient>,
    pub url: Option<String>,
    pub repeat: BgRepeat,
    pub size: BgSize,
    pub position: (BgLen, BgLen),
}

/// Resolve relative units at the element's font size, retaining percentages for layout.
fn parse_bg_len(tok: &str, font_size: f32) -> Option<BgLen> {
    let t = tok.trim().to_ascii_lowercase();
    if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(&t, font_size) {
        return Some(BgLen::Calc(pct / 100., px));
    }
    if t == "auto" {
        return Some(BgLen::Auto);
    }
    if t == "0" {
        return Some(BgLen::Px(0.0));
    }
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| BgLen::Pct(v / 100.0));
    }
    if t.contains('(') || t.parse::<f32>().is_ok_and(|n| n != 0.) {
        return None;
    }
    parse_length_fs(&t, font_size)
        .filter(|n| n.is_finite())
        .map(BgLen::Px)
}

/// Validate each layer before committing any shorthand resets.
/// Keep slashes inside functions (URLs and alpha channels) intact.
pub(crate) fn parse_background_shorthand(
    val: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
    font_size: f32,
) -> Option<BgShorthand> {
    // Preserve a foreground gradient over one URL. For other stacks
    // keep the preferred image and the final layer's background color.
    let mut layers = Vec::new();
    let mut depth = 0;
    let mut spaced = String::new();
    for c in val.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                let layer = parse_background_layer(&spaced, current, inherited, font_size)?;
                if layer.color.is_some() {
                    return None;
                }
                layers.push(layer);
                spaced.clear();
                continue;
            }
            '/' if depth == 0 => {
                spaced.push_str(" / ");
                continue;
            }
            _ => {}
        }
        spaced.push(c);
        // A top-level function ends its token even in minified values like url(x)100% 0.
        if c == ')' && depth == 0 {
            spaced.push(' ');
        }
    }
    if depth != 0 {
        return None;
    }
    let mut last = parse_background_layer(&spaced, current, inherited, font_size)?;
    if layers.is_empty() {
        return Some(last);
    }
    if layers.len() == 1 && last.url.is_some() && layers[0].gradient.is_some() {
        last.gradient = layers[0].gradient.take();
        return Some(last);
    }
    let color = last.color.take();
    layers.push(last);
    if layers.iter().all(|l| l.gradient.is_some()) {
        let gradients = layers
            .iter_mut()
            .filter_map(|l| l.gradient.take())
            .collect();
        let origins = layers.iter().any(|l| l.origin.is_some()).then(|| {
            layers
                .iter()
                .map(|l| l.origin.as_deref().unwrap_or("padding-box"))
                .collect::<Vec<_>>()
                .join(", ")
        });
        let clips = layers.iter().any(|l| l.clip.is_some()).then(|| {
            layers
                .iter()
                .map(|l| l.clip.as_deref().unwrap_or("border-box"))
                .collect::<Vec<_>>()
                .join(", ")
        });
        let mut front = layers.remove(0);
        front.origin = origins;
        front.clip = clips;
        front.gradient = Some(Gradient::Layers(gradients));
        front.color = color;
        return Some(front);
    }
    let mut selected = layers
        .into_iter()
        .rev()
        .max_by_key(|l| (l.url.is_some(), l.gradient.is_some()))?;
    selected.color = color;
    Some(selected)
}

fn parse_background_layer(
    spaced: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
    font_size: f32,
) -> Option<BgShorthand> {
    if spaced.trim().is_empty() {
        return None;
    }
    let mut color = None;
    let mut url = None;
    let mut gradient = None;
    let mut image_seen = false;
    let mut repeat = None;
    let mut position = Vec::new();
    let mut size = None;
    let mut attachment = None;
    let mut boxes = Vec::new();
    let mut tokens = tokenize_paren_aware(spaced).into_iter().peekable();
    let mut in_position = false;
    while let Some(token) = tokens.next() {
        let lower = token.to_ascii_lowercase();
        let after_position = in_position;
        in_position = false;
        match lower.as_str() {
            "none" if !image_seen => image_seen = true,
            "repeat" | "repeat-x" | "repeat-y" | "no-repeat" if repeat.is_none() => {
                let mut value = lower;
                if matches!(value.as_str(), "repeat" | "no-repeat")
                    && tokens.peek().is_some_and(|t| {
                        t.eq_ignore_ascii_case("repeat") || t.eq_ignore_ascii_case("no-repeat")
                    })
                {
                    value.push(' ');
                    value.push_str(&tokens.next()?);
                }
                repeat = Some(parse_bg_repeat(&value));
            }
            "scroll" | "fixed" | "local" if attachment.is_none() => {
                attachment = Some(lower == "fixed")
            }
            "border-box" | "padding-box" | "content-box" if boxes.len() < 2 => boxes.push(lower),
            "/" if after_position && size.is_none() => {
                let mut value = tokens.next()?.to_ascii_lowercase();
                if !matches!(value.as_str(), "cover" | "contain") {
                    let valid_size = |v: &str| valid_bg_dimension(v, font_size);
                    if !valid_size(&value) {
                        return None;
                    }
                    if tokens.peek().is_some_and(|t| valid_size(t)) {
                        value.push(' ');
                        value.push_str(&tokens.next()?);
                    }
                }
                size = Some(parse_bg_size(&value, font_size));
            }
            "inherit" | "auto" => return None,
            t if matches!(t, "left" | "right" | "center" | "top" | "bottom")
                || parse_bg_len(t, font_size).is_some() =>
            {
                if !after_position && !position.is_empty() {
                    return None;
                }
                position.push(lower);
                in_position = true;
            }
            _ if !image_seen && lower.starts_with("url(") && lower.ends_with(')') => {
                url = Some(extract_css_url(&token)?);
                image_seen = true;
            }
            _ if color.is_none() && parse_rgba_ctx(&token, current, inherited).is_some() => {
                color = Some(token)
            }
            _ if !image_seen => {
                gradient = Some(parse_gradient(&token, current, inherited)?);
                image_seen = true;
            }
            _ => return None,
        }
    }
    match position.as_slice() {
        [] | [_] => {}
        [a, b] => {
            let horizontal = |v: &str| matches!(v, "left" | "right" | "center");
            let vertical = |v: &str| matches!(v, "top" | "bottom" | "center");
            let xy = (horizontal(a) || parse_bg_len(a, font_size).is_some())
                && (vertical(b) || parse_bg_len(b, font_size).is_some());
            let yx = vertical(a) && horizontal(b);
            if !xy && !yx {
                return None;
            }
        }
        _ => return None,
    }
    Some(BgShorthand {
        origin: boxes.first().cloned(),
        clip: boxes.pop(),
        fixed: attachment.unwrap_or(false),
        color,
        url,
        gradient,
        repeat: repeat.unwrap_or(BgRepeat::Repeat),
        size: size.unwrap_or(BgSize::Auto),
        position: parse_bg_position(&position.join(" "), font_size),
    })
}

/// Parse `background-size`: `cover` / `contain` / `auto`, or one–two components (px / percentage /
/// `auto`). A single component sets the width; the height defaults to `auto`.
pub(crate) fn parse_bg_size(val: &str, font_size: f32) -> BgSize {
    let v = val.trim().to_ascii_lowercase();
    match v.as_str() {
        "cover" => return BgSize::Cover,
        "contain" => return BgSize::Contain,
        "" | "auto" | "auto auto" | "initial" | "unset" | "normal" => return BgSize::Auto,
        _ => {}
    }
    let mut tokens = tokenize_paren_aware(&v).into_iter();
    let Some(x) = tokens.next() else {
        return BgSize::Auto;
    };
    let y = tokens.next().unwrap_or_else(|| "auto".into());
    if tokens.next().is_some() {
        return BgSize::Auto;
    }
    match (parse_bg_len(&x, font_size), parse_bg_len(&y, font_size)) {
        (Some(w), Some(h)) => BgSize::Exact(w, h),
        _ if valid_bg_dimension(&x, font_size) && valid_bg_dimension(&y, font_size) => {
            BgSize::Calculated(std::sync::Arc::new(CalculatedBgSize {
                axes: [x, y],
                metrics: math::Metrics::current(font_size),
            }))
        }
        _ => BgSize::Auto,
    }
}

fn valid_bg_dimension(v: &str, font_size: f32) -> bool {
    match parse_bg_len(v, font_size) {
        Some(BgLen::Calc(_, _) | BgLen::Auto) => true,
        Some(BgLen::Pct(n) | BgLen::Px(n)) => n >= 0.,
        None => math::Metrics::current(font_size)
            .length(v, Some(100.))
            .is_some(),
    }
}

/// Parse `background-repeat` (single keyword or two-value `<x> <y>`).
pub(crate) fn parse_bg_repeat(val: &str) -> BgRepeat {
    let v = val.trim().to_ascii_lowercase();
    match v.as_str() {
        "no-repeat" => return BgRepeat::NoRepeat,
        "repeat-x" => return BgRepeat::RepeatX,
        "repeat-y" => return BgRepeat::RepeatY,
        "repeat" | "" | "repeat repeat" => return BgRepeat::Repeat,
        _ => {}
    }
    let mut it = v.split_whitespace();
    match (it.next(), it.next()) {
        (Some("repeat"), Some("no-repeat")) => BgRepeat::RepeatX,
        (Some("no-repeat"), Some("repeat")) => BgRepeat::RepeatY,
        (Some("no-repeat"), Some("no-repeat")) => BgRepeat::NoRepeat,
        _ => BgRepeat::Repeat,
    }
}

/// Offsets from the far edge measure back from the end of the free space.
fn edge_position(edge: &str, offset: BgLen) -> BgLen {
    if matches!(edge, "right" | "bottom") {
        match offset {
            BgLen::Pct(p) => BgLen::Pct(1. - p),
            BgLen::Px(px) => BgLen::Calc(1., -px),
            BgLen::Calc(p, px) => BgLen::Calc(1. - p, -px),
            BgLen::Auto => BgLen::Auto,
        }
    } else {
        offset
    }
}

/// Shared CSS position grammar for background tiles and replaced content.
pub(crate) fn parse_position(val: &str, font_size: f32) -> Option<(BgLen, BgLen)> {
    let parts = tokenize_paren_aware(&val.trim().to_ascii_lowercase());
    let tokens: Vec<&str> = parts.iter().map(String::as_str).collect();
    let center = BgLen::Pct(0.5);
    let length = |s: &str| parse_bg_len(s, font_size).filter(|v| *v != BgLen::Auto);
    let horizontal = |s: &str| match s {
        "left" => Some(BgLen::Pct(0.)),
        "right" => Some(BgLen::Pct(1.)),
        "center" => Some(center),
        _ => length(s),
    };
    let vertical = |s: &str| match s {
        "top" => Some(BgLen::Pct(0.)),
        "bottom" => Some(BgLen::Pct(1.)),
        "center" => Some(center),
        _ => length(s),
    };
    match tokens.as_slice() {
        [y @ ("top" | "bottom")] => Some((center, vertical(y)?)),
        [x] => Some((horizontal(x)?, center)),
        [a, b] => {
            if matches!(*a, "top" | "bottom") || matches!(*b, "left" | "right") {
                Some((horizontal(b)?, vertical(a)?))
            } else {
                Some((horizontal(a)?, vertical(b)?))
            }
        }
        [_, _, _] | [_, _, _, _] => {
            let mut x = None;
            let mut y = None;
            let mut tokens = tokens.into_iter().peekable();
            for _ in 0..2 {
                let edge = tokens.next()?;
                let offset = tokens.next_if(|s| length(s).is_some()).and_then(length);
                let value = edge_position(edge, offset.unwrap_or(BgLen::Pct(0.)));
                match edge {
                    "left" | "right" if x.is_none() => x = Some(value),
                    "top" | "bottom" if y.is_none() => y = Some(value),
                    "center" if offset.is_none() => {}
                    _ => return None,
                }
            }
            tokens
                .next()
                .is_none()
                .then_some((x.unwrap_or(center), y.unwrap_or(center)))
        }
        _ => None,
    }
}

impl ComputedStyle {
    /// The computed replacement image, independent of the DOM image request.
    pub fn content_image_url(&self) -> Option<String> {
        single_content_url(self.extra_properties.get("content")?)
    }

    pub fn list_style_image_url(&self) -> Option<String> {
        single_content_url(self.extra_properties.get("list-style-image")?)
    }

    /// The background color shares the last image layer's clipping area.
    pub fn background_color_clip(&self) -> Option<&str> {
        let clips = self.extra_properties.get("background-clip")?;
        let last = self
            .extra_properties
            .get("background-image")
            .map_or(0, |images| {
                split_top_level_commas(images).len().saturating_sub(1)
            });
        clips.split(',').cycle().nth(last).map(str::trim)
    }

    /// Match longhands to URL layers after cascade. Shorter CSS lists repeat
    /// cyclically, independent of the order in which declarations appeared.
    pub fn background_images(&self) -> Vec<BgImage> {
        let Some(first) = &self.background_image_url else {
            return Vec::new();
        };
        let list = |key: &str| {
            self.extra_properties
                .get(key)
                .map(|s| split_top_level_commas(s))
                .unwrap_or_default()
        };
        let images = list("background-image");
        let sizes = list("background-size");
        let positions = list("background-position");
        let repeats = list("background-repeat");
        let attachments = list("background-attachment");
        let modes = list("background-blend-mode");
        (0..images.len().max(1))
            .map(|i| {
                let at = |items: &[String]| i % items.len().max(1);
                BgImage {
                    fixed: attachments
                        .get(at(&attachments))
                        .is_some_and(|v| v.eq_ignore_ascii_case("fixed")),
                    url: images
                        .get(i)
                        .and_then(|s| extract_css_url(s))
                        .unwrap_or_else(|| first.clone()),
                    size: sizes.get(at(&sizes)).map_or_else(
                        || self.background_size.clone(),
                        |s| parse_bg_size(s, self.font_size),
                    ),
                    position: positions
                        .get(at(&positions))
                        .map_or(self.background_position, |s| {
                            parse_bg_position(s, self.font_size)
                        }),
                    repeat: repeats
                        .get(at(&repeats))
                        .map_or(self.background_repeat, |s| parse_bg_repeat(s)),
                    lighten: modes
                        .get(at(&modes))
                        .is_some_and(|m| m.trim().eq_ignore_ascii_case("lighten")),
                }
            })
            .collect()
    }
}

pub(crate) fn parse_bg_position(val: &str, font_size: f32) -> (BgLen, BgLen) {
    parse_position(val, font_size).unwrap_or((BgLen::Pct(0.), BgLen::Pct(0.)))
}

fn percentage_ellipse(prelude: &str) -> Option<([f32; 2], [f32; 2])> {
    let mut words = prelude.split_ascii_whitespace().peekable();
    words.next_if_eq(&"ellipse");
    let fraction = |s: &str| parse_percent(s).map(|p| p / 100.);
    let radii = [fraction(words.next()?)?, fraction(words.next()?)?];
    if radii.iter().any(|&r| r <= 0.) {
        return None;
    }
    let center = match words.next() {
        None => [0.5, 0.5],
        Some("at") => [fraction(words.next()?)?, fraction(words.next()?)?],
        _ => return None,
    };
    words.next().is_none().then_some((radii, center))
}

fn split_angular_stop(part: &str) -> (&str, Option<(f32, f32)>) {
    let part = part.trim();
    if let Some((prefix, token)) = part.rsplit_once(char::is_whitespace) {
        let turns = if let Some(pct) = token.strip_suffix('%') {
            pct.parse::<f32>().ok().map(|p| p / 100.)
        } else if token.parse::<f32>().is_ok_and(|n| n != 0.) {
            None
        } else {
            parse_angle_deg(token).map(|a| a / 360.)
        };
        if let Some(value) = turns.filter(|x| x.is_finite()) {
            return (prefix.trim_end(), Some((value, 0.)));
        }
    }
    (part, None)
}

/// Parse a centered conic gradient or a `linear-gradient(...)` / `radial-gradient(...)` (incl. `repeating-*`) value into a
/// [`Gradient`], or `None` if the value isn't a recognized gradient. Color stops without an
/// explicit position are distributed evenly between their neighbors (0..1). Stop positions
/// expressed as `%` remain fractional; absolute lengths are retained in CSS px and resolved from
/// the actual gradient line during paint.
pub(crate) fn parse_gradient(
    val: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
) -> Option<Gradient> {
    let v = val.trim();
    let lower = v.to_ascii_lowercase();
    let conic = strip_func(&lower, v, "conic-gradient");
    let (is_radial, body) = if let Some(rest) = conic {
        (false, rest)
    } else if let Some(rest) = strip_func(&lower, v, "linear-gradient") {
        (false, rest)
    } else if let Some(rest) = strip_func(&lower, v, "repeating-linear-gradient") {
        (false, rest)
    } else if let Some(rest) = strip_func(&lower, v, "radial-gradient") {
        (true, rest)
    } else {
        (true, strip_func(&lower, v, "repeating-radial-gradient")?)
    };

    let mut parts = split_top_commas(body);
    if parts.is_empty() {
        return None;
    }

    // The first part may be a direction/angle (linear) or a shape/size/position prelude (radial)
    // rather than a color stop. Detect by checking whether it parses as a color stop.
    let mut direction = LinearDirection::Angle(180.0); // default: to bottom
    let first_lower = parts[0].to_ascii_lowercase();
    let ellipse = percentage_ellipse(&first_lower);
    let mut from = 0.;
    let first_is_prelude = if conic.is_some() {
        if let Some(angle) = first_lower.strip_prefix("from ") {
            from = parse_angle_deg(angle)? / 360.;
            true
        } else {
            false
        }
    } else if is_radial {
        // Radial prelude starts with a shape/size keyword or `at`.
        ellipse.is_some()
            || first_lower.starts_with("at ")
            || first_lower.contains(" at ")
            || first_lower.starts_with("circle")
            || first_lower.starts_with("ellipse")
            || first_lower.contains("closest")
            || first_lower.contains("farthest")
    } else {
        first_lower.starts_with("to ") || parse_angle_deg(&first_lower).is_some()
    };
    if first_is_prelude {
        if !is_radial && conic.is_none() {
            direction = parse_linear_direction(&first_lower)?;
        }
        parts.remove(0);
    }

    let mut stops: Vec<GradientStop> = Vec::new();
    // Parse each "color [pos]" stop; remember which positions were explicit for distribution.
    let mut explicit: Vec<Option<(f32, f32)>> = Vec::new();
    for part in &parts {
        // A double-position stop is two adjacent stops of the same
        // color. Expand it before distributing omitted positions.
        let split = if conic.is_some() {
            split_angular_stop
        } else {
            split_stop
        };
        let (prefix, last) = split(part);
        let (color_str, first) = split(prefix);
        let color = parse_rgba_ctx(color_str, current, inherited)?;
        let stop = GradientStop {
            color,
            pos: 0.0,
            px: 0.0,
        };
        if first.is_some() {
            stops.push(stop);
            explicit.push(first);
        }
        stops.push(stop);
        explicit.push(last);
    }
    if stops.len() < 2 {
        return None;
    }

    // Distribute positions: clamp to 0..1, default ends to 0 and 1, interpolate gaps.
    let n = stops.len();
    if explicit[0].is_none() {
        explicit[0] = Some((0.0, 0.0));
    }
    if explicit[n - 1].is_none() {
        explicit[n - 1] = Some((1.0, 0.0));
    }
    if conic.is_some() {
        // Fix descending stops before distributing omitted positions.
        let mut previous = f32::NEG_INFINITY;
        for (pos, _) in explicit.iter_mut().flatten() {
            *pos = pos.max(previous);
            previous = *pos;
        }
    }
    let mut i = 0;
    while i < n {
        if explicit[i].is_some() {
            i += 1;
            continue;
        }
        // Find the next explicit stop.
        let prev = explicit[i - 1].unwrap();
        let mut j = i;
        while j < n && explicit[j].is_none() {
            j += 1;
        }
        let next = explicit[j].unwrap();
        let gap = (j - (i - 1)) as f32;
        for k in i..j {
            let frac = (k - (i - 1)) as f32 / gap;
            explicit[k] = Some((
                prev.0 + (next.0 - prev.0) * frac,
                prev.1 + (next.1 - prev.1) * frac,
            ));
        }
        i = j;
    }
    for (s, p) in stops.iter_mut().zip(explicit.iter()) {
        let (pct, px) = p.unwrap();
        s.pos = pct;
        s.px = px;
    }

    if conic.is_some() {
        Some(Gradient::Conic { from, stops })
    } else if is_radial {
        Some(Gradient::Radial { stops, ellipse })
    } else {
        Some(match direction {
            LinearDirection::Angle(angle_deg) => Gradient::Linear { angle_deg, stops },
            LinearDirection::Corner { right, bottom } => Gradient::LinearCorner {
                right,
                bottom,
                stops,
            },
        })
    }
}

/// If `lower` (the lowercased value) starts with `name(` and `v` ends with `)`, return the inner
/// body (from the original-case `v`). Else `None`.
pub(crate) fn strip_func<'a>(lower: &str, v: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}(");
    if lower.starts_with(&prefix) && v.ends_with(')') {
        Some(&v[prefix.len()..v.len() - 1])
    } else {
        None
    }
}

enum LinearDirection {
    Angle(f32),
    Corner { right: bool, bottom: bool },
}

fn parse_linear_direction(s: &str) -> Option<LinearDirection> {
    let Some(rest) = s.trim().strip_prefix("to ") else {
        return parse_angle_deg(s.trim()).map(LinearDirection::Angle);
    };
    let (mut right, mut bottom) = (None, None);
    for word in rest.split_whitespace() {
        match word {
            "left" | "right" if right.is_none() => right = Some(word == "right"),
            "top" | "bottom" if bottom.is_none() => bottom = Some(word == "bottom"),
            _ => return None,
        }
    }
    Some(match (right, bottom) {
        (Some(right), Some(bottom)) => LinearDirection::Corner { right, bottom },
        (Some(right), None) => LinearDirection::Angle(if right { 90. } else { 270. }),
        (None, Some(bottom)) => LinearDirection::Angle(if bottom { 180. } else { 0. }),
        _ => return None,
    })
}

/// Remove one trailing gradient position, keeping percentages and pixels
/// separate until the gradient line length is known.
pub(crate) fn split_stop(part: &str) -> (&str, Option<(f32, f32)>) {
    let trimmed = part.trim();
    // Find the last whitespace-delimited token.
    if let Some(idx) = trimmed.rfind(char::is_whitespace) {
        let last = trimmed[idx + 1..].trim();
        let pos = if let Some(p) = last.strip_suffix('%') {
            p.trim().parse::<f32>().ok().map(|x| (x / 100.0, 0.0))
        } else if last.parse::<f32>() == Ok(0.)
            || last.ends_with("px")
            || last.ends_with("rem")
            || last.ends_with("em")
        {
            parse_length(last).map(|px| (0.0, px))
        } else {
            None
        };
        if pos.is_some() {
            return (trimmed[..idx].trim(), pos);
        }
    }
    (trimmed, None)
}

/// Each shadow has one contiguous run of two to four lengths. Color
/// and inset may precede or follow that run in either order.
struct Shadow<'a> {
    inset: bool,
    color: Option<&'a str>,
    lengths: Vec<&'a str>,
}
fn shadows(v: &str) -> Option<Vec<Shadow<'_>>> {
    if v.trim().eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    registration::values(v, '#')?
        .into_iter()
        .map(|layer| {
            let mut shadow = Shadow {
                inset: false,
                color: None,
                lengths: Vec::new(),
            };
            let mut finished = false;
            for token in registration::values(layer, '+')? {
                if token.eq_ignore_ascii_case("inset") {
                    if shadow.inset {
                        return None;
                    }
                    shadow.inset = true;
                } else if !token.eq_ignore_ascii_case("inherit")
                    && parse_rgba_ctx(token, (0, 0, 0), (0, 0, 0)).is_some()
                {
                    if shadow.color.replace(token).is_some() {
                        return None;
                    }
                } else {
                    if finished || shadow.lengths.len() == 4 {
                        return None;
                    }
                    let lower = token.to_ascii_lowercase();
                    if let Some((n, unit)) = math::numeric(&lower) {
                        if !(math::unit(unit) || unit.is_empty() && n == 0.)
                            || !n.is_finite()
                            || shadow.lengths.len() == 2 && n < 0.
                        {
                            return None;
                        }
                    } else if lower.contains('%')
                        || math::Metrics::current(16.).length(&lower, None).is_none()
                    {
                        return None;
                    }
                    shadow.lengths.push(token);
                    continue;
                }
                finished = !shadow.lengths.is_empty();
            }
            (shadow.lengths.len() >= 2).then_some(shadow)
        })
        .collect()
}

pub fn serialize_box_shadow(v: &str) -> Option<String> {
    let layers = shadows(v)?;
    if layers.is_empty() {
        return Some("none".into());
    }
    Some(
        layers
            .into_iter()
            .map(|s| {
                let mut tokens: Vec<_> = s.color.into_iter().collect();
                tokens.extend(s.lengths.into_iter().map(|v| {
                    if math::numeric(v) == Some((0., "")) {
                        "0px"
                    } else {
                        v
                    }
                }));
                if s.inset {
                    tokens.push("inset");
                }
                tokens.join(" ")
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub(crate) fn parse_box_shadows(
    val: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
    font_size: f32,
) -> Vec<BoxShadow> {
    let Some(layers) = shadows(val) else {
        return Vec::new();
    };
    layers
        .into_iter()
        .map(|s| {
            let length = |i: usize| {
                s.lengths
                    .get(i)
                    .and_then(|t| parse_length_fs(t, font_size))
                    .unwrap_or_default()
            };
            BoxShadow {
                inset: s.inset,
                dx: length(0),
                dy: length(1),
                blur: length(2).max(0.),
                spread: length(3),
                color: s
                    .color
                    .and_then(|v| parse_rgba_ctx(v, current, inherited))
                    .unwrap_or(Rgba {
                        r: current.0,
                        g: current.1,
                        b: current.2,
                        a: 255,
                    }),
            }
        })
        .collect()
}

/// Tokenize a value on whitespace, keeping balanced parens together (so functional colors with
/// internal spaces/commas survive as one token).
pub(crate) fn tokenize_paren_aware(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut i = 0;
    let mut in_tok = false;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() && depth == 0 {
            if in_tok {
                out.push(chars[start..i].iter().collect());
                in_tok = false;
            }
        } else {
            if !in_tok {
                start = i;
                in_tok = true;
            }
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth = (depth - 1).max(0);
            }
        }
        i += 1;
    }
    if in_tok {
        out.push(chars[start..].iter().collect());
    }
    out
}

/// CSSOM exposes the full column-major matrix for a 3D function.
/// The affine painter can use its projection onto the element's z=0 plane.
pub(crate) fn transform_3d(value: &str, font_size: f32) -> Option<[f64; 16]> {
    let (name, args) = value.split_once('(')?;
    if !matches!(
        name.to_ascii_lowercase().as_str(),
        "rotatex" | "rotatey" | "rotatez" | "rotate3d" | "scale3d" | "matrix3d"
    ) {
        return None;
    }
    let args = split_top_commas(args.strip_suffix(')')?);
    let metrics = math::Metrics::current(font_size);
    let scalar = |s: &str| metrics.number(s, None);
    let (x, y, z, angle) = match (name.to_ascii_lowercase().as_str(), args.as_slice()) {
        ("rotatex", [a]) => (1., 0., 0., a),
        ("rotatey", [a]) => (0., 1., 0., a),
        ("rotatez", [a]) => (0., 0., 1., a),
        ("rotate3d", [x, y, z, a]) => (scalar(x)?, scalar(y)?, scalar(z)?, a),
        ("matrix3d", values) if values.len() == 16 => {
            let mut matrix = [0.; 16];
            for (entry, value) in matrix.iter_mut().zip(values) {
                *entry = scalar(value)?;
            }
            return Some(matrix);
        }
        ("scale3d", [x, y, z]) => {
            return Some([
                scalar(x)?,
                0.,
                0.,
                0.,
                0.,
                scalar(y)?,
                0.,
                0.,
                0.,
                0.,
                scalar(z)?,
                0.,
                0.,
                0.,
                0.,
                1.,
            ])
        }
        _ => return None,
    };
    let n = x.hypot(y).hypot(z);
    let math::Quantity::Angle(angle) = math::parse(angle, metrics)? else {
        return None;
    };
    if n == 0. {
        return Some([
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ]);
    }
    let (x, y, z) = (x / n, y / n, z / n);
    let (s, c) = angle.sin_cos();
    let d = 1. - c;
    #[rustfmt::skip]
    let matrix=[
        c+x*x*d, y*x*d+z*s, z*x*d-y*s, 0.,
        x*y*d-z*s, c+y*y*d, z*y*d+x*s, 0.,
        x*z*d+y*s, y*z*d-x*s, c+z*z*d, 0.,
        0.,0.,0.,1.,
    ];
    Some(matrix)
}

/// Parse a `transform` value (a space-separated list of functions) into a composed 2D affine
/// `[a b c d e f]` (column-major-ish: x'=a*x+c*y+e, y'=b*x+d*y+f). Supported: `translate`,
/// `translateX`/`Y`, `scale`/`X`/`Y`, `rotate`, `matrix`. `skewX`/`skewY` are best-effort
/// (applied as shear); unknown functions are skipped. Keep percentage translations symbolic
/// until layout supplies the reference box. Each axis can contribute to both output axes.
/// Returns `None` if no function parsed (so the caller leaves transform unset).
pub(crate) fn parse_transform(val: &str, font_size: f32) -> Option<([f32; 6], [f32; 4])> {
    let v = val.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut m = IDENTITY;
    let mut percent = [0.; 4];
    // With no out-of-plane rotation, depth is constant across the element.
    // Track the z column and homogeneous divisor until the entire list is
    // composed, then project back to our affine painting plane.
    let mut z = [0.; 3];
    let mut w: f32 = 1.;
    let mut any = false;
    for (name, args) in transform_functions(v) {
        let parts = split_top_commas(&args);
        let name = match name.as_str() {
            "perspective" => {
                let distance = transform_arg(&args, font_size)?.max(1.);
                z[0] -= m[4] / distance;
                z[1] -= m[5] / distance;
                z[2] -= w / distance;
                any = true;
                continue;
            }
            "translate3d" | "translatez" => {
                let depth = parts.get(if name == "translatez" { 0 } else { 2 })?;
                if depth.trim().ends_with('%') {
                    return None;
                }
                let depth = transform_arg(depth, font_size)?;
                m[4] += z[0] * depth;
                m[5] += z[1] * depth;
                w += z[2] * depth;
                any = true;
                if name == "translatez" {
                    continue;
                }
                "translate"
            }
            _ => name.as_str(),
        };
        // As with the px translation in mat_mul, the functions to the left
        // determine the direction and scale of each new translation.
        let fraction = |index: usize| {
            parts
                .get(index)
                .and_then(|a| a.trim().strip_suffix('%')?.parse::<f32>().ok())
                .unwrap_or(0.)
                / 100.
        };
        if matches!(name, "translate" | "translatex") {
            let x = fraction(0);
            percent[0] += m[0] * x;
            percent[1] += m[1] * x;
        }
        if matches!(name, "translate" | "translatey") {
            let y = fraction(usize::from(name == "translate"));
            percent[2] += m[2] * y;
            percent[3] += m[3] * y;
        }
        let nums: Vec<f32> = parts
            .iter()
            .filter_map(|a| transform_arg(a, font_size))
            .collect();
        let t = match name {
            "translate" => {
                let x = nums.first().copied().unwrap_or(0.0);
                let y = nums.get(1).copied().unwrap_or(0.0);
                [1.0, 0.0, 0.0, 1.0, x, y]
            }
            "translatex" => [
                1.0,
                0.0,
                0.0,
                1.0,
                nums.first().copied().unwrap_or(0.0),
                0.0,
            ],
            "translatey" => [
                1.0,
                0.0,
                0.0,
                1.0,
                0.0,
                nums.first().copied().unwrap_or(0.0),
            ],
            "scale" => {
                let sx = nums.first().copied().unwrap_or(1.0);
                let sy = nums.get(1).copied().unwrap_or(sx);
                [sx, 0.0, 0.0, sy, 0.0, 0.0]
            }
            "scalex" => [
                nums.first().copied().unwrap_or(1.0),
                0.0,
                0.0,
                1.0,
                0.0,
                0.0,
            ],
            "scaley" => [
                1.0,
                0.0,
                0.0,
                nums.first().copied().unwrap_or(1.0),
                0.0,
                0.0,
            ],
            "rotate" => {
                let deg = parse_angle_deg(&args).unwrap_or(0.0);
                let r = deg.to_radians();
                [r.cos(), r.sin(), -r.sin(), r.cos(), 0.0, 0.0]
            }
            "skewx" => {
                let deg = parse_angle_deg(&args).unwrap_or(0.0);
                [1.0, 0.0, deg.to_radians().tan(), 1.0, 0.0, 0.0]
            }
            "skewy" => {
                let deg = parse_angle_deg(&args).unwrap_or(0.0);
                [1.0, deg.to_radians().tan(), 0.0, 1.0, 0.0, 0.0]
            }
            "matrix" => {
                if nums.len() == 6 {
                    [nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]]
                } else {
                    continue;
                }
            }
            _ => continue,
        };
        m = mat_mul(m, t);
        any = true;
    }
    if any && w > 0. {
        Some((m.map(|n| n / w), percent.map(|n| n / w)))
    } else {
        None
    }
}

/// The 2D-affine identity.
pub(crate) const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Multiply two affines `a` then `b` applied as `a * b` (apply `b` first, then `a`), matching CSS
/// left-to-right function composition (first listed transform is outermost).
pub(crate) fn mat_mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    // a = [a0 a2 a4; a1 a3 a5], b similarly. result = a · b (3x3 augmented).
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

/// Parse a `transform` argument to px/number (`deg`/etc. handled by callers; `%` → left as 0,
/// since its contribution is stored separately until layout).
pub(crate) fn transform_arg(a: &str, font_size: f32) -> Option<f32> {
    let t = a.trim();
    if t.ends_with('%') {
        return Some(0.0);
    }
    if t.contains('(') {
        if let Some(n) = math::Metrics::current(font_size).number(t, None) {
            return Some(n as f32);
        }
    }
    parse_length_fs(t, font_size).or_else(|| t.parse::<f32>().ok())
}

/// Split a transform value into `(function_name_lowercased, args_string)` pairs.
pub(crate) fn transform_functions(s: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        let name_start = i;
        while i < chars.len() && chars[i] != '(' {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let name: String = chars[name_start..i]
            .iter()
            .collect::<String>()
            .trim()
            .to_ascii_lowercase();
        i += 1; // skip '('
        let args_start = i;
        let mut depth = 1i32;
        while i < chars.len() && depth > 0 {
            match chars[i] {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            i += 1;
        }
        let args: String = chars[args_start..i].iter().collect();
        i += 1; // skip ')'
        if !name.is_empty() {
            out.push((name, args));
        }
    }
    out
}

/// Keep lengths separate from percentages until the reference box is known.
pub(crate) fn parse_transform_origin(val: &str, font_size: f32) -> TransformOrigin {
    let value = val.to_ascii_lowercase();
    let mut tokens = value.split_whitespace();
    let mut x = tokens.next().unwrap_or("center");
    let mut y = tokens.next().unwrap_or("center");
    if (matches!(x, "top" | "bottom") && matches!(y, "left" | "right" | "center"))
        || (x == "center" && matches!(y, "left" | "right"))
    {
        std::mem::swap(&mut x, &mut y);
    }
    let resolve = |token: &str| match token {
        "left" | "top" => (0., 0.),
        "right" | "bottom" => (1., 0.),
        "center" => (0.5, 0.),
        _ => {
            if let Some(p) = parse_percent(token) {
                (p / 100., 0.)
            } else if let Some(px) = parse_length_fs(token, font_size) {
                (0., px)
            } else {
                (0.5, 0.)
            }
        }
    };
    let (fx, dx) = resolve(x);
    let (fy, dy) = resolve(y);
    TransformOrigin {
        fraction: (fx, fy),
        offset: (dx, dy),
    }
}
