//! CSS animations with explicit start and end frames.
use crate::{apply_declaration, sheet_applies, ComputedStyle};
use std::{collections::HashMap, time::Instant};

#[derive(Default)]
pub struct Animations {
    starts: HashMap<dom::NodeId, (String, Instant)>,
    running: bool,
}

pub(crate) fn seconds(value: &str) -> Option<f32> {
    let n = if let Some(ms) = value.strip_suffix("ms") {
        ms.parse::<f32>().ok()? / 1000.
    } else {
        value.strip_suffix('s')?.parse().ok()?
    };
    n.is_finite().then_some(n)
}

/// Fill in unspecified stop positions evenly between the surrounding
/// explicit positions, preserving hard stops with equal input progress.
fn piecewise(x: f32, body: &str) -> Option<f32> {
    let mut stops = Vec::new();
    let mut previous = f32::NEG_INFINITY;
    for stop in body.split(',') {
        let mut fields = stop.split_whitespace();
        let y = fields.next()?.parse::<f32>().ok()?;
        let start = stops.len();
        for field in fields {
            let position = field.strip_suffix('%')?.parse::<f32>().ok()? / 100.;
            previous = position.max(previous);
            stops.push((Some(previous), y));
        }
        if start == stops.len() {
            if start == 0 {
                previous = 0.;
            }
            stops.push(((start == 0).then_some(0.), y));
        }
    }
    if stops.len() < 2 {
        return None;
    }
    stops.last_mut()?.0.get_or_insert(previous.max(1.));
    let mut start = 0;
    for end in 1..stops.len() {
        if let Some(right) = stops[end].0 {
            let left = stops[start].0?;
            for (i, stop) in stops[start + 1..end].iter_mut().enumerate() {
                stop.0 = Some(left + (right - left) * (i + 1) as f32 / (end - start) as f32);
            }
            start = end;
        }
    }
    let next = stops
        .partition_point(|(pos, _)| pos.is_some_and(|p| p <= x))
        .clamp(1, stops.len() - 1);
    let (a, ya) = stops[next - 1];
    let (b, yb) = stops[next];
    let (a, b) = (a?, b?);
    Some(if a == b {
        if x < b {
            ya
        } else {
            yb
        }
    } else {
        ya + (yb - ya) * (x - a) / (b - a)
    })
}

fn steps(x: f32, body: &str) -> Option<f32> {
    let (count, position) = body.split_once(',').unwrap_or((body, "end"));
    let n = count.trim().parse::<u32>().ok()? as f32;
    let (start, jumps) = match position.trim() {
        "start" | "jump-start" => (1., n),
        "end" | "jump-end" => (0., n),
        "jump-none" => (0., n - 1.),
        "jump-both" => (1., n + 1.),
        _ => return None,
    };
    (n > 0. && jumps > 0.).then(|| (((x * n).floor() + start) / jumps).clamp(0., 1.))
}

pub fn ease(x: f32, name: &str) -> f32 {
    let args = |prefix: &str| name.strip_prefix(prefix)?.strip_suffix(')');
    let (x1, y1, x2, y2) = match name {
        "linear" => return x,
        "step-start" => return 1.,
        "step-end" => return f32::from(x >= 1.),
        _ if name.starts_with("steps(") => {
            return args("steps(").and_then(|s| steps(x, s)).unwrap_or(x)
        }
        _ if name.starts_with("linear(") => {
            return args("linear(").and_then(|s| piecewise(x, s)).unwrap_or(x)
        }
        _ if name.starts_with("cubic-bezier(") => {
            let values = args("cubic-bezier(")
                .unwrap_or_default()
                .split(',')
                .map(|s| s.trim().parse::<f32>())
                .collect::<Result<Vec<_>, _>>();
            match values.as_deref() {
                Ok(&[a, b, c, d]) if (0.0..=1.0).contains(&a) && (0.0..=1.0).contains(&c) => {
                    (a, b, c, d)
                }
                _ => return x,
            }
        }
        "ease-in-out" => (0.42, 0., 0.58, 1.),
        "ease-in" => (0.42, 0., 1., 1.),
        "ease-out" => (0., 0., 0.58, 1.),
        _ => (0.25, 0.1, 0.25, 1.),
    };
    if x == 0. || x == 1. {
        return x;
    }
    let cubic = |a: f32, b: f32, t: f32| 3. * (1. - t) * t * ((1. - t) * a + t * b) + t * t * t;
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..16 {
        let t = (lo + hi) * 0.5;
        let sample = cubic(x1, x2, t);
        if sample == x {
            return cubic(y1, y2, t);
        }
        if sample < x {
            lo = t;
        } else {
            hi = t;
        }
    }
    cubic(y1, y2, (lo + hi) * 0.5)
}

