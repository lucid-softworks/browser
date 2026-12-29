//! Scroll padding percentages are computed against the scrollport only
//! at used-value time. CSSOM retains percentages and mixed calculations.
use crate::{
    math::{self, Metrics, Quantity},
    tokenize_paren_aware, ComputedStyle,
};

pub fn longhands(name: &str) -> &'static [&'static str] {
    match name {
        "scroll-padding" => &[
            "scroll-padding-top",
            "scroll-padding-right",
            "scroll-padding-bottom",
            "scroll-padding-left",
        ],
        "scroll-padding-block" => &["scroll-padding-block-start", "scroll-padding-block-end"],
        "scroll-padding-inline" => &["scroll-padding-inline-start", "scroll-padding-inline-end"],
        "scroll-margin" => &[
            "scroll-margin-top",
            "scroll-margin-right",
            "scroll-margin-bottom",
            "scroll-margin-left",
        ],
        "scroll-margin-block" => &["scroll-margin-block-start", "scroll-margin-block-end"],
        "scroll-margin-inline" => &["scroll-margin-inline-start", "scroll-margin-inline-end"],
        _ => &[],
    }
}

fn component(s: &str, font: Option<f32>) -> Option<String> {
    if s == "auto" {
        return Some(s.into());
    }
    if let Some((n, unit)) = math::numeric(s) {
        if n == 0. && unit.is_empty() {
            return Some("0px".into());
        }
        if n < 0. || !(unit == "%" || math::unit(unit)) {
            return None;
        }
        if font.is_none() || unit == "%" {
            return Some(format!("{}{unit}", math::fmt(n)));
        }
    } else if !s.ends_with(')')
        || !matches!(
            math::parse_with_container(s, Metrics::default(), None, None),
            Some(Quantity::Length(..))
        )
    {
        return None;
    }
    let Some(font) = font else {
        // Canonicalize percentage-first sums without resolving relative units.
        if s.starts_with("calc(")
            && s.contains('%')
            && s.split(|c: char| !c.is_ascii_alphabetic())
                .all(|w| matches!(w, "" | "calc" | "px"))
        {
            return math::compute(s, Metrics::default());
        }
        return Some(s.into());
    };
    let metrics = Metrics::current(font);
    match math::parse_with_container(s, metrics, None, None)? {
        Quantity::Length(px, 0.) => Some(format!("{}px", math::fmt(px.max(0.)))),
        Quantity::Length(..) => math::compute(s, metrics),
        _ => None,
    }
}

pub fn expand(name: &str, value: &str, font: Option<f32>) -> Option<Vec<String>> {
    let tokens = tokenize_paren_aware(&value.to_ascii_lowercase());
    let mut v = tokens
        .iter()
        .map(|s| {
            if !name.starts_with("scroll-margin") {
                return component(s, font);
            }
            // Scroll margins are signed lengths, without percentages or auto.
            if s.contains('%') {
                return None;
            }
            if math::numeric(s) == Some((0., "")) {
                return Some("0px".into());
            }
            let px = Metrics::current(font.unwrap_or(16.)).length(s, None)?;
            Some(if font.is_some() {
                format!("{}px", math::fmt(px as f64))
            } else {
                s.clone()
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let n = longhands(name).len().max(1);
    if v.is_empty() || v.len() > n {
        return None;
    }
    while v.len() < n {
        v.push(v[if v.len() == 1 { 0 } else { v.len() - 2 }].clone());
    }
    Some(v)
}

fn initial(name: &str) -> &'static str {
    if name.starts_with("scroll-margin") {
        "0px"
    } else {
        "auto"
    }
}

impl ComputedStyle {
    pub fn scroll_margin_top(&self) -> f32 {
        self.extra_properties
            .get("scroll-margin-top")
            .and_then(|v| v.strip_suffix("px")?.parse().ok())
            .unwrap_or(0.)
    }

    pub(crate) fn set_scroll_padding(&mut self, name: &str, value: &str, parent: &Self) {
        let keys = longhands(name);
        let values = match value {
            "initial" | "unset" | "revert" => vec![initial(name).into(); keys.len().max(1)],
            "inherit" => {
                if keys.is_empty() {
                    vec![parent.get_property(name)]
                } else {
                    keys.iter().map(|k| parent.get_property(k)).collect()
                }
            }
            _ => match expand(name, value, Some(self.font_size)) {
                Some(v) => v,
                None => return,
            },
        };
        for (i, value) in values.into_iter().enumerate() {
            let key = keys.get(i).copied().unwrap_or(name);
            let physical = self.physical_for_logical(key).unwrap_or_else(|| key.into());
            self.extra_properties.insert(physical, value);
        }
    }
    pub(crate) fn scroll_padding(&self, name: &str) -> String {
        let values: Vec<_> = longhands(name)
            .iter()
            .map(|k| self.get_property(k))
            .collect();
        let n = match values.as_slice() {
            [_, right, _, left] if right != left => 4,
            [top, _, bottom, _] if top != bottom => 3,
            [a, b, ..] if a != b => 2,
            [] => return initial(name).into(),
            _ => 1,
        };
        values[..n].join(" ")
    }
}
