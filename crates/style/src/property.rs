//! Shared @property descriptor validation. CSSOM retains specified values,
//! whereas the cascade seeds custom properties with their computed values.
use crate::{math, registration};

pub fn property_descriptors(raw: &css::PropertyRule) -> Option<css::PropertyRule> {
    let mut rule = raw.clone();
    rule.name = crate::selector::decode_css_ident(&raw.name)?;
    rule.syntax = crate::parse_props::unescape_content_string(&raw.syntax);
    if !registration::valid_syntax(&rule.syntax) {
        rule.syntax = "*".into();
    }
    registration::valid(&rule.syntax, rule.initial_value.as_deref()).then_some(rule)
}

pub(crate) fn computed_registration(raw: &css::PropertyRule) -> Option<css::PropertyRule> {
    let mut rule = property_descriptors(raw)?;
    if let Some(v) = &rule.initial_value {
        if let Some(value) = computed(&rule.syntax, v) {
            rule.initial_value = Some(value);
        }
    }
    Some(rule)
}

fn computed(syntax: &str, value: &str) -> Option<String> {
    let syntax = syntax
        .split('|')
        .map(str::trim)
        .find(|s| registration::valid(s, Some(value)))?;
    let metrics = math::Metrics::default();
    match syntax {
        "<color>" => {
            let c = crate::parse_rgba_ctx(value, (0, 0, 0), (0, 0, 0))?;
            Some(crate::computed_style::rgba_str((c.r, c.g, c.b), c.a))
        }
        "<angle>" => metrics.dimension("rotate", value, None),
        "<time>" => metrics.dimension("transition-delay", value, None),
        "<resolution>" => metrics.dimension("image-resolution", value, None),
        "<length>" | "<length-percentage>" => math::compute(value, metrics),
        "<string>" | "<string>+" | "<string>#" => {
            let comma = syntax.ends_with('#');
            let parts = registration::values(value, if comma { '#' } else { '+' })?;
            Some(
                parts
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        let q = s.chars().next()?;
                        let inner = s.strip_prefix(q)?;
                        Some(crate::serialize::serialize_css_string(
                            &crate::parse_props::unescape_content_string(
                                inner.strip_suffix(q).unwrap_or(inner),
                            ),
                        ))
                    })
                    .collect::<Option<Vec<_>>>()?
                    .join(if comma { ", " } else { " " }),
            )
        }
        _ => None,
    }
}

pub(crate) fn specified_value(rule: &css::PropertyRule, value: &str) -> bool {
    if rule.syntax.trim() == "*" || value.contains("var(") {
        return true;
    }
    // Relative lengths are valid on an element, even though they are not
    // independent enough to serve as an initial value at registration time.
    registration::valid(&rule.syntax, Some(value))
        || rule.syntax.split('|').any(|kind| match kind.trim() {
            "<length>" => math::Metrics::default().length(value, None).is_some(),
            "<length-percentage>" => math::Metrics::default().length(value, Some(100.)).is_some(),
            _ => false,
        })
}
