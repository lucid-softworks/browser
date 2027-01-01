//! Single-iteration CSS fades and translations with explicit start and end frames.
use crate::{apply_declaration, sheet_applies, ComputedStyle};
use std::{collections::HashMap, time::Instant};

#[derive(Default)]
pub struct Animations {
    starts: HashMap<dom::NodeId, Playback>,
    pending: Vec<AnimationEvent>,
    sampled: HashMap<dom::NodeId, AnimationSample>,
    running: bool,
}

struct Playback {
    name: String,
    start: Instant,
    delay: f64,
    duration: f64,
    started: bool,
    ended: bool,
}

pub struct AnimationEvent {
    pub target: dom::NodeId,
    pub name: String,
    pub kind: &'static str,
    pub elapsed: f64,
}

impl Playback {
    fn elapsed(&self, now: Instant) -> f64 {
        now.duration_since(self.start).as_secs_f64() - self.delay
    }

    fn event(&self, target: dom::NodeId, kind: &'static str, elapsed: f64) -> AnimationEvent {
        AnimationEvent {
            target,
            name: self.name.clone(),
            kind,
            elapsed: elapsed.clamp(0., self.duration),
        }
    }

    fn cancel(&self, target: dom::NodeId, now: Instant, pending: &mut Vec<AnimationEvent>) {
        if !self.ended {
            pending.push(self.event(target, "animationcancel", self.elapsed(now)));
        }
    }
}

/// Values contributed by the active keyframes at the last rendering update.
#[derive(Clone)]
pub struct AnimationSample {
    name: String,
    opacity: Option<String>,
    transform: Option<String>,
}

impl AnimationSample {
    pub fn property(&self, style: &ComputedStyle, key: &str) -> Option<&str> {
        if style.extra_properties.get("animation-name")? != &self.name {
            return None;
        }
        match key {
            "opacity" => self.opacity.as_deref(),
            "transform" => self.transform.as_deref(),
            _ => None,
        }
    }
}

fn seconds(value: &str) -> Option<f64> {
    let n = if let Some(ms) = value.strip_suffix("ms") {
        ms.parse::<f64>().ok()? / 1000.
    } else {
        value.strip_suffix('s')?.parse().ok()?
    };
    n.is_finite().then_some(n)
}

/// Expand the single-animation form supported by the sampler. Parse into
/// temporary slots so malformed shorthands cannot partially reset a rule.
pub(crate) fn apply_shorthand(style: &mut ComputedStyle, value: &str) {
    let mut name = None;
    let mut duration = None;
    let mut delay = None;
    let mut timing = None;
    let mut fill = None;
    let mut direction = None;
    let mut iterations = None;
    let mut play = None;
    if value.trim().is_empty() || css::split_top_level(value, ',').len() != 1 {
        return;
    }
    for token in crate::tokenize_paren_aware(value) {
        let lower = token.to_ascii_lowercase();
        if let Some(time) = seconds(&lower) {
            if duration.is_none() && time >= 0. {
                duration = Some(format!("{time}s"));
            } else if duration.is_some() && delay.is_none() {
                delay = Some(format!("{time}s"));
            } else {
                return;
            }
            continue;
        }
        match lower.as_str() {
            "ease" | "ease-in" | "ease-out" | "ease-in-out" | "linear" | "step-start"
            | "step-end"
                if timing.is_none() =>
            {
                timing = Some(lower)
            }
            "forwards" | "backwards" | "both" | "none" if fill.is_none() => fill = Some(lower),
            "normal" | "reverse" | "alternate" | "alternate-reverse" if direction.is_none() => {
                direction = Some(lower)
            }
            "running" | "paused" if play.is_none() => play = Some(lower),
            "infinite" if iterations.is_none() => iterations = Some(lower),
            _ if iterations.is_none()
                && lower.parse::<f32>().is_ok_and(|n| n.is_finite() && n >= 0.) =>
            {
                iterations = Some(lower)
            }
            _ if name.is_none()
                && !token.starts_with(|c: char| c.is_ascii_digit())
                && token
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_') =>
            {
                name = Some(token)
            }
            _ => return,
        }
    }
    for (key, value, default) in [
        ("animation-name", name, "none"),
        ("animation-duration", duration, "0s"),
        ("animation-delay", delay, "0s"),
        ("animation-timing-function", timing, "ease"),
        ("animation-fill-mode", fill, "none"),
        ("animation-direction", direction, "normal"),
        ("animation-iteration-count", iterations, "1"),
        ("animation-play-state", play, "running"),
    ] {
        style
            .extra_properties
            .insert(key.into(), value.unwrap_or_else(|| default.into()));
    }
}