/// A length-percentage remains unresolved until layout knows its reference box.
fn mix_length(a: &str, b: &str, t: f32, font_size: f32) -> Option<String> {
    let metrics = crate::math::Metrics::current(font_size);
    let length = |s: &str| {
        if let Some(p) = s.strip_suffix('%') {
            Some((0., p.parse::<f32>().ok()?))
        } else {
            Some((metrics.length(s, None)?, 0.))
        }
    };
    let ((x, p), (y, q)) = (length(a)?, length(b)?);
    let (px, pct) = (x + (y - x) * t, p + (q - p) * t);
    Some(if pct == 0. {
        format!("{px}px")
    } else if px == 0. {
        format!("{pct}%")
    } else {
        format!("calc({pct}% + {px}px)")
    })
}

/// Interpolate compatible numeric arguments, retaining units and whole turns.
fn numeric_pair(a: &str, b: &str, t: f32) -> Option<String> {
    let split = |v: &str| {
        v.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
            .len()
    };
    let (x, u) = a.split_at(split(a));
    let (y, v) = b.split_at(split(b));
    let (x, y) = (x.parse::<f32>().ok()?, y.parse::<f32>().ok()?);
    (u == v).then(|| format!("{}{u}", x + (y - x) * t))
}

fn mix_functions(a: &str, b: &str, t: f32) -> Option<String> {
    let (left, right) = (crate::transform_functions(a), crate::transform_functions(b));
    if left.len() != right.len() || left.is_empty() {
        return None;
    }
    let mut result = Vec::new();
    for ((f, x), (g, y)) in left.into_iter().zip(right) {
        if f != g || f.starts_with("matrix") {
            return None;
        }
        let (x, y) = (crate::split_top_commas(&x), crate::split_top_commas(&y));
        if x.len() != y.len() {
            return None;
        }
        let args = x
            .iter()
            .zip(y)
            .map(|(a, b)| numeric_pair(a.trim(), b.trim(), t))
            .collect::<Option<Vec<_>>>()?;
        result.push(format!("{f}({})", args.join(", ")));
    }
    Some(result.join(" "))
}

/// Discrete properties switch endpoints at the midpoint of eased progress.
pub fn discrete_animation_property(prop: &str, a: &str, b: &str) -> bool {
    if prop == "line-height" {
        let kind = |v: &str| {
            if matches!(v, "normal" | "initial") {
                0
            } else if v.parse::<f32>().is_ok() {
                1
            } else {
                2
            }
        };
        return kind(a) != kind(b);
    }
    if prop == "visibility" {
        return a != "visible" && b != "visible";
    }
    matches!(
        prop,
        "clear"
            | "float"
            | "border-collapse"
            | "empty-cells"
            | "table-layout"
            | "border-top-style"
            | "border-right-style"
            | "border-bottom-style"
            | "border-left-style"
    )
}

