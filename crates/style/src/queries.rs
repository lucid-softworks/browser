use crate::*;

pub(crate) fn sheet_applies(sheet: &css::Stylesheet) -> bool {
    media_applies(sheet.owner_media.as_deref())
        && sheet.import_media.iter().all(|q| media_applies(Some(q)))
}

/// Decide whether a rule with the given raw `@media` query applies at the assumed desktop
/// viewport ([`assumed_viewport_width()`]). `None` (no media) always applies. We parse the
/// common Tailwind shapes: `screen`/`all` match, `print` does not, and
/// width and height constraints use the current viewport. Multiple
/// `and`-joined conditions must all pass. Unrecognized features are treated as matching
/// (best-effort, so we don't drop rules we can't fully parse).
pub(crate) fn media_applies(media: Option<&str>) -> bool {
    let query = match media {
        None => return true,
        Some(q) => q.trim(),
    };
    if query.is_empty() {
        return true;
    }
    // A comma-separated media query list matches if ANY component matches.
    // Commas inside min(), max() and clamp() belong to the length.
    let mut rest = query;
    loop {
        let (component, next) = split_first_comma(rest);
        if media_component_matches(component) {
            return true;
        }
        let Some(next) = next else { return false };
        rest = next;
    }
}

pub(crate) fn media_component_matches(component: &str) -> bool {
    // CSS allows line breaks, tabs and form feeds on either side of "and".
    let mut lower = component.trim().to_ascii_lowercase();
    if lower.contains(['\n', '\r', '\t', '\x0c']) {
        lower = lower.replace(['\n', '\r', '\t', '\x0c'], " ");
    }
    // A closing parenthesis terminates a CSS token, so minifiers can
    // omit whitespace before the next conjunction.
    if lower.contains(")and ") {
        lower = lower.replace(")and ", ") and ");
    }
    if lower
        .split_whitespace()
        .any(|word| matches!(word, "only" | "not"))
        && !css::valid_media_query_structure(&lower)
    {
        return false;
    }
    // The leading modifier negates the entire conjunction, not just
    // the media type. Comma-separated alternatives are handled above.
    if let Some(query) = lower.strip_prefix("not ") {
        return !media_conjunction_matches(query.trim_start());
    }
    media_conjunction_matches(&lower)
}

