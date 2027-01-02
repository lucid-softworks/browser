//! Property-specific validation shared by CSS.supports and declaration writes.
use super::{calc, shorthand, syntax::*, tables::*};
pub(super) fn known(name: &str) -> bool {
    name.starts_with("--") || KNOWN_PROPERTIES.binary_search(&name).is_ok()
}
fn one(list: &str, s: &str) -> bool {
    list.split_ascii_whitespace().any(|v| v == s)
}
fn groups(v: &str, groups: &[&str]) -> bool {
    let mut seen = 0u32;
    v.split_whitespace().all(|t| {
        let Some(i) = groups.iter().position(|g| one(g, t)) else {
            return false;
        };
        let old = seen;
        seen |= 1 << i;
        old != seen
    })
}
fn length(v: &str, neg: bool, unitless: bool) -> bool {
    if function(v, "calc") {
        return calc::valid(v);
    }
    numeric(v).is_some_and(|(n, u)| {
        (neg || n >= 0.) && (u == "%" || calc::unit(u) || u.is_empty() && (unitless || n == 0.))
    })
}
fn dimension(v: &str) -> bool {
    function(v, "calc")
        || numeric(v).is_some_and(|(n, u)| {
            n >= 0.
                && (one("px em rem ex ch vw vh vmin vmax cm mm in pt pc q % fr", u)
                    || n == 0. && u.is_empty())
        })
}
pub(super) fn color(v: &str) -> bool {
    if let Some(pair) = css::light_dark_arguments(v) {
        return pair.iter().all(|v| plain_color(v.trim()));
    }
    plain_color(v)
}
fn plain_color(v: &str) -> bool {
    (v.starts_with("color-mix(") && style::serialize_color_mix(v).is_some())
        || style::named_color(v).is_some()
        || matches!(v, "transparent" | "currentcolor" | "inherit")
        || v.strip_prefix('#').is_some_and(|x| {
            matches!(x.len(), 3 | 4 | 6 | 8) && x.bytes().all(|b| b.is_ascii_hexdigit())
        })
        || v.split_once('(').is_some_and(|(f, _)| {
            if f.trim_end().eq_ignore_ascii_case("lab") {
                return style::serialize_absolute_color(v).is_some();
            }
            one("rgb rgba hsl hsla hwb lch oklab oklch color", f.trim_end())
        })
}
fn align(name: &str, v: &str) -> bool {
    let content = name.ends_with("content");
    let justify = name.starts_with("justify");
    if matches!(v, "normal" | "stretch")
        || !content && v == "auto"
        || content
            && one(
                "space-between space-around space-evenly flow-start flow-end",
                v,
            )
    {
        return true;
    }
    if matches!(v, "baseline" | "first baseline" | "last baseline") {
        return !content || !justify;
    }
    let pos = match v.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["safe" | "unsafe", pos] => *pos,
        _ => v,
    };
    one("start end center flex-start flex-end", pos)
        || !content && one("self-start self-end", pos)
        || justify && one("left right", pos)
}
fn fit(v: &str) -> bool {
    if v == "none" {
        return true;
    }
    let mut it = v.split_whitespace();
    if !matches!(it.next(), Some("grow" | "shrink")) {
        return false;
    }
    let mut next = it.next();
    if matches!(next, Some("consistent" | "per-line")) {
        next = it.next()
    }
    (next.is_none_or(|s| {
        s == "per-line-all"
            || s.strip_suffix('%')
                .and_then(number)
                .is_some_and(|v| v >= 0.)
    })) && it.next().is_none()
}
fn will_change(value: &str) -> bool {
    let parts = split(value, |c| c == ',');
    parts.iter().all(|feature| {
        style::custom_ident(feature).is_some_and(|ident| {
            match ident.to_ascii_lowercase().as_str() {
                "auto" => parts.len() == 1,
                "will-change" | "none" | "all" => false,
                _ => true,
            }
        })
    })
}

