//! Single-iteration CSS fades and translations with explicit start and end frames.
use crate::{apply_declaration, media_applies, ComputedStyle};
use std::{collections::HashMap, time::Instant};

#[derive(Default)]
pub struct Animations {
    starts: HashMap<dom::NodeId, (String, Instant)>,
    running: bool,
}

fn seconds(value: &str) -> Option<f32> {
    let n = if let Some(ms) = value.strip_suffix("ms") {
        ms.parse::<f32>().ok()? / 1000.
    } else {
        value.strip_suffix('s')?.parse().ok()?
    };
    n.is_finite().then_some(n)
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
                || !matches!(prop("animation-direction"), "" | "normal")
                || !matches!(prop("animation-iteration-count"), "" | "1")
                || prop("animation-play-state") == "paused"
            {
                continue;
            }
            let Some((_, frames)) = sheets
                .iter()
                .rev()
                .filter(|s| s.shadow_root.is_none() && media_applies(s.owner_media.as_deref()))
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
            let start = old
                .remove(&id)
                .filter(|(n, _)| n == name)
                .unwrap_or_else(|| (name.to_owned(), now));
            let elapsed = now.duration_since(start.1).as_secs_f32()
                - seconds(prop("animation-delay")).unwrap_or(0.);
            self.starts.insert(id, start);
            let duration = seconds(prop("animation-duration")).unwrap_or(0.).max(0.);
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
            let t = ease(fraction, prop("animation-timing-function"));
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
            style.opacity = a.opacity + (b.opacity - a.opacity) * t;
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
    }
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