/// Interpolate CSS values shared by keyframe samples and Web Animations seeks.
pub fn interpolate_css(prop: &str, a: &str, b: &str, t: f32, font_size: f32) -> Option<String> {
    match prop {
        _ if discrete_animation_property(prop, a, b) => {
            Some(if t < 0.5 { a } else { b }.to_owned())
        }
        "line-height" => {
            if matches!(a, "normal" | "initial") {
                return Some("normal".into());
            }
            // Unitless ratios inherit differently from resolved lengths.
            if let (Ok(x), Ok(y)) = (a.parse::<f32>(), b.parse::<f32>()) {
                return Some((x + (y - x) * t).max(0.).to_string());
            }
            let x = crate::parse_line_height(a, font_size)?;
            let y = crate::parse_line_height(b, font_size)?;
            Some(crate::computed_style::px((x + (y - x) * t).max(0.)))
        }
        "transform" => {
            if let Some(value) = mix_functions(a, b, t) {
                return Some(value);
            }
            let matrix = |s: &str| {
                if s == "none" {
                    Some((crate::IDENTITY, [0.; 4]))
                } else {
                    crate::parse_transform(s, font_size)
                }
            };
            let ((m, p), (n, q)) = (matrix(a)?, matrix(b)?);
            // Axis-aligned translation and scale decompose independently.
            if [m[1], m[2], n[1], n[2]].iter().any(|v| *v != 0.) || p != [0.; 4] || q != [0.; 4] {
                return None;
            }
            let args = (0..6)
                .map(|i| (m[i] + (n[i] - m[i]) * t).to_string())
                .collect::<Vec<_>>();
            Some(format!("matrix({})", args.join(", ")))
        }
        "filter" | "backdrop-filter" => mix_functions(a, b, t),
        "color" | "background-color" | "border-color" => {
            let space = if [a, b]
                .iter()
                .all(|v| !v.contains('(') || v.starts_with("rgb") || v.starts_with("hsl"))
            {
                "srgb"
            } else {
                "oklab"
            };
            Some(format!(
                "color-mix(in {space}, {a}, {b} {}%)",
                t.clamp(0., 1.) * 100.
            ))
        }
        "z-index" | "order" => {
            let (x, y) = (a.parse::<f32>().ok()?, b.parse::<f32>().ok()?);
            Some((x + (y - x) * t + 0.5).floor().to_string())
        }
        "visibility" => Some(
            if t <= 0. {
                a
            } else if t >= 1. {
                b
            } else {
                "visible"
            }
            .to_owned(),
        ),
        "opacity" | "font-weight" | "scale" | "rotate" | "translate" | "transform-origin" => {
            let (x, y) = (
                crate::tokenize_paren_aware(a),
                crate::tokenize_paren_aware(b),
            );
            if x.len() != y.len() {
                return None;
            }
            Some(
                x.iter()
                    .zip(y)
                    .map(|(a, b)| {
                        numeric_pair(a, &b, t).or_else(|| mix_length(a, &b, t, font_size))
                    })
                    .collect::<Option<Vec<_>>>()?
                    .join(" "),
            )
        }
        "width" | "height" | "letter-spacing" | "word-spacing" | "top" | "right" | "bottom"
        | "left" => mix_length(a, b, t, font_size),
        _ if prop.starts_with("margin-")
            || prop.starts_with("padding-")
            || prop.starts_with("border-") && prop.ends_with("-width") =>
        {
            mix_length(a, b, t, font_size)
        }
        _ => None,
    }
}

fn iterations(style: &ComputedStyle) -> f32 {
    match style
        .extra_properties
        .get("animation-iteration-count")
        .map(String::as_str)
    {
        Some("infinite") => f32::INFINITY,
        Some(n) => n.parse::<f32>().ok().filter(|v| *v >= 0.).unwrap_or(1.),
        None => 1.,
    }
}