fn ease(x: f32, name: &str) -> f32 {
    let (x1, y1, x2, y2) = match name {
        "linear" => return x,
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

impl Animations {
    pub fn take_events(&mut self) -> Vec<AnimationEvent> {
        std::mem::take(&mut self.pending)
    }

    pub fn sampled(&self) -> &HashMap<dom::NodeId, AnimationSample> {
        &self.sampled
    }

    pub fn running(&self) -> bool {
        self.running
    }
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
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
        self.sampled.clear();
        if !sheets.iter().any(|s| !s.keyframes.is_empty()) {
            for (id, playback) in self.starts.drain() {
                playback.cancel(id, now, &mut self.pending);
            }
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
                || !matches!(prop("animation-direction"), "" | "normal")
                || !matches!(prop("animation-iteration-count"), "" | "1")
                || prop("animation-play-state") == "paused"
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
            let [from, to] = frames.as_slice() else {
                continue;
            };
            if !from
                .selectors
                .iter()
                .any(|s| matches!(s.as_str(), "from" | "0%"))
                || !to
                    .selectors
                    .iter()
                    .any(|s| matches!(s.as_str(), "to" | "100%"))
            {
                continue;
            }
            let duration = seconds(prop("animation-duration")).unwrap_or(0.).max(0.);
            let delay = seconds(prop("animation-delay")).unwrap_or(0.);
            let mut playback = match old.remove(&id) {
                Some(previous) if previous.name == name => previous,
                other => {
                    if let Some(previous) = other {
                        previous.cancel(id, now, &mut self.pending);
                    }
                    Playback {
                        name: name.to_owned(),
                        start: now,
                        duration,
                        delay,
                        started: false,
                        ended: false,
                    }
                }
            };
            playback.duration = duration;
            playback.delay = delay;
            let elapsed = playback.elapsed(now);
            if elapsed >= 0. && !playback.started {
                self.pending
                    .push(playback.event(id, "animationstart", -delay));
                playback.started = true;
            }
            if elapsed >= duration && !playback.ended {
                self.pending
                    .push(playback.event(id, "animationend", duration));
                playback.ended = true;
            }
            self.starts.insert(id, playback);
            self.running |= elapsed < duration;
            let fill = prop("animation-fill-mode");
            if elapsed < 0. && !matches!(fill, "backwards" | "both")
                || elapsed >= duration && !matches!(fill, "forwards" | "both")
            {
                continue;
            }
            let fraction = if elapsed < 0. {
                0.
            } else if elapsed >= duration {
                1.
            } else {
                elapsed / duration
            };
            let t = ease(fraction as f32, prop("animation-timing-function"));
            let endpoint = |rule: &css::Rule| {
                let mut frame = style.clone();
                for (key, value) in &rule.declarations {
                    if matches!(key.as_str(), "opacity" | "transform")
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
            let mut sample = AnimationSample {
                name: name.to_owned(),
                opacity: None,
                transform: None,
            };
            style.opacity = a.opacity + (b.opacity - a.opacity) * t;
            if a.opacity != b.opacity
                || from
                    .declarations
                    .iter()
                    .chain(&to.declarations)
                    .any(|(key, _)| key == "opacity")
            {
                sample.opacity = Some(style.get_property("opacity"));
            }
            let matrix = |s: &ComputedStyle| s.transform.unwrap_or([1., 0., 0., 1., 0., 0.]);
            let (m, n) = (matrix(&a), matrix(&b));
            if (a.transform.is_some() || b.transform.is_some())
                && m[..4] == n[..4]
                && a.transform_percent == b.transform_percent
            {
                style.transform = Some(std::array::from_fn(|i| m[i] + (n[i] - m[i]) * t));
                style.transform_percent = a.transform_percent;
                sample.transform = Some(style.get_property("transform"));
            }
            self.sampled.insert(id, sample);
        }
        for (id, playback) in old {
            playback.cancel(id, now, &mut self.pending);
        }
    }
}

#[test]
fn shorthand_fade_resets_delay_and_holds_the_last_frame() {
    let doc = html::parse("<div></div>");
    let sheet = css::parse(
        "@keyframes coverFade { from { opacity:1 } to { opacity:0 } }
        div { animation-delay:5s; animation:coverFade 180ms ease-out both }",
    );
    let sheets = [sheet];
    let mut styles = crate::cascade(&doc, &sheets);
    let mut animations = Animations::default();
    let start = Instant::now();
    animations.sample(&sheets, &mut styles, start);
    assert!(animations.running());
    animations.sample(
        &sheets,
        &mut styles,
        start + std::time::Duration::from_millis(200),
    );
    let cover = styles
        .values()
        .find(|s| s.extra_properties.contains_key("animation-name"))
        .unwrap();
    assert_eq!(cover.extra_properties["animation-name"], "coverFade");
    assert_eq!(cover.extra_properties["animation-duration"], "0.18s");
    assert_eq!(cover.opacity, 0.);
    assert!(!animations.running());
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