pub(super) fn valid(name: &str, value: &str) -> bool {
    let lower = css::strip_comments(value).trim().to_ascii_lowercase();
    let v = lower.as_str();
    if v.is_empty() {
        return false;
    }
    if name == "content"
        && !wide(v)
        && !v.contains("var(")
        && !v.contains("env(")
        && !v.contains("if(")
    {
        return super::normalize::content::serialize(value).is_some();
    }
    if name.starts_with("--") || wide(v) || substitutions(v) {
        return true;
    }
    if v.contains("calc-size(") {
        return super::normalize::size::serialize(name, v).is_some();
    }
    if matches!(name, "filter" | "backdrop-filter") {
        return style::serialize_filter(value).is_some();
    }
    if name == "cursor" {
        return style::serialize_cursor(value).is_some();
    }
    if super::image_set::handles(name, v) {
        return super::image_set::serialize(name, value).is_some();
    }
    if name == "font-size-adjust" {
        return super::normalize::font_size_adjust(v).is_some();
    }
    if name == "font-family" {
        return style::serialize_font_family(value).is_some();
    }
    if name.starts_with("scroll-padding") {
        return style::scroll_padding::expand(name, v, None).is_some();
    }
    if name == "will-change" {
        return will_change(v);
    }
    if name == "grid-lanes" {
        return style::expand_lanes(value).is_some();
    }
    if matches!(name, "grid" | "grid-template") {
        return style::expand_grid(name, value).is_some();
    }
    if matches!(name, "grid-area" | "grid-row" | "grid-column") {
        return shorthand::grid::expand(name, value).is_some();
    }
    if matches!(
        name,
        "grid-row-start" | "grid-column-start" | "grid-column-end" | "grid-row-end"
    ) {
        return shorthand::grid::line(value.trim()).is_some();
    }
    if name == "font" {
        return one("caption icon menu message-box small-caption status-bar", v)
            || style::parse_font_shorthand(value).is_some();
    }
    if name == "clip-path" {
        return super::normalize::clip_path::serialize(value).is_some();
    }
    if name == "background-image" && v.contains("-gradient(") {
        return style::serialize_gradient(value).is_some();
    }
    if name.starts_with("corner-") && name.ends_with("-shape") {
        let tokens = words(v);
        return (1..=shorthand(name).len().max(1)).contains(&tokens.len())
            && tokens.iter().all(|s| shorthand::corner_shape(s).is_some());
    }
    let svg = svg_values(name);
    if !svg.is_empty() {
        return svg.contains(&v);
    }
    // At parse time sibling-index() has a known integer type. Its actual
    // value is resolved against the element during cascade.
    let typed;
    let v = if (name == "scale" || calc::has_exponential(v) || calc::has_inverse_trig(v))
        && v.contains("sibling-index()")
    {
        typed = v.replace("sibling-index()", "1");
        typed.as_str()
    } else {
        v
    };
    if v.contains("min(") || v.contains("max(") || calc::has_inverse_trig(v) {
        let metrics = calc::Metrics::default();
        let angle = |s: &str| metrics.dimension("rotate", s, None).is_some();
        match name {
            "transition-delay" => {
                return split(v, |c| c == ',')
                    .iter()
                    .all(|s| metrics.dimension(name, s, None).is_some())
            }
            "rotate" => {
                return match words(v).as_slice() {
                    [a] | ["x" | "y" | "z", a] | [a, "x" | "y" | "z"] => angle(a),
                    [x, y, z, a] => {
                        [x, y, z].iter().all(|s| calc::number(s).is_some()) && angle(a)
                            || [y, z, a].iter().all(|s| calc::number(s).is_some()) && angle(x)
                    }
                    _ => false,
                }
            }
            "transform" => {
                return words(v).iter().all(|part| {
                    let Some((func, arg)) = part.split_once('(') else {
                        return false;
                    };
                    if !matches!(func, "rotate" | "rotatex" | "rotatey" | "rotatez") {
                        return true;
                    }
                    arg.strip_suffix(')')
                        .is_some_and(|s| angle(s) || number(s) == Some(0.))
                })
            }
            _ => {}
        }
    }
    if COLOR_LONGHANDS.contains(&name) {
        return (name == "outline-color" && v == "invert") || color(v);
    }
    if v.contains("progress(") {
        match name {
            "opacity" | "scale" | "order" | "column-count" | "flex-grow" | "flex-shrink" => {
                return calc::number(v).is_some()
            }
            "letter-spacing" => return calc::Metrics::default().length(v, None).is_some(),
            _ => {}
        }
    }
    if OPACITY_VALUED.contains(&name) {
        return number(v.strip_suffix('%').unwrap_or(v)).is_some()
            || v.starts_with("calc(") && calc::number(v).is_some();
    }
    if name == "scale" {
        return calc::scale(v, None).is_some();
    }
    if (calc::has_step_or_sign(v) || v.contains("clamp("))
        && (NONNEG_LENGTH_LONGHANDS.contains(&name)
            || matches!(
                name,
                "margin-left" | "margin-right" | "margin-top" | "margin-bottom" | "flex-basis"
            ))
    {
        // Sizes can wrap the math in `fit-content()`.
        let sizing = matches!(name, "width" | "height" | "inline-size" | "block-size")
            || name.starts_with("min-")
            || name.starts_with("max-");
        let math = v
            .strip_prefix("fit-content(")
            .and_then(|s| s.strip_suffix(')'))
            .filter(|_| sizing)
            .unwrap_or(v);
        // Only the dimension matters here. Layout supplies the actual percentage basis.
        // Border, outline and column widths take no percentages.
        let length_only = name.starts_with("border-")
            || matches!(name, "outline-width" | "column-rule-width" | "column-width");
        return calc::Metrics {
            fs: 16.,
            rfs: 16.,
            ..Default::default()
        }
        .length(math, (!length_only).then_some(1.))
        .is_some();
    }
    if NONNEG_LENGTH_LONGHANDS.contains(&name) {
        return one("auto min-content max-content fit-content", v)
            || function(v, "fit-content")
            || dimension(v)
            || !matches!(name, "inline-size" | "block-size") && one("none thin medium thick", v);
    }
    match name {
        "-webkit-box-orient" => {
            matches!(v, "horizontal" | "vertical" | "inline-axis" | "block-axis")
        }
        "line-clamp" | "-webkit-line-clamp" => style::line_clamp::expand(name, value).is_some(),
        "max-lines" | "continue" | "block-ellipsis" => {
            style::line_clamp::longhand(name, value).is_some()
        }
        "align-self" | "align-content" | "justify-self" | "justify-content" => align(name, v),
        "flex-basis" => one("auto content fit-content min-content max-content", v) || dimension(v),
        "fit-tolerance" => matches!(v, "normal" | "infinite") || length(v, false, false),
        "grid-auto-rows" | "grid-auto-columns" => {
            style::serialize_grid_auto_tracks(v, None).is_some()
        }
        "grid-auto-flow" => style::serialize_grid_auto_flow(v).is_some(),
        "grid-template-areas" => style::serialize_grid_areas(value).is_some(),
        "grid-template-columns" | "grid-template-rows" => {
            style::serialize_grid_template_tracks(value, None).is_some()
        }
        "grid-lanes-direction" => style::parse_grid_lanes_direction(v).is_some(),
        "grid-lanes-pack" => matches!(v, "normal" | "dense"),
        "place-content" => style::parse_place_content(v).is_some(),
        "flex" => shorthand::flex(v).is_some(),
        "box-shadow" => style::serialize_box_shadow(value).is_some(),
        "position-area" => style::position_area(v, false).is_some(),
        "position-anchor" => v == "auto" || super::selector::dashed_ident(v),
        "anchor-name" | "position-try-fallbacks" => {
            v == "none"
                || v.split(',')
                    .all(|name| super::selector::dashed_ident(name.trim()))
        }
        "flex-grow" | "flex-shrink" => {
            function(v, "calc") || !v.starts_with('-') && number(v).is_some()
        }
        "transition-behavior" => v
            .split(',')
            .all(|s| matches!(s.trim(), "normal" | "allow-discrete")),
        "transition-property" => super::normalize::transition_property(value).is_some(),
        "direction" => one("ltr rtl", v),
        "unicode-bidi" => one("normal embed isolate bidi-override isolate-override plaintext", v),
        "writing-mode" => one("horizontal-tb vertical-rl vertical-lr sideways-rl sideways-lr lr lr-tb rl rl-tb tb tb-rl", v),
        "text-orientation" | "-webkit-text-orientation" => one("mixed upright sideways sideways-right", v),
        "text-combine-upright" => style::TextCombineUpright::parse(v).is_some(),
        "flex-direction" => one("row row-reverse column column-reverse", v),
        "flex-wrap" => one("nowrap wrap wrap-reverse", v),
        "flex-flow" => groups(
            v,
            &[
                "row row-reverse column column-reverse",
                "nowrap wrap wrap-reverse",
            ],
        ),
        "hyphens" => one("none manual auto", v),
        "line-break" => one("auto loose normal strict anywhere", v),
        "overflow" | "overflow-inline" | "overflow-block" | "overflow-x" | "overflow-y" => {
            let mut words = v.split_ascii_whitespace();
            let allowed = |word| one("visible hidden scroll auto clip", word);
            words.next().is_some_and(allowed)
                && words
                    .next()
                    .is_none_or(|w| name == "overflow" && allowed(w))
                && words.next().is_none()
        }
        _ if style::overflow::initial(name).is_some() => {
            style::overflow::value(name, value, None).is_some()
        }
        "overflow-wrap" | "word-wrap" => one("normal break-word anywhere", v),
        "text-align" | "text-align-all" | "text-align-last" => {
            one("start end left right center justify match-parent", v)
                || name == "text-align" && v == "justify-all"
                || name == "text-align-last" && v == "auto"
        }
        "text-group-align" => one("none start end left right center", v),
        "text-justify" => one("auto none inter-word inter-character distribute", v),
        "word-break" => one("normal break-all keep-all break-word auto-phrase manual", v),
        "text-wrap-mode" => one("wrap nowrap", v),
        "text-wrap-style" => one("auto balance stable pretty", v),
        "white-space-collapse" => one(
            "collapse preserve preserve-breaks preserve-spaces break-spaces",
            v,
        ),
        "hyphenate-character" => v == "auto" || quoted(v).is_some_and(|q| q.len() + 2 == v.len()),
        "hyphenate-limit-chars" => {
            let w = words(v);
            (1..=3).contains(&w.len())
                && w.iter().all(|s| {
                    *s == "auto" || s.bytes().all(|b| b.is_ascii_digit()) || function(s, "calc")
                })
        }
        "letter-spacing" | "word-spacing" => {
            v == "normal" || function(v, "calc") || length(v, true, false)
        }
        "tab-size" => {
            !v.contains('%')
                && (function(v, "calc") || !v.starts_with('-') && length(v, false, true))
        }
        "text-indent" => {
            let a = words(v);
            ["hanging", "each-line"]
                .iter()
                .all(|k| a.iter().filter(|t| *t == k).count() <= 1)
                && a.iter()
                    .filter(|&&t| t != "hanging" && t != "each-line")
                    .count()
                    == 1
                && a.iter()
                    .any(|t| function(t, "calc") || length(t, true, false))
        }
        "text-autospace" => {
            one("normal auto no-autospace", v)
                || groups(
                    v,
                    &[
                        "ideograph-alpha",
                        "ideograph-numeric",
                        "punctuation",
                        "insert replace",
                    ],
                )
        }
        "text-transform" => {
            one("none math-auto", v)
                || groups(
                    v,
                    &[
                        "capitalize uppercase lowercase",
                        "full-width",
                        "full-size-kana",
                    ],
                )
        }
        "text-wrap" => groups(v, &["wrap nowrap", "auto balance stable pretty"]),
        "hanging-punctuation" => {
            v == "none" || groups(v, &["first", "last", "force-end allow-end"])
        }
        "text-fit" => fit(v),
        "text-spacing-trim" => one(
            "normal auto space-all trim-both trim-all trim-start space-first",
            v,
        ),
        "text-spacing" => {
            matches!(v, "auto" | "none")
                || matches!(
                    v,
                    "normal normal" | "normal no-autospace" | "no-autospace normal"
                )
                || groups(v, &["normal trim-start space-all", "no-autospace"])
                || matches!(
                    v,
                    "trim-start normal"
                        | "normal trim-start"
                        | "normal space-all"
                        | "space-all normal"
                )
        }
        "word-space-transform" => {
            v == "none"
                || v != "auto-phrase" && groups(v, &["space ideographic-space", "auto-phrase"])
        }
        "white-space" => {
            one("normal pre pre-wrap pre-line", v)
                || groups(
                    v,
                    &[
                        "collapse preserve preserve-breaks break-spaces",
                        "wrap nowrap",
                    ],
                )
        }
        "overlay" => one("none auto", v),
        "contain-intrinsic-size" => shorthand::intrinsic(v)
            .is_some_and(|pair| pair.iter().all(|s| valid("contain-intrinsic-width", s))),
        "contain-intrinsic-width"
        | "contain-intrinsic-height"
        | "contain-intrinsic-inline-size"
        | "contain-intrinsic-block-size" => {
            let w = words(v);
            match w.as_slice() {
                [t] | ["auto", t] => *t == "none" || !t.contains('%') && length(t, false, false),
                _ => false,
            }
        }
        "x" | "y" | "cx" | "cy" => length(v, true, false),
        "r" | "rx" | "ry" => name != "r" && v == "auto" || length(v, false, false),
        "stroke-width" | "stroke-dashoffset" => length(v, name == "stroke-dashoffset", true),
        "stroke-dasharray" => {
            let items = dash(v);
            v == "none" || !items.is_empty() && items.iter().all(|s| length(s, false, true))
        }
        "z-index" | "order" => {
            let digits = v.strip_prefix(['+', '-']).unwrap_or(v);
            name == "z-index" && (v == "auto" || v.contains('(') && calc::number(v).is_some())
                || !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())
        }
        "fill" | "stroke" => {
            one("none context-fill context-stroke", v)
                || color(v)
                || v.strip_prefix("url(")
                    .and_then(|s| s.split_once(')'))
                    .is_some_and(|(_, tail)| {
                        matches!(tail.trim(), "" | "none") || color(tail.trim())
                    })
        }
        "stroke-miterlimit" => !v.starts_with('-') && number(v).is_some(),
        "marker-start" | "marker-mid" | "marker-end" | "marker" => {
            v == "none" || function(v, "url")
        }
        "paint-order" => v == "normal" || groups(v, &["fill", "stroke", "markers"]),
        "text-anchor" => one("start middle end", v),
        "text-decoration-style" => one("solid double dotted dashed wavy", v),
        "text-decoration-line" => style::text_decoration_line(v).is_some(),
        "display" => style::display_value(v).is_some(),
        "shape-margin" => dimension(v),
        "mask" => shorthand::mask::expand(v).is_some(),
        "background" => shorthand::background::expand(value).is_some(),
        "shape-inside" | "shape-subtract" => {
            v == "auto"
                || words(v).iter().all(|s| {
                    s.ends_with(')')
                        && s.split_once('(')
                            .is_some_and(|(n, _)| one("circle ellipse polygon url", n))
                })
        }
        _ => true,
    }
}