fn progress(style: &ComputedStyle, time: f32) -> Option<f32> {
    let prop = |key: &str| style.extra_properties.get(key).map_or("", String::as_str);
    let elapsed = time - seconds(prop("animation-delay")).unwrap_or(0.);
    let duration = seconds(prop("animation-duration")).unwrap_or(0.).max(0.);
    let fill = prop("animation-fill-mode");
    let count = iterations(style);
    let end = if duration == 0. { 0. } else { duration * count };
    if elapsed < 0. && !matches!(fill, "backwards" | "both")
        || elapsed >= end && !matches!(fill, "forwards" | "both")
    {
        return None;
    }
    let overall = if elapsed < 0. {
        0.
    } else if elapsed >= end {
        count
    } else {
        elapsed / duration
    };
    // An integer active end belongs to the preceding iteration's last frame.
    let fraction = if elapsed >= end && count > 0. && overall.fract() == 0. {
        1.
    } else {
        overall.fract()
    };
    Some(directed_progress(style, fraction, overall - fraction))
}

fn directed_progress(style: &ComputedStyle, fraction: f32, iteration: f32) -> f32 {
    let prop = |key: &str| style.extra_properties.get(key).map_or("", String::as_str);
    let direction = prop("animation-direction");
    let reverse = matches!(direction, "reverse" | "alternate-reverse")
        ^ (direction.starts_with("alternate") && iteration % 2. == 1.);
    ease(
        if reverse { 1. - fraction } else { fraction },
        prop("animation-timing-function"),
    )
}

fn endpoints(frames: &[css::Rule]) -> Option<(&css::Rule, &css::Rule)> {
    let [from, to] = frames else { return None };
    (from
        .selectors
        .iter()
        .any(|s| matches!(s.as_str(), "from" | "0%"))
        && to
            .selectors
            .iter()
            .any(|s| matches!(s.as_str(), "to" | "100%")))
    .then_some((from, to))
}

impl ComputedStyle {
    /// Unlike resolved CSSOM values, animation endpoints retain unitless ratios.
    pub fn animation_line_height(&self) -> String {
        self.line_height_ratio
            .map_or_else(|| self.get_property("line-height"), |v| v.to_string())
    }
}

/// Resolve inherited and omitted endpoints against the unanimated cascade.
pub(crate) fn initial_line_height(
    style: &ComputedStyle,
    parent: &ComputedStyle,
    frames: &[css::Rule],
) -> Option<String> {
    let progress = progress(style, 0.)?;
    let endpoint = |which: &str, offset: &str| {
        frames
            .iter()
            .rev()
            .find(|r| r.selectors.iter().any(|s| s == which || s == offset))
            .and_then(|rule| {
                rule.declarations
                    .iter()
                    .rev()
                    .find(|(k, _)| k == "line-height")
            })
            .map(|(_, v)| v.as_str())
    };
    let (a, b) = (endpoint("from", "0%"), endpoint("to", "100%"));
    if a.is_none() && b.is_none() {
        return None;
    }
    let resolve = |s: Option<&str>| match s {
        None => style.animation_line_height(),
        Some("inherit" | "unset") => parent.animation_line_height(),
        Some("initial") => "normal".into(),
        Some(v) => v.to_owned(),
    };
    interpolate_css(
        "line-height",
        &resolve(a),
        &resolve(b),
        progress,
        style.font_size,
    )
}

/// Sample at local time zero, accounting for negative delays. Running
/// animations can already be past the discrete midpoint on their first frame.
pub(crate) fn initial_values(
    style: &ComputedStyle,
    frames: &[css::Rule],
    registered: &[css::PropertyRule],
    paused: bool,
) -> Vec<(String, String)> {
    let (Some((from, to)), Some(t)) = (endpoints(frames), progress(style, 0.)) else {
        return Vec::new();
    };
    from.declarations
        .iter()
        .filter_map(|(prop, a)| {
            let b = &to.declarations.iter().rev().find(|(p, _)| p == prop)?.1;
            if prop == "line-height" {
                return None;
            }
            if !paused && prop != "visibility" && !discrete_animation_property(prop, a, b) {
                return None;
            }
            let value = if registered
                .iter()
                .any(|r| r.name == *prop && r.syntax.trim() == "<length>")
            {
                mix_length(a, b, t, style.font_size)?
            } else {
                interpolate_css(prop, a, b, t, style.font_size)?
            };
            Some((prop.clone(), value))
        })
        .collect()
}