fn media_conjunction_matches(lower: &str) -> bool {
    // Split on `and`; each part is a media type or a `(feature: value)` condition.
    for raw in lower.split(" and ") {
        let part = raw.trim();
        let part = part.strip_prefix("only ").unwrap_or(part).trim_start();
        if part.is_empty() {
            continue;
        }
        // Media types.
        if part == "screen" || part == "all" {
            continue;
        }
        if matches!(part, "print" | "speech") {
            return false;
        }
        // Feature conditions like `(min-width: 768px)`.
        if let Some(inner) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
            if let Some((feature, value)) = inner.split_once(':') {
                let feature = feature.trim();
                let value = value.trim();
                match feature {
                    "color" | "min-color" | "max-color" | "monochrome" | "min-monochrome"
                    | "max-monochrome" => {
                        let actual = if feature.ends_with("monochrome") {
                            0
                        } else {
                            8
                        };
                        let Ok(required) = value.parse::<u32>() else {
                            return false;
                        };
                        if match feature.split_once('-') {
                            Some(("min", _)) => actual < required,
                            Some(("max", _)) => actual > required,
                            _ => actual != required,
                        } {
                            return false;
                        }
                    }
                    // Use the same CSS pixel viewport dimensions for device queries
                    // as the JS matchMedia implementation.
                    "device-width" | "device-height" => {
                        let actual = if feature == "device-width" {
                            assumed_viewport_width()
                        } else {
                            assumed_viewport_height()
                        };
                        if length_px(value) != Some(actual) {
                            return false;
                        }
                    }
                    "min-width" | "min-device-width" => {
                        if let Some(px) = length_px(value) {
                            if assumed_viewport_width() < px {
                                return false;
                            }
                        }
                    }
                    "max-width" | "max-device-width" => {
                        if let Some(px) = length_px(value) {
                            if assumed_viewport_width() > px {
                                return false;
                            }
                        }
                    }
                    "min-height" | "min-device-height" => {
                        if let Some(px) = length_px(value) {
                            if assumed_viewport_height() < px {
                                return false;
                            }
                        }
                    }
                    "max-height" | "max-device-height" => {
                        if let Some(px) = length_px(value) {
                            if assumed_viewport_height() > px {
                                return false;
                            }
                        }
                    }
                    // Resolution / HiDPI queries, compared against the real device pixel ratio.
                    "min-resolution"
                    | "-webkit-min-device-pixel-ratio"
                    | "min--moz-device-pixel-ratio" => {
                        if let Some(r) = resolution_dppx(value) {
                            if viewport_dpr() < r {
                                return false;
                            }
                        }
                    }
                    "max-resolution"
                    | "-webkit-max-device-pixel-ratio"
                    | "max--moz-device-pixel-ratio" => {
                        if let Some(r) = resolution_dppx(value) {
                            if viewport_dpr() > r {
                                return false;
                            }
                        }
                    }
                    "orientation" => {
                        let landscape = assumed_viewport_width() >= assumed_viewport_height();
                        if (value == "portrait" && landscape)
                            || (value == "landscape" && !landscape)
                        {
                            return false;
                        }
                    }
                    // The proprietary IE media feature is unsupported, including
                    // when it is an alternative to a standard forced-colors test.
                    "-ms-high-contrast" => return false,
                    "forced-colors" => {
                        let expected = if forced_colors_active() {
                            "active"
                        } else {
                            "none"
                        };
                        if value != expected {
                            return false;
                        }
                    }
                    "prefers-contrast" => {
                        let expected = match prefers_contrast() {
                            ContrastPreference::NoPreference => "no-preference",
                            ContrastPreference::More => "more",
                            ContrastPreference::Less => "less",
                            ContrastPreference::Custom => "custom",
                        };
                        if value != expected {
                            return false;
                        }
                    }
                    "prefers-reduced-motion" => {
                        let expected = if prefers_reduced_motion() {
                            "reduce"
                        } else {
                            "no-preference"
                        };
                        if value != expected {
                            return false;
                        }
                    }
                    "prefers-color-scheme" => {
                        let dark = color_scheme_dark();
                        if (value == "dark" && !dark) || (value == "light" && dark) {
                            return false;
                        }
                    }
                    // Unrecognized features (other prefers-*, hover, …): treat as matching.
                    _ => {}
                }
            } else if inner.trim() == "-ms-high-contrast" {
                return false;
            } else if inner.trim() == "forced-colors" {
                if !forced_colors_active() {
                    return false;
                }
            } else if inner.trim() == "prefers-contrast" {
                if prefers_contrast() == ContrastPreference::NoPreference {
                    return false;
                }
            } else if inner.trim() == "prefers-reduced-motion" {
                if !prefers_reduced_motion() {
                    return false;
                }
            } else if !matches!(
                inner.trim(),
                "color"
                    | "width"
                    | "height"
                    | "resolution"
                    | "hover"
                    | "any-hover"
                    | "pointer"
                    | "any-pointer"
                    | "orientation"
                    | "prefers-color-scheme"
            ) && viewport_range_matches(inner) != Some(true)
            {
                return false;
            }
            continue;
        }
        // Neither a recognized media type nor a parenthesized feature.
        return false;
    }
    true
}

/// Split off one comparison without treating the equals sign in <= or >= as a second operator.
pub(crate) fn split_comparison(input: &str) -> Option<(&str, &str, &str)> {
    let pos = input.find(['<', '>', '='])?;
    let (left, rest) = input.split_at(pos);
    let len = if rest.starts_with("<=") || rest.starts_with(">=") {
        2
    } else {
        1
    };
    Some((left.trim(), &rest[..len], rest[len..].trim()))
}

/// Recognize dimension comparisons in either order and bounded ranges such as
/// `400px < width <= 60em`. Leave unrelated features to the existing fallback.
fn viewport_range_matches(input: &str) -> Option<bool> {
    fn dimension(name: &str) -> Option<f32> {
        match name {
            "width" | "device-width" => Some(assumed_viewport_width()),
            "height" | "device-height" => Some(assumed_viewport_height()),
            _ => None,
        }
    }
    fn compare(left: f32, op: &str, right: f32) -> bool {
        match op {
            "<" => left < right,
            "<=" => left <= right,
            "=" => left == right,
            ">=" => left >= right,
            ">" => left > right,
            _ => false,
        }
    }
    let (left, op, right) = split_comparison(input)?;
    if let Some(value) = dimension(left) {
        return Some(length_px(right).is_some_and(|px| compare(value, op, px)));
    }
    if let Some((middle, second, end)) = split_comparison(right) {
        let value = dimension(middle)?;
        return Some(
            op != "="
                && op.as_bytes()[0] == second.as_bytes()[0]
                && length_px(left).is_some_and(|px| compare(px, op, value))
                && length_px(end).is_some_and(|px| compare(value, second, px)),
        );
    }
    let value = dimension(right)?;
    Some(length_px(left).is_some_and(|px| compare(px, op, value)))
}

