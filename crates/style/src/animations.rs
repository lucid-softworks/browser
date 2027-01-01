//! Single-iteration CSS animations with explicit start and end frames.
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

fn ease(x: f32, name: &str) -> f32 {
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
        if cubic(x1, x2, t) < x {
            lo = t;
        } else {
            hi = t;
        }
    }
    cubic(y1, y2, (lo + hi) * 0.5)
}

fn progress(style: &ComputedStyle, time: f32) -> Option<f32> {
    let prop = |key: &str| style.extra_properties.get(key).map_or("", String::as_str);
    let elapsed = time - seconds(prop("animation-delay")).unwrap_or(0.);
    let duration = seconds(prop("animation-duration")).unwrap_or(0.).max(0.);
    let fill = prop("animation-fill-mode");
    if elapsed < 0. && !matches!(fill, "backwards" | "both")
        || elapsed >= duration && !matches!(fill, "forwards" | "both")
    {
        return None;
    }
    let fraction = if elapsed < 0. {
        0.
    } else if elapsed >= duration {
        1.
    } else {
        elapsed / duration
    };
    Some(directed_progress(style, fraction))
}

fn directed_progress(style: &ComputedStyle, fraction: f32) -> f32 {
    let prop = |key: &str| style.extra_properties.get(key).map_or("", String::as_str);
    let reverse = matches!(prop("animation-direction"), "reverse" | "alternate-reverse");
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

/// A paused animation starts at local time zero. Sample registered length
/// variables before resolving declarations that reference them.
pub(crate) fn paused_values(
    style: &ComputedStyle,
    frames: &[css::Rule],
    registered: &[css::PropertyRule],
) -> Vec<(String, String)> {
    let (Some((from, to)), Some(t)) = (endpoints(frames), progress(style, 0.)) else {
        return Vec::new();
    };
    let metrics = crate::math::Metrics::current(style.font_size);
    from.declarations
        .iter()
        .filter_map(|(prop, a)| {
            let b = &to.declarations.iter().rev().find(|(p, _)| p == prop)?.1;
            let (a, b, unit) = if prop == "opacity" {
                (a.parse::<f32>().ok()?, b.parse::<f32>().ok()?, "")
            } else if matches!(prop.as_str(), "width" | "height")
                || registered
                    .iter()
                    .any(|r| r.name == *prop && r.syntax.trim() == "<length>")
            {
                (metrics.length(a, None)?, metrics.length(b, None)?, "px")
            } else {
                return None;
            };
            Some((prop.clone(), format!("{}{unit}", a + (b - a) * t)))
        })
        .collect()
}

fn interpolate(style: &mut ComputedStyle, from: &css::Rule, to: &css::Rule, t: f32) {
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
            let t = directed_progress(base, progress.clamp(0., 1.));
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
                || !matches!(prop("animation-iteration-count"), "" | "1")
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
                    + seconds(prop("animation-duration")).unwrap_or(0.).max(0.);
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