fn interpolate(style: &mut ComputedStyle, from: &css::Rule, to: &css::Rule, t: f32) {
    for (name, a) in &from.declarations {
        let Some((_, b)) = to.declarations.iter().rev().find(|(p, _)| p == name) else {
            continue;
        };
        if (matches!(name.as_str(), "visibility" | "line-height")
            || discrete_animation_property(name, a, b))
            && !a.ends_with("!important")
            && !b.ends_with("!important")
        {
            if let Some(value) = interpolate_css(name, a, b, t, style.font_size) {
                let parent = style.clone();
                apply_declaration(
                    style,
                    name,
                    &value,
                    &parent,
                    parent.color,
                    parent.color,
                    None,
                );
            }
        }
    }
    let endpoint = |rule: &css::Rule| {
        let mut frame = style.clone();
        for (key, value) in &rule.declarations {
            if matches!(key.as_str(), "opacity" | "transform" | "width" | "height")
                && !value.ends_with("!important")
            {
                apply_declaration(
                    &mut frame,
                    key,
                    value,
                    style,
                    style.color,
                    style.color,
                    None,
                );
            }
        }
        frame
    };
    let (a, b) = (endpoint(from), endpoint(to));
    style.opacity = a.opacity + (b.opacity - a.opacity) * t;
    if let (Some(x), Some(y)) = (a.width, b.width) {
        style.width = Some(x + (y - x) * t);
    }
    if let (Some(x), Some(y)) = (a.height, b.height) {
        style.height = Some(x + (y - x) * t);
    }
    let matrix = |s: &ComputedStyle| s.transform.unwrap_or([1., 0., 0., 1., 0., 0.]);
    let (m, n) = (matrix(&a), matrix(&b));
    if (a.transform.is_some() || b.transform.is_some())
        && m[..4] == n[..4]
        && a.transform_percent == b.transform_percent
    {
        style.transform = Some(std::array::from_fn(|i| m[i] + (n[i] - m[i]) * t));
        style.transform_percent = a.transform_percent;
    }
}

impl Animations {
    pub fn running(&self) -> bool {
        self.running
    }
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// Resolve a scroll-driven effect at the current scroll offset.
    pub fn scroll_sample(
        sheets: &[css::Stylesheet],
        base: &ComputedStyle,
        progress: f32,
    ) -> ComputedStyle {
        let mut frame = base.clone();
        let name = base.extra_properties.get("animation-name");
        let frames = sheets
            .iter()
            .rev()
            .filter(|s| s.shadow_root.is_none() && sheet_applies(s))
            .flat_map(|s| s.keyframes.iter().rev())
            .find(|(key, _)| Some(key) == name)
            .and_then(|(_, frames)| endpoints(frames));
        if let Some((from, to)) = frames {
            let t = directed_progress(base, progress.clamp(0., 1.), 0.);
            interpolate(&mut frame, from, to, t);
        }
        frame
    }