/// Decide whether a rule with the given raw `@container` condition applies, evaluated against an
/// assumed container width ([`assumed_container_width()`]). Correct container sizing needs layout
/// (which runs after the cascade), so this is a pragmatic approximation that mirrors
/// [`media_applies`]: `min-width`/`max-width`/`inline-size`/`width` thresholds are compared
/// against the assumed width; multiple `and`-joined conditions must all pass. `None` (no
/// container) always applies, and unrecognized conditions are treated permissively (applied) so
/// container rules aren't dropped.
pub(crate) fn container_applies(container: Option<&str>) -> bool {
    let query = match container {
        None => return true,
        Some(q) => q.trim(),
    };
    if query.is_empty() {
        return true;
    }
    // Conditions joined by `and` must all match. We also tolerate a `(width > 400px)`-style
    // comparison form in addition to the `(min-width: 400px)` colon form.
    let lower = query.to_ascii_lowercase();
    for raw in lower.split(" and ") {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(inner) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
            if !container_feature_matches(inner.trim()) {
                return false;
            }
        }
        // Non-parenthesized tokens (a bare container name etc.) are ignored → permissive.
    }
    true
}

/// Evaluate a single `@container` feature condition (the text inside the parens) against
/// [`assumed_container_width()`]. Handles the colon form (`min-width: 400px`,
/// `max-inline-size: 600px`) and the range form (`width >= 400px`, `inline-size < 600px`).
/// Unrecognized features/forms → `true` (permissive).
pub(crate) fn container_feature_matches(inner: &str) -> bool {
    let w = assumed_container_width();
    // Colon form: `feature: value`.
    if let Some((feature, value)) = inner.split_once(':') {
        let feature = feature.trim();
        let value = value.trim();
        if let Some(px) = length_px(value) {
            return match feature {
                "min-width" | "min-inline-size" => w >= px,
                "max-width" | "max-inline-size" => w <= px,
                _ => true, // height/aspect/orientation/unknown → permissive
            };
        }
        return true;
    }
    // Range form: `feature OP value` where OP is one of >= <= > < =.
    for (op, less, oreq) in [
        (">=", false, true),
        ("<=", true, true),
        (">", false, false),
        ("<", true, false),
        ("=", false, false),
    ] {
        if let Some((feature, value)) = inner.split_once(op) {
            let feature = feature.trim();
            if !matches!(feature, "width" | "inline-size" | "height" | "block-size") {
                return true; // unknown feature → permissive
            }
            if matches!(feature, "height" | "block-size") {
                return true; // no assumed container height → permissive
            }
            if let Some(px) = length_px(value.trim()) {
                return match (less, oreq) {
                    (false, true) => w >= px,
                    (true, true) => w <= px,
                    (false, false) if op == "=" => (w - px).abs() < f32::EPSILON,
                    (false, false) => w > px,
                    (true, false) => w < px,
                };
            }
            return true;
        }
    }
    true // unrecognized form → permissive
}

/// Parse a media-query length to px. Supports `px`, `rem`/`em` (×16), bare numbers (px).
pub(crate) fn length_px(value: &str) -> Option<f32> {
    let v = value.trim().to_ascii_lowercase();
    if has_math_func(&v) && !v.contains('%') {
        return eval_length(&v, 16.);
    }
    if let Some(n) = v.strip_suffix("px") {
        n.trim().parse::<f32>().ok()
    } else if let Some(n) = v.strip_suffix("rem") {
        n.trim().parse::<f32>().ok().map(|x| x * 16.0)
    } else if let Some(n) = v.strip_suffix("em") {
        n.trim().parse::<f32>().ok().map(|x| x * 16.0)
    } else {
        v.parse::<f32>().ok()
    }
}

