//! @font-face ranges use absolute values, unlike the corresponding properties.
use crate::{
    math::{self, Metrics, Quantity},
    parse_props::tokenize_paren_aware,
};

fn bound(name: &str, value: &str) -> Option<String> {
    let calculation = value.starts_with("calc(") && value.ends_with(')');
    if !calculation {
        match name {
            "font-weight" if matches!(value, "normal" | "bold") => return Some(value.into()),
            "font-stretch"
                if matches!(
                    value,
                    "ultra-condensed"
                        | "extra-condensed"
                        | "condensed"
                        | "semi-condensed"
                        | "normal"
                        | "semi-expanded"
                        | "expanded"
                        | "extra-expanded"
                        | "ultra-expanded"
                ) =>
            {
                return Some(value.into())
            }
            _ => {}
        }
        let (n, unit) = math::numeric(value)?;
        let valid = match name {
            "font-weight" => unit.is_empty() && (1.0..=1000.).contains(&n),
            "font-stretch" => unit == "%" && n >= 0.,
            "font-style" => {
                let Quantity::Angle(angle) =
                    math::parse_with_container(value, Metrics::default(), None, None)?
                else {
                    return None;
                };
                if angle == 0. {
                    return Some("0deg".into());
                }
                angle.abs() <= std::f64::consts::FRAC_PI_2
            }
            _ => false,
        };
        return valid.then(|| format!("{}{unit}", math::fmt(n)));
    }
    // Range restrictions on math functions apply after specified-value serialization.
    let (number, unit) = match (
        name,
        math::parse_with_container(value, Metrics::default(), None, None)?,
    ) {
        ("font-weight", Quantity::Scalar(n)) => (n, ""),
        ("font-stretch", Quantity::Length(0., p)) if value.contains('%') => (p, "%"),
        ("font-style", Quantity::Angle(a)) => (a.to_degrees(), "deg"),
        _ => return None,
    };
    Some(format!("calc({}{unit})", math::fmt(number)))
}

pub fn font_face_range(name: &str, value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    if value == "auto"
        || name == "font-style" && matches!(value.as_str(), "italic" | "normal" | "oblique")
    {
        return Some(value);
    }
    let words = tokenize_paren_aware(&value);
    let mut parts = words.iter();
    if name == "font-style" && parts.next()? != "oblique" {
        return None;
    }
    let mut range = bound(name, parts.next()?)?;
    if let Some(second) = parts.next() {
        let end = bound(name, second)?;
        if parts.next().is_some() {
            return None;
        }
        if range != end {
            range.push(' ');
            range.push_str(&end);
        }
    }
    if name == "font-style" {
        return Some(if range == "0deg" {
            "normal".into()
        } else {
            format!("oblique {range}")
        });
    }
    Some(range)
}