    /// Sample against fresh cascade values. Keep completed names until removed
    /// so a forwards-filled animation does not restart on unrelated edits.
    pub fn sample(
        &mut self,
        sheets: &[css::Stylesheet],
        styles: &mut HashMap<dom::NodeId, ComputedStyle>,
        now: Instant,
    ) {
        self.running = false;
        if !sheets.iter().any(|s| !s.keyframes.is_empty()) {
            self.starts.clear();
            return;
        }
        let mut old = std::mem::take(&mut self.starts);
        for (&id, style) in styles {
            let prop = |key: &str| {
                style
                    .extra_properties
                    .get(key)
                    .map(String::as_str)
                    .unwrap_or("")
            };
            let name = prop("animation-name");
            if matches!(name, "" | "none")
                || prop("animation-play-state") == "paused"
                || prop("animation-timeline").starts_with("scroll(")
            {
                continue;
            }
            let Some((_, frames)) = sheets
                .iter()
                .rev()
                .filter(|s| s.shadow_root.is_none() && sheet_applies(s))
                .flat_map(|s| s.keyframes.iter().rev())
                .find(|(n, _)| n == name)
            else {
                continue;
            };
            let Some((from, to)) = endpoints(frames) else {
                continue;
            };
            let start = old
                .remove(&id)
                .filter(|(n, _)| n == name)
                .unwrap_or_else(|| (name.to_owned(), now));
            let time = now.duration_since(start.1).as_secs_f32();
            self.starts.insert(id, start);
            self.running |= time
                < seconds(prop("animation-delay")).unwrap_or(0.)
                    + seconds(prop("animation-duration")).unwrap_or(0.).max(0.) * iterations(style);
            let Some(t) = progress(style, time) else {
                continue;
            };
            interpolate(style, from, to, t);
        }
    }
}

#[test]
fn paused_effects_use_easing_direction_and_registered_lengths() {
    for (timing, expected) in [
        ("linear", 50.),
        ("steps(4,end)", 40.),
        ("steps(4,start)", 60.),
        ("linear(0, .25 50%, 1)", 35.),
        ("cubic-bezier(0,0,1,1)", 50.),
        ("linear reverse", 70.),
    ] {
        let doc = html::parse("<div></div>");
        let sheets = [css::parse(&format!(
            "@keyframes resize{{from{{width:20px}}to{{width:100px}}}} div{{animation:resize 8s -3s paused both {timing}}}"
        ))];
        let styles = crate::cascade(&doc, &sheets);
        let value = styles
            .values()
            .find(|s| s.extra_properties.contains_key("animation-name"))
            .unwrap()
            .width;
        assert!(
            value.is_some_and(|x| (x - expected).abs() < 0.01),
            "{timing}: {value:?}"
        );
    }
    let doc = html::parse("<div></div>");
    let sheets=[css::parse("@property --size{syntax:'<length>';initial-value:0px;inherits:false}@keyframes resize{from{--size:20px}to{--size:80px}} div{width:var(--size);animation:resize 2s -1s paused linear both}")];
    let styles = crate::cascade(&doc, &sheets);
    assert!(styles.values().any(|s| s.width == Some(50.)));
}

#[test]
fn delayed_fade_keeps_its_endpoint_until_removed() {
    let doc = html::parse("<a>Menu</a>");
    let sheets=[css::parse("@keyframes enter{from{opacity:0;transform:translateX(-10px)}to{opacity:1;transform:translateX(0)}}a{opacity:0;animation-name:enter;animation-duration:200ms;animation-delay:50ms;animation-fill-mode:forwards;animation-timing-function:linear}")];
    let base = crate::cascade(&doc, &sheets);
    let mut animations = Animations::default();
    let start = Instant::now();
    for (ms, opacity) in [(0, 0.), (150, 0.5), (300, 1.), (900, 1.)] {
        let mut styles = base.clone();
        animations.sample(
            &sheets,
            &mut styles,
            start + std::time::Duration::from_millis(ms),
        );
        let link = styles
            .values()
            .find(|s| s.extra_properties.contains_key("animation-name"))
            .unwrap();
        assert!((link.opacity - opacity).abs() < 0.001);
        if ms == 150 {
            assert!((link.transform.unwrap()[4] + 5.).abs() < 0.001);
        }
        assert_eq!(animations.running(), ms < 250);
    }
    animations.sample(&[], &mut base.clone(), start);
    assert!(animations.is_empty());
}