/// Parse a resolution value into dppx (dots per `px`, i.e. the device pixel ratio): `2dppx`/`2x`
/// → 2, `192dpi` → 2 (96dpi = 1dppx), `96dpcm`→…, or a bare number (the `-webkit-*-device-pixel-ratio`
/// form) → that number.
pub(crate) fn resolution_dppx(value: &str) -> Option<f32> {
    let v = value.trim().to_ascii_lowercase();
    if let Some(n) = v.strip_suffix("dppx").or_else(|| v.strip_suffix('x')) {
        n.trim().parse::<f32>().ok()
    } else if let Some(n) = v.strip_suffix("dpi") {
        n.trim().parse::<f32>().ok().map(|x| x / 96.0)
    } else if let Some(n) = v.strip_suffix("dpcm") {
        n.trim().parse::<f32>().ok().map(|x| x / 96.0 * 2.54)
    } else {
        v.parse::<f32>().ok()
    }
}

/// Block-level-by-default tags (mirrors the layout UA list).
pub(crate) fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "html"
            | "body"
            | "div"
            | "p"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "aside"
            | "ul"
            | "ol"
            | "li"
            | "blockquote"
            | "pre"
            | "table"
            | "tr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "form"
            | "fieldset"
            | "figure"
            | "figcaption"
            | "address"
            | "hr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_media_conditions_use_the_same_breakpoints_as_spaces() {
        let saved = viewport_metrics();
        let query = "only screen\nand (min-width : 300px)\r\nand\t(max-width : 750px)";
        for width in [299., 300., 750., 751., 1280.] {
            set_viewport_metrics(width, 800., 1.);
            assert_eq!(media_applies(Some(query)), (300.0..=750.0).contains(&width));
            assert!(media_applies(Some(
                "print, screen\x0cand\t(min-height: 800px)"
            )));
        }
        set_viewport_metrics(saved.0, saved.1, saved.2);
    }

    #[test]
    fn compact_media_conjunctions_keep_mobile_rules_off_desktop() {
        let saved = viewport_metrics();
        let query = "(max-width:599.98px)and (orientation:portrait),(max-width:959.98px)AND (orientation:landscape)";
        for (w, h, expected) in [
            (1280., 800., false),
            (800., 600., true),
            (700., 900., false),
            (390., 800., true),
        ] {
            set_viewport_metrics(w, h, 1.);
            assert_eq!(media_applies(Some(query)), expected);
        }
        set_viewport_metrics(saved.0, saved.1, saved.2);
    }

    #[test]
    fn viewport_ranges_follow_resize() {
        let saved = viewport_metrics();
        let doc = html::parse("<button>Menu</button>");
        let sheet = css::parse(
            "button { display:block } @media (width >= 800px) { button { display:none } }",
        );
        for width in [390., 799., 800., 1120., 390.] {
            set_viewport_metrics(width, 600., 1.);
            let styles = cascade(&doc, std::slice::from_ref(&sheet));
            let button = styles.iter().find(|(id,_)| matches!(&doc.get(**id).data, dom::NodeData::Element(e) if e.tag == "button")).unwrap().1;
            assert_eq!(button.display_none, width >= 800.);
            assert_eq!(media_applies(Some("(50em < width)")), width > 800.);
            assert_eq!(
                media_applies(Some("(390px <= width < 800px)")),
                width < 800.
            );
            assert_eq!(
                media_applies(Some("(1120px >= width > 799px)")),
                width >= 800.
            );
            assert!(media_applies(Some("(height=600px)")));
            assert!(!media_applies(Some("(height>600px)")));
            assert!(!media_applies(Some("(400px < height > 500px)")));
        }
        set_viewport_metrics(saved.0, saved.1, saved.2);
    }

    #[test]
    fn legacy_device_features_follow_css_screen_dimensions() {
        let saved = viewport_metrics();
        set_viewport_metrics(1280., 800., 2.);
        let mobile = "only screen and (min-device-width: 300px) and (max-device-width: 750px)";
        assert!(!media_applies(Some(mobile)));
        assert!(media_applies(Some(
            "(device-width:1280px) and (device-height:800px)"
        )));
        assert!(!media_applies(Some("(device-width:2560px)")));
        assert!(!media_applies(Some("(max-device-height:799px)")));
        assert!(!media_applies(Some("(min-device-height:801px)")));
        assert!(media_applies(Some("(700px < device-height <= 800px)")));
        assert!(!media_applies(Some("(device-width < 1000px)")));
        set_viewport_metrics(750., 600., 1.);
        assert!(media_applies(Some(mobile)));
        set_viewport_metrics(saved.0, saved.1, saved.2);
    }
}
