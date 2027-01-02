//! Ordered CSS declarations. Store expanded longhands for the cascade, and
//! reconstruct shorthands only when importance and logical ordering permit it.
use super::{
    normalize,
    shorthand::{self, longhands},
    syntax::*,
    tables::*,
    validation,
};
use indexmap::IndexMap;
use std::collections::HashSet;
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Kind {
    #[default]
    Style,
    Page,
    Keyframe,
    Descriptor,
    FontFace,
    PositionTry,
}
#[derive(Clone, Default)]
pub(super) struct Block {
    pub entries: IndexMap<String, (String, bool)>,
    pub kind: Kind,
}
fn logical(n: &str) -> Option<&'static str> {
    if n.starts_with("margin-") {
        Some("margin")
    } else if n.starts_with("padding-") {
        Some("padding")
    } else if matches!(n, "top" | "right" | "bottom" | "left") || n.starts_with("inset-") {
        Some("inset")
    } else {
        None
    }
}
impl Block {
    pub fn parse(text: &str, kind: Kind) -> Self {
        let mut b = Self {
            kind,
            ..Self::default()
        };
        let text = css::strip_comments(text);
        for part in split(&text, |c| c == ';') {
            let Some(i) = find(part, ':') else { continue };
            let mut name = unescape(part[..i].trim());
            if name.is_empty() {
                continue;
            }
            if !name.starts_with("--") {
                name.make_ascii_lowercase()
            }
            let value = part[i + 1..].trim();
            let (v, imp) = match value.rsplit_once('!') {
                Some((val, priority)) if priority.trim().eq_ignore_ascii_case("important") => {
                    (val.trim(), true)
                }
                _ => (value, false),
            };
            if !v.is_empty() {
                b.set(gap_alias(&name), v, imp, true)
            }
        }
        b
    }
    fn raw(&self) -> bool {
        matches!(
            self.kind,
            Kind::Descriptor | Kind::FontFace | Kind::Keyframe
        )
    }
    fn put(&mut self, n: &str, value: String, imp: bool, parsing: bool) {
        if !n.starts_with("--") {
            match self.kind {
                Kind::Page
                    if !matches!(
                        n,
                        "size"
                            | "marks"
                            | "bleed"
                            | "page"
                            | "page-orientation"
                            | "width"
                            | "height"
                            | "min-width"
                            | "max-width"
                            | "min-height"
                            | "max-height"
                    ) && !n.starts_with("margin")
                        && !n.starts_with("padding") =>
                {
                    return
                }
                Kind::Keyframe if n == "animation" || n.starts_with("animation-") => return,
                _ => {}
            }
        }
        if let Some((_, old)) = self.entries.get(n) {
            if parsing && *old && !imp {
                return;
            }
            // CSSOM setProperty updates in place. Moving a declaration when
            // its priority changes skips the next entry in an indexed loop.
            if parsing && (*old != imp || logical(n).is_some()) {
                self.entries.shift_remove(n);
            }
        }
        if value.is_empty() {
            self.entries.shift_remove(n);
        } else {
            let val = if self.raw() {
                value
            } else {
                normalize::stored(n, value)
            };
            self.entries.insert(n.into(), (val, imp));
        }
    }
    pub fn set(&mut self, name: &str, v: &str, imp: bool, parsing: bool) {
        if self.kind == Kind::PositionTry && (imp || !css::position_try_descriptor(name)) {
            return;
        }
        let original = v;
        let v = css::strip_comments(v);
        let v = v.trim();
        if v.is_empty() {
            self.entries.shift_remove(name);
            if !self.raw() {
                for &k in longhands(name) {
                    self.entries.shift_remove(k);
                }
            }
            return;
        }
        if self.kind == Kind::FontFace
            && matches!(name, "font-weight" | "font-stretch" | "font-style")
        {
            if let Some(range) = style::font_face_range(name, v) {
                self.put(name, range, imp, parsing);
            }
            return;
        }
        if self.kind == Kind::FontFace && name == "unicode-range" {
            if let Some(ranges) = css::serialize_unicode_ranges(original) {
                self.put(name, ranges, imp, parsing);
            }
            return;
        }
        if self.raw() {
            self.put(name, normalize::normalize(v), imp, parsing);
            return;
        }
        if name.starts_with("--") {
            self.put(name, v.into(), imp, parsing);
            return;
        }
        if !validation::known(name) || !validation::valid(name, v) {
            return;
        }
        if name == "all" {
            if !wide(v) {
                return;
            }
            self.entries.retain(|k, (_, important)| {
                !ALL_LONGHANDS.contains(&k.as_str()) || parsing && *important && !imp
            });
        }
        if let Some(expanded) = shorthand::expand(name, v) {
            self.entries.shift_remove(name);
            for (&key, value) in longhands(name).iter().zip(expanded) {
                self.put(key, normalize::normalize(&value), imp, parsing);
            }
            return;
        }
        if name == "font" && !wide(v) {
            for &k in longhands(name) {
                self.entries.shift_remove(k);
            }
        }
        self.put(name, normalize::value(name, v), imp, parsing);
    }
    pub fn important(&self, name: &str) -> bool {
        let lhs = longhands(name);
        let priority = |k: &str| self.entries.get(k).is_some_and(|(_, imp)| *imp);
        if lhs.is_empty() || self.raw() {
            priority(name)
        } else {
            lhs.iter().all(|k| priority(k))
        }
    }
    pub fn value(&self, name: &str) -> String {
        if !self.raw() {
            let mut keys = longhands(name);
            if keys.is_empty() {
                keys = keywords(name)
            }
            if !keys.is_empty() {
                let mut vals = Vec::new();
                let mut priority = None;
                for &k in keys {
                    let Some((v, imp)) = self.entries.get(k) else {
                        break;
                    };
                    if priority.is_some_and(|p| p != imp) {
                        return String::new();
                    }
                    priority = Some(imp);
                    vals.push(v.as_str());
                }
                if vals.len() == keys.len() {
                    let result = shorthand::serialize(name, &vals);
                    if !result.is_empty() {
                        return result;
                    }
                }
            }
        }
        // Keep the original HSL components for the cascade. Only the CSSOM
        // representation uses rounded sRGB bytes for nested legacy colors.
        let Some((value, _)) = self.entries.get(name) else {
            return String::new();
        };
        if COLOR_LONGHANDS.contains(&name) && value.to_ascii_lowercase().starts_with("color-mix(") {
            return style::serialize_color_mix(value).unwrap_or_else(|| value.clone());
        }
        value.clone()
    }
    fn contiguous(&self, keys: &[&str], name: &str) -> bool {
        let Some(group) = logical(name) else {
            return true;
        };
        let mut seen = false;
        let mut gap = false;
        for k in self.entries.keys() {
            if keys.contains(&k.as_str()) {
                if gap {
                    return false;
                }
                seen = true;
            } else if seen && logical(k) == Some(group) {
                gap = true
            }
        }
        true
    }
    pub fn text(&self, group: bool) -> String {
        let group = group && !self.raw();
        let mut used = HashSet::new();
        let mut out = String::new();
        let all =
            group && self.entries.len() >= ALL_LONGHANDS.len() && !self.value("all").is_empty();
        for (name, (value, imp)) in &self.entries {
            if used.contains(name.as_str()) {
                continue;
            }
            let mut prop = name.to_string();
            let mut val = None;
            if name.starts_with("--") {
                prop = escape(name)
            } else if all && ALL_LONGHANDS.contains(&name.as_str()) {
                used.extend(ALL_LONGHANDS.iter().copied());
                prop = "all".into();
            } else if group {
                for &sh in SERIALIZE_SHORTHANDS {
                    let lhs = longhands(sh);
                    if !lhs.contains(&name.as_str())
                        || lhs.iter().any(|k| used.contains(k))
                        || !self.contiguous(lhs, name)
                    {
                        continue;
                    }
                    let v = self.value(sh);
                    if !v.is_empty() {
                        used.extend(lhs.iter().copied());
                        prop = sh.into();
                        val = Some(v);
                        break;
                    }
                }
            }
            if !out.is_empty() {
                out.push(' ')
            }
            out.push_str(&prop);
            out.push_str(": ");
            if group
                && val.is_none()
                && COLOR_LONGHANDS.contains(&name.as_str())
                && value.to_ascii_lowercase().starts_with("color-mix(")
            {
                val = style::serialize_color_mix(value);
            }
            out.push_str(val.as_ref().unwrap_or(value));
            if *imp {
                out.push_str(" !important")
            }
            out.push(';');
        }
        out
    }
}
#[test]
fn specified_rgb_colors_round_trip_across_longhands() {
    let b = Block::parse("color:#1000; background-color:rgb(+100%, -1%, 1%); outline-color:#abc; border-top-color:rgb(256,0,0); text-decoration-color:red", Kind::Style);
    assert_eq!(b.value("color"), "rgba(17, 0, 0, 0)");
    assert_eq!(b.value("background-color"), "rgb(255, 0, 3)");
    assert_eq!(b.value("outline-color"), "rgb(170, 187, 204)");
    assert_eq!(b.value("border-top-color"), "rgb(255, 0, 0)");
    assert_eq!(b.value("text-decoration-color"), "red");
}

#[test]
fn shorthand_and_priority() {
    let b = Block::parse(
        "margin:1px 2px; margin-left: 3px !important; margin-left: 4px; --Case: 'A;B';",
        Kind::Style,
    );
    assert_eq!(b.value("margin"), "");
    assert_eq!(b.value("margin-left"), "3px");
    assert_eq!(b.value("--Case"), "'A;B'");
    assert_eq!(
        Block::parse(&b.text(false), Kind::Style).text(true),
        b.text(true)
    );
}