#[test]
fn paused_animation_composes_before_important_declarations() {
    for (control, expected) in [
        ("animation-composition:add", 45.),
        ("animation-composition:accumulate", 45.),
        ("animation-composition:add;width:14px!important", 14.),
        (
            "animation-iteration-count:2;animation-direction:alternate;animation-delay:-5s",
            70.,
        ),
        ("animation-iteration-count:1.5;animation-delay:-8s", 50.),
    ] {
        let doc = html::parse("<div></div>");
        let sheet=css::parse(&format!("@keyframes resize{{from{{width:10px}}to{{width:90px}}}}div{{width:15px;animation:resize 4s linear -1s paused both;{control}}}"));
        let styles = crate::cascade(&doc, &[sheet]);
        let target = styles
            .values()
            .find(|s| s.extra_properties.contains_key("animation-name"))
            .unwrap();
        assert_eq!(target.width, Some(expected), "{control}");
    }
}

#[test]
fn line_height_interpolation_keeps_ratios_distinct_from_lengths() {
    for (a, b, t, want) in [
        ("4", "14", 0.3, "7"),
        ("4px", "14px", -1., "0px"),
        ("100%", "200%", 0.5, "30px"),
        ("4", "14px", 0.4, "4"),
        ("4", "14px", 0.5, "14px"),
    ] {
        assert_eq!(
            interpolate_css("line-height", a, b, t, 20.).as_deref(),
            Some(want)
        );
    }
}

#[test]
fn discrete_keyframes_sample_the_initial_delay_and_midpoint() {
    for (delay, expected, cells) in [("-1s", "none", "show"), ("-2s", "both", "hide")] {
        let doc = html::parse("<div></div>");
        let sheet = css::parse(&format!("@keyframes shift {{from{{clear:initial;empty-cells:initial}}to{{clear:both;empty-cells:hide}}}}div{{animation:shift 4s linear {delay}}}"));
        let styles = crate::cascade(&doc, &[sheet]);
        let target = styles
            .values()
            .find(|s| s.extra_properties.contains_key("animation-name"))
            .unwrap();
        assert_eq!(target.get_property("clear"), expected);
        assert_eq!(target.get_property("empty-cells"), cells);
    }
}

#[test]
fn paused_keyframes_interpolate_typed_components() {
    let doc = html::parse("<div></div>");
    let sheet=css::parse("@keyframes pulse{
        from{color:oklab(0 0 0);margin-left:0px;letter-spacing:2px;filter:blur(0px);font-weight:300;z-index:0;transform:translateX(20px)}
        to{color:oklab(1 0 0);margin-left:50%;letter-spacing:6px;filter:blur(6px);font-weight:700;z-index:5;transform:scale(2)}
    }div{animation:pulse 4s -2s linear paused both}");
    let styles = crate::cascade(&doc, &[sheet]);
    let target = styles
        .values()
        .find(|s| s.extra_properties.contains_key("animation-name"))
        .unwrap();
    assert_eq!(target.transform, Some([1.5, 0., 0., 1.5, 10., 0.]));
    assert_eq!(target.color, (99, 99, 99));
    for (name, expected) in [
        ("letter-spacing", "4px"),
        ("filter", "blur(3px)"),
        ("font-weight", "500"),
        ("z-index", "3"),
    ] {
        assert_eq!(target.get_property(name), expected, "{name}");
    }
}

#[test]
fn project_3d_transforms_onto_element_plane() {
    for (value, expected) in [
        ("rotateX(60deg)", [1., 0., 0., 0.5, 0., 0.]),
        ("rotateY(60deg)", [0.5, 0., 0., 1., 0., 0.]),
        ("scale3d(4,-2,3)", [4., 0., 0., -2., 0., 0.]),
        (
            "matrix3d(1,0,0,0,0,2,0,0,0,0,1,0,12,6,0,1)",
            [1., 0., 0., 2., 12., 6.],
        ),
    ] {
        let doc = html::parse("<div></div>");
        let styles = crate::cascade(&doc, &[css::parse(&format!("div{{transform:{value}}}"))]);
        assert_eq!(
            styles.values().find_map(|s| s.transform),
            Some(expected),
            "{value}"
        );
    }
}
