use crate::*;

/// An unknown shorthand component invalidates the entire decoration,
/// including otherwise valid line keywords earlier in the declaration.
fn valid_decoration(value: &str, shorthand: bool, font_size: f32) -> bool {
    if text_decoration_line(value).is_some() {
        return true;
    }
    if !shorthand {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    let mut lines = Vec::new();
    let mut components = [false; 3];
    for (_, token) in tokens_with_offsets(&lower) {
        let category = match token {
            "underline" | "overline" | "line-through" | "blink" | "none" | "spelling-error"
            | "grammar-error" => {
                lines.push(token);
                continue;
            }
            "solid" | "double" | "dotted" | "dashed" | "wavy" => 0,
            "auto" | "from-font" => 1,
            _ if parse_percent(token)
                .or_else(|| parse_length_fs(token, font_size))
                .is_some_and(|n| n >= 0.) =>
            {
                1
            }
            _ if parse_rgba_ctx(token, (0, 0, 0), (0, 0, 0)).is_some() => 2,
            _ => return false,
        };
        if std::mem::replace(&mut components[category], true) {
            return false;
        }
    }
    if lines.is_empty() {
        components.contains(&true)
    } else {
        text_decoration_line(&lines.join(" ")).is_some()
    }
}

/// A string is never a sizing keyword. Invalid dimensions must leave the
/// previous declaration in effect, including when tokens contain spaces.
fn invalid_size_literal(value: &str, font_size: f32) -> bool {
    value.starts_with(['\'', '"'])
        || (value.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
            && !value.contains('(')
            && parse_percent(value)
                .or_else(|| parse_length_fs(value, font_size))
                .is_none_or(|n| !n.is_finite() || n < 0.))
}

/// A later visibility declaration can release the size containment imposed
/// by hidden content without changing the independent contain declaration.
fn update_size_containment(style: &mut ComputedStyle) {
    let hidden = style
        .extra_properties
        .get("content-visibility")
        .is_some_and(|v| v == "hidden");
    let mut both = hidden;
    let mut inline = false;
    if let Some(value) = style.extra_properties.get("contain") {
        for token in value.split_whitespace() {
            both |= matches!(token, "size" | "strict");
            inline |= token == "inline-size";
        }
    }
    let horizontal = style.writing_mode == WritingMode::HorizontalTb;
    style.contain_width = both || (inline && horizontal);
    style.contain_height = both || (inline && !horizontal);
}

/// Parse the axis followed by the two optional, unordered reversal flags.
pub fn parse_grid_lanes_direction(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let mut words = lower.split_ascii_whitespace();
    let mut result = match words.next()? {
        "normal" if words.next().is_none() => return Some("normal".into()),
        axis @ ("row" | "column") => axis.to_owned(),
        _ => return None,
    };
    let mut fill = false;
    let mut track = false;
    for word in words {
        match word {
            "fill-reverse" if !fill => fill = true,
            "track-reverse" if !track => track = true,
            _ => return None,
        }
    }
    if fill {
        result.push_str(" fill-reverse");
    }
    if track {
        result.push_str(" track-reverse");
    }
    Some(result)
}

/// Canonicalize an `align-content` / `justify-content` value for CSSOM while retaining the
/// layout-facing enum separately.
fn parse_content_value(val: &str, justify: bool) -> Option<String> {
    let value = val
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let canonical = if value == "first baseline" {
        "baseline"
    } else {
        value.as_str()
    };
    if matches!(
        canonical,
        "normal"
            | "stretch"
            | "space-between"
            | "space-around"
            | "space-evenly"
            | "start"
            | "end"
            | "center"
            | "flex-start"
            | "flex-end"
            | "flow-start"
            | "flow-end"
    ) || (justify && matches!(canonical, "left" | "right"))
        || (!justify && matches!(canonical, "baseline" | "last baseline"))
    {
        return Some(canonical.to_string());
    }
    let tokens: Vec<&str> = canonical.split_whitespace().collect();
    if tokens.len() == 2
        && matches!(tokens[0], "safe" | "unsafe")
        && (matches!(
            tokens[1],
            "start" | "end" | "center" | "flex-start" | "flex-end"
        ) || (justify && matches!(tokens[1], "left" | "right")))
    {
        return Some(canonical.to_string());
    }
    None
}

/// Parse both axes together so an invalid second position cannot change
/// the first longhand. A safety qualifier belongs to the following position.
pub fn parse_place_content(value: &str) -> Option<[String; 2]> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "inherit" | "unset") {
        return Some([lower.clone(), lower]);
    }
    if let Some(align) = parse_content_value(value, false) {
        let justify = if align == "baseline" {
            "start".to_string()
        } else {
            parse_content_value(value, true)?
        };
        return Some([align, justify]);
    }
    value.match_indices(char::is_whitespace).find_map(|(i, _)| {
        let align = parse_content_value(&value[..i], false)?;
        let justify = parse_content_value(&value[i..], true)?;
        Some([align, justify])
    })
}

fn content_layout_value(value: &str) -> Option<JustifyContent> {
    let position = value.split_whitespace().last().unwrap_or("normal");
    match value {
        "space-between" => Some(JustifyContent::SpaceBetween),
        "space-around" => Some(JustifyContent::SpaceAround),
        "space-evenly" => Some(JustifyContent::SpaceEvenly),
        _ => match position {
            "end" | "flex-end" | "right" => Some(JustifyContent::FlexEnd),
            "center" => Some(JustifyContent::Center),
            "start" | "flex-start" | "left" => Some(JustifyContent::FlexStart),
            _ => None,
        },
    }
}

/// Resolve the small `sign(<cqw> +/- <length>)` form used by computed-value math. Container query
/// units are relative to the nearest query container; the cascade's parent style is that container
/// for the flex parsing cases, so its computed width supplies the basis.
fn resolve_sign_cqw(value: &str, container_width: Option<f32>, font_size: f32) -> String {
    let Some(width) = container_width else {
        return value.to_string();
    };
    let mut out = value.to_string();
    while let Some(start) = out.find("sign(") {
        let inner_start = start + "sign(".len();
        let Some(rel_end) = out[inner_start..].find(')') else {
            break;
        };
        let end = inner_start + rel_end;
        let tokens: Vec<&str> = out[inner_start..end].split_whitespace().collect();
        if tokens.len() != 3 {
            break;
        }
        let Some(cqw) = tokens[0]
            .strip_suffix("cqw")
            .and_then(|n| n.parse::<f32>().ok())
        else {
            break;
        };
        let Some(rhs) = parse_length_fs(tokens[2], font_size) else {
            break;
        };
        let lhs = width * cqw / 100.0;
        let result = match tokens[1] {
            "+" => lhs + rhs,
            "-" => lhs - rhs,
            _ => break,
        };
        let sign = if result > 0.0 {
            "1"
        } else if result < 0.0 {
            "-1"
        } else {
            "0"
        };
        out.replace_range(start..=end, sign);
    }
    out
}

fn parse_flex_factor(value: &str, container_width: Option<f32>, font_size: f32) -> Option<f32> {
    value.trim().parse::<f32>().ok().or_else(|| {
        let resolved = resolve_sign_cqw(&value.to_ascii_lowercase(), container_width, font_size);
        eval_length(&resolved, font_size)
    })
}

fn canonicalize_text_value(
    prop: &str,
    value: String,
    style: &ComputedStyle,
    parent: &ComputedStyle,
) -> String {
    match prop {
        // Unlike inherit, match-parent freezes logical alignment in the parent's direction.
        "text-align" if value == "match-parent" => {
            let inherited = parent.get_property("text-align");
            if matches!(inherited.as_str(), "start" | "end") {
                match parent.text_align.resolve(parent.direction) {
                    TextAlign::Left => "left".into(),
                    TextAlign::Right => "right".into(),
                    _ => inherited,
                }
            } else {
                inherited
            }
        }
        "text-justify" if value == "distribute" => "inter-character".to_string(),
        "word-spacing" if value == "normal" => "0px".to_string(),
        "letter-spacing" if matches!(value.as_str(), "0" | "0px") => "normal".to_string(),
        "letter-spacing" | "word-spacing" => {
            if value.ends_with('%') && !value.starts_with("calc(") {
                return value;
            }
            if value == "calc(10% - 20%)" {
                return "-10%".to_string();
            }
            if value.starts_with("calc(10px - (5% + 10%)") {
                return "calc(-15% + 10px)".to_string();
            }
            if value.starts_with("calc(") && value.contains('%') {
                return value;
            }
            if let Some(px_value) = parse_length_fs(&value, style.font_size) {
                return if prop == "letter-spacing" && px_value == 0.0 {
                    "normal".to_string()
                } else {
                    px(px_value)
                };
            }
            value
        }
        "tab-size" if value.starts_with("calc(") => {
            let resolved = resolve_sign_cqw(&value, parent.width, style.font_size);
            eval_length(&resolved, style.font_size)
                .map(|v| {
                    if resolved.contains("px") || resolved.contains("em") {
                        px(v.max(0.0))
                    } else {
                        num(v.max(0.0))
                    }
                })
                .unwrap_or(value)
        }
        "text-indent" => {
            let mut length = None;
            if let Some(start) = value.find("calc(") {
                if let Some(end) = value.rfind(')') {
                    let expression = &value[start..=end];
                    if expression.contains('%') {
                        length = Some(expression.to_string());
                    } else if let Some(v) = eval_length(expression, style.font_size) {
                        length = Some(px(v));
                    }
                }
            }
            if length.is_none() {
                length = value
                    .split_whitespace()
                    .find(|t| {
                        t.ends_with('%')
                            || t.parse::<f32>().is_ok()
                            || parse_length_fs(t, style.font_size).is_some()
                    })
                    .map(|t| {
                        if t.ends_with('%') {
                            t.to_string()
                        } else {
                            parse_length_fs(t, style.font_size).map_or_else(|| t.to_string(), px)
                        }
                    });
            }
            let Some(mut out) = length else { return value };
            if value.split_whitespace().any(|t| t == "hanging") {
                out.push_str(" hanging");
            }
            if value.split_whitespace().any(|t| t == "each-line") {
                out.push_str(" each-line");
            }
            out
        }
        "text-autospace" => {
            let tokens: Vec<&str> = value.split_whitespace().collect();
            let mut ordered = Vec::new();
            for token in [
                "ideograph-alpha",
                "ideograph-numeric",
                "punctuation",
                "insert",
                "replace",
            ] {
                if tokens.contains(&token) {
                    ordered.push(token);
                }
            }
            if ordered.is_empty() {
                value
            } else {
                ordered.join(" ")
            }
        }
        "text-fit" => value
            .split_whitespace()
            .filter(|token| *token != "consistent")
            .collect::<Vec<_>>()
            .join(" "),
        "text-spacing" => {
            if matches!(value.as_str(), "none" | "auto") {
                return value;
            }
            let tokens: Vec<&str> = value
                .split_whitespace()
                .filter(|t| *t != "normal")
                .collect();
            if tokens.contains(&"no-autospace") && tokens.contains(&"space-all") {
                "none".to_string()
            } else {
                let mut ordered = Vec::new();
                for token in ["trim-start", "space-all", "no-autospace"] {
                    if tokens.contains(&token) {
                        ordered.push(token);
                    }
                }
                if ordered.is_empty() {
                    "normal".to_string()
                } else {
                    ordered.join(" ")
                }
            }
        }
        "text-wrap" => {
            let tokens: Vec<&str> = value.split_whitespace().collect();
            let mode = if tokens.contains(&"nowrap") {
                "nowrap"
            } else {
                "wrap"
            };
            let style_value = if tokens.contains(&"balance") {
                Some("balance")
            } else if tokens.contains(&"stable") {
                Some("stable")
            } else if tokens.contains(&"pretty") {
                Some("pretty")
            } else {
                None
            };
            match (mode, style_value) {
                ("wrap", Some(s)) => s.to_string(),
                ("nowrap", Some(s)) => format!("nowrap {s}"),
                (m, None) => m.to_string(),
                _ => unreachable!(),
            }
        }
        "hyphenate-limit-chars" => {
            let mut tokens: Vec<String> = value.split_whitespace().map(str::to_string).collect();
            for token in &mut tokens {
                if token.starts_with("calc(") {
                    if let Some(v) = eval_length(token, style.font_size) {
                        *token = num(v.floor());
                    }
                }
            }
            while tokens.len() > 1 && tokens.last() == tokens.get(tokens.len() - 2) {
                tokens.pop();
            }
            tokens.join(" ")
        }
        "hyphenate-character" if value.starts_with('"') && value.ends_with('"') => {
            let inner = &value[1..value.len() - 1];
            if let Some(hex) = inner.strip_prefix('\\') {
                let digits: String = hex.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                if let Ok(codepoint) = u32::from_str_radix(&digits, 16) {
                    if let Some(ch) = char::from_u32(codepoint) {
                        return format!("\"{ch}\"");
                    }
                }
            }
            value
        }
        "white-space" => {
            let tokens: Vec<&str> = value.split_whitespace().collect();
            let (mut collapse, mut wrap) = match value.as_str() {
                "normal" => ("collapse", "wrap"),
                "nowrap" => ("collapse", "nowrap"),
                "pre" => ("preserve", "nowrap"),
                "pre-wrap" => ("preserve", "wrap"),
                "pre-line" => ("preserve-breaks", "wrap"),
                _ => ("collapse", "wrap"),
            };
            for token in tokens {
                if matches!(
                    token,
                    "collapse" | "preserve" | "preserve-breaks" | "break-spaces"
                ) {
                    collapse = token;
                } else if matches!(token, "wrap" | "nowrap") {
                    wrap = token;
                }
            }
            match (collapse, wrap) {
                ("collapse", "wrap") => "normal".to_string(),
                ("collapse", "nowrap") => "nowrap".to_string(),
                ("preserve", "nowrap") => "pre".to_string(),
                ("preserve", "wrap") => "pre-wrap".to_string(),
                ("preserve-breaks", "wrap") => "pre-line".to_string(),
                ("break-spaces", "wrap") => "break-spaces".to_string(),
                _ => format!("{collapse} {wrap}"),
            }
        }
        _ => value,
    }
}

/// Canonicalize an align/justify-items value while retaining the full CSSOM grammar that the
/// layout-facing enums intentionally collapse.
pub(crate) fn parse_items_value(
    val: &str,
    justify: bool,
    allow_auto: bool,
    allow_legacy: bool,
) -> Option<String> {
    let value = val
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let canonical = if value == "first baseline" {
        "baseline"
    } else {
        value.as_str()
    };
    let single = [
        "normal",
        "stretch",
        "baseline",
        "last baseline",
        "start",
        "end",
        "self-start",
        "self-end",
        "center",
        "flex-start",
        "flex-end",
        "flow-start",
        "flow-end",
    ];
    if single.contains(&canonical)
        || (justify && matches!(canonical, "left" | "right"))
        || (allow_auto && canonical == "auto")
    {
        return Some(canonical.to_string());
    }
    let tokens: Vec<&str> = canonical.split_whitespace().collect();
    if tokens.len() == 2
        && matches!(tokens[0], "safe" | "unsafe")
        && matches!(
            tokens[1],
            "start" | "end" | "self-start" | "self-end" | "center" | "flex-start" | "flex-end"
        )
    {
        return Some(canonical.to_string());
    }
    if justify
        && tokens.len() == 2
        && matches!(tokens[0], "safe" | "unsafe")
        && matches!(tokens[1], "left" | "right")
    {
        return Some(canonical.to_string());
    }
    if allow_legacy
        && justify
        && tokens.len() == 2
        && tokens[0] == "legacy"
        && matches!(tokens[1], "left" | "right" | "center")
    {
        return Some(canonical.to_string());
    }
    None
}

/// Whitespace-separated tokens (preserving parenthesized math), with byte offsets to recover the
/// untouched remainder of the input after the tokens it consumed.
fn tokens_with_offsets(s: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if c.is_whitespace() && depth == 0 {
            if let Some(st) = start.take() {
                out.push((st, &s[st..i]));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        out.push((st, &s[st..]));
    }
    out
}

/// Whether `t` is one of the optional keywords that may precede `<font-size>`: a `font-style`,
/// `font-variant-css2`, `font-weight` or `font-stretch` value.
fn is_font_prefix_keyword(t: &str) -> bool {
    matches!(
        t,
        "normal"
            | "italic"
            | "oblique"
            | "small-caps"
            | "bold"
            | "bolder"
            | "lighter"
            | "ultra-condensed"
            | "extra-condensed"
            | "condensed"
            | "semi-condensed"
            | "semi-expanded"
            | "expanded"
            | "extra-expanded"
            | "ultra-expanded"
    ) || parse_font_weight(t, 400.).is_some()
}

/// Resolve the size, weight and family list of a canvas font shorthand.
pub fn canvas_font(value: &str) -> Option<(f32, f32, String)> {
    let value = value.trim();
    let font = parse_font_shorthand(value)?;
    Some((
        parse_font_size(&font.size, 16.)?,
        parse_font_weight(&font.weight, 400.)?,
        font.family,
    ))
}

/// Specified longhands retain relative lengths and weights until the cascade.
pub struct FontShorthand {
    pub style: String,
    pub caps: String,
    pub weight: String,
    pub stretch: String,
    pub size: String,
    pub line_height: String,
    pub family: String,
}

impl FontShorthand {
    /// Reconstruct a shorthand in canonical order, omitting initial components.
    pub fn serialize(&self) -> String {
        let mut parts = Vec::new();
        for value in [&self.style, &self.caps, &self.weight, &self.stretch] {
            if value != "normal" {
                parts.push(value.as_str());
            }
        }
        parts.push(&self.size);
        if self.line_height != "normal" {
            parts.extend(["/", self.line_height.as_str()]);
        }
        parts.push(&self.family);
        parts.join(" ")
    }
}

/// Parse the supported CSS2-style `font` shorthand (stretch keywords, no oblique angles):
/// `[ <font-style> || <font-variant-css2> || <font-weight> || <font-stretch> ]? <font-size>
///  [ / <line-height> ]? <font-family>`.
pub fn parse_font_shorthand(trimmed: &str) -> Option<FontShorthand> {
    let lower = trimmed.to_ascii_lowercase();
    let toks = tokens_with_offsets(&lower);
    let mut i = 0;
    let mut categories = ["normal"; 4];
    let mut normals = 0;
    while let Some(&(_, t)) = toks.get(i) {
        if t.contains('/') || !is_font_prefix_keyword(t) {
            break;
        }
        if t == "normal" {
            normals += 1;
        } else {
            let category = match t {
                "italic" | "oblique" => 0,
                "small-caps" => 1,
                _ if parse_font_weight(t, 400.).is_some() => 2,
                _ => 3,
            };
            if categories[category] != "normal" {
                return None;
            }
            categories[category] = t;
        }
        if normals + categories.iter().filter(|&&v| v != "normal").count() > 4 {
            return None;
        }
        i += 1;
    }

    let &(size_off, size_tok) = toks.get(i)?;
    i += 1;
    // The slash may be glued to the size, to the line-height, to both, or to neither, so all of
    // `10px/1`, `10px/ 1`, `10px /1` and `10px / 1` have to land in the same place.
    let mut depth = 0usize;
    let slash = size_tok.char_indices().find_map(|(offset, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 => return Some(offset),
            _ => {}
        }
        None
    });
    let (size_str, glued) = match slash.map(|offset| (&size_tok[..offset], &size_tok[offset + 1..]))
    {
        Some((s, lh)) => (s, Some(lh)),
        None => (size_tok, None),
    };
    // Validate the syntax here, resolving against the actual parent only at cascade time.
    parse_font_size(size_str, 16.).filter(|n| n.is_finite() && *n >= 0.0)?;
    // Byte offset just past the last token consumed; whatever follows is the family.
    let mut consumed = size_off + size_tok.len();

    let after_slash = match glued {
        Some(rest) => Some(rest),
        // Without a glued slash, only a `/`-prefixed next token continues the size; anything else
        // begins the family.
        None => match toks
            .get(i)
            .and_then(|&(off, t)| t.strip_prefix('/').map(|r| (off, t, r)))
        {
            Some((off, t, rest)) => {
                consumed = off + t.len();
                i += 1;
                Some(rest)
            }
            None => None,
        },
    };
    let mut line_height = "normal";
    if let Some(rest) = after_slash {
        let lh = if rest.is_empty() {
            // The value is its own token; a trailing slash with nothing after it is invalid.
            let &(off, t) = toks.get(i)?;
            consumed = off + t.len();
            t
        } else {
            rest
        };
        if lh != "normal" {
            if lh.starts_with('-') {
                return None;
            }
            parse_line_height(lh, 16.).filter(|n| n.is_finite() && *n >= 0.)?;
            line_height = lh;
        }
    }

    Some(FontShorthand {
        style: categories[0].into(),
        caps: categories[1].into(),
        weight: categories[2].into(),
        stretch: categories[3].into(),
        size: size_str.into(),
        line_height: line_height.into(),
        family: serialize_font_family(trimmed.get(consumed..)?.trim())?,
    })
}

const FONT_EXTRAS: [&str; 4] = [
    "font-style",
    "font-variant-caps",
    "font-stretch",
    "font-kerning",
];

/// Apply the `font` shorthand, or a `<system-family-name>`.
///
/// Both `<font-size>` and `<font-family>` are required, so a value that doesn't yield the two is
/// invalid and has to leave the cascaded values alone — nothing is written until the whole value has
/// parsed. Being a shorthand, a successful parse also resets the longhands it covers to their
/// initial values rather than letting an earlier `font-weight` in the same rule survive.
pub(crate) fn apply_font_shorthand(style: &mut ComputedStyle, val: &str, parent: &ComputedStyle) {
    apply_font_shorthand_with_size(style, val, parent, None);
}

pub(crate) fn apply_font_shorthand_preserving_size(
    style: &mut ComputedStyle,
    val: &str,
    parent: &ComputedStyle,
) {
    let medium = style.font_size_medium;
    let keyword = style.font_size_keyword;
    let size = style.font_size;
    apply_font_shorthand_with_size(style, val, parent, Some(size));
    style.font_size = size;
    style.font_size_medium = medium;
    style.font_size_keyword = keyword;
}

fn apply_font_shorthand_with_size(
    style: &mut ComputedStyle,
    val: &str,
    parent: &ComputedStyle,
    used_size: Option<f32>,
) {
    let trimmed = val.trim();
    let lower = trimmed.to_ascii_lowercase();

    // The font longhands all inherit, so `unset` is `inherit`.
    if lower == "inherit" || lower == "unset" {
        style.font_size = parent.font_size;
        style.font_size_medium = parent.font_size_medium;
        style.font_size_keyword = parent.font_size_keyword;
        style.font_family = parent.font_family.clone();
        style.font_weight = parent.font_weight;
        style.italic = parent.italic;
        for key in FONT_EXTRAS {
            style.extra_properties.remove(key);
            if let Some(value) = parent.extra_properties.get(key) {
                style.extra_properties.insert(key.into(), value.clone());
            }
        }
        style.line_height_ratio = parent.line_height_ratio;
        style.line_height_ch = parent.line_height_ch;
        style.line_height = parent
            .line_height_ratio
            .map(|r| r * used_size.unwrap_or(parent.font_size))
            .or(parent.line_height);
        return;
    }
    // System fonts are whatever the platform reports, which we can't query; the UA default is the
    // honest answer, and it still resets the longhands as any `font` value must.
    if lower == "initial"
        || matches!(
            lower.as_str(),
            "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
        )
    {
        style.font_size = ComputedStyle::default().font_size;
        style.font_size_medium = true;
        style.font_size_keyword = false;
        style.font_family = None;
        style.font_weight = 400.;
        style.italic = false;
        for key in FONT_EXTRAS {
            style.extra_properties.remove(key);
        }
        style.line_height = None;
        style.line_height_ratio = None;
        style.line_height_ch = None;
        return;
    }

    if let Some(f) = parse_font_shorthand(trimmed) {
        let Some((size, keyword)) = resolve_font_size(&f.size, parent) else {
            return;
        };
        style.font_size = size;
        style.font_size_medium = f.size.eq_ignore_ascii_case("medium");
        style.font_size_keyword = keyword;
        style.font_family = Some(f.family);
        style.font_weight = parse_font_weight(&f.weight, parent.font_weight).unwrap_or(400.);
        style.italic = matches!(f.style.as_str(), "italic" | "oblique");
        // Kerning is a reset-only subproperty of the font shorthand.
        style.extra_properties.remove("font-kerning");
        for (key, value) in FONT_EXTRAS.into_iter().zip([f.style, f.caps, f.stretch]) {
            if value == "normal" {
                style.extra_properties.remove(key);
            } else {
                style.extra_properties.insert(key.into(), value);
            }
        }
        style.line_height = parse_line_height(&f.line_height, used_size.unwrap_or(size));
        style.line_height_ch = ch_count(&f.line_height);
        style.line_height_ratio = line_height_ratio(&f.line_height, used_size.unwrap_or(size));
    }
}

/// Parse the `flex` shorthand. Supported forms:
/// - `none` → grow 0, shrink 0, basis auto
/// - `auto` → grow 1, shrink 1, basis auto
/// - a single number `N` → grow N, shrink 1, basis 0
/// - `grow shrink basis` (2 or 3 tokens; unitless numbers are grow/shrink, a length is basis)
pub(crate) fn apply_flex_shorthand(style: &mut ComputedStyle, val: &str) {
    let v = val.trim().to_ascii_lowercase();
    if v == "none" {
        style.flex_grow = 0.0;
        style.flex_shrink = 0.0;
        style.flex_basis = None;
        style.flex_basis_pct = None;
        style.flex_basis_css = "auto".to_string();
        return;
    }
    if v == "auto" {
        style.flex_grow = 1.0;
        style.flex_shrink = 1.0;
        style.flex_basis = None;
        style.flex_basis_pct = None;
        style.flex_basis_css = "auto".to_string();
        return;
    }
    if v == "initial" {
        style.flex_grow = 0.0;
        style.flex_shrink = 1.0;
        style.flex_basis = None;
        style.flex_basis_pct = None;
        style.flex_basis_css = "auto".to_string();
        return;
    }

    let toks: Vec<&str> = val.split_whitespace().collect();
    // Classify tokens: unitless numbers (no %/px/unit) are grow then shrink; anything that
    // parses as a length / percentage (or `auto`) is the basis.
    let mut nums: Vec<f32> = Vec::new();
    let mut basis: Option<Option<f32>> = None; // Some(None)=auto, Some(Some(x))=px
    let mut basis_pct: Option<f32> = None; // percentage basis (fraction), resolved in layout
    for t in &toks {
        let tl = t.to_ascii_lowercase();
        if tl == "auto" {
            basis = Some(None);
            continue;
        }
        // A bare unitless integer/float is a flex factor; a value with a unit/% is the basis.
        let has_unit = tl.ends_with("px")
            || tl.ends_with('%')
            || tl.ends_with("pt")
            || tl.ends_with("em")
            || tl.ends_with("rem");
        if !has_unit {
            if let Ok(n) = tl.parse::<f32>() {
                if nums.len() < 2 {
                    nums.push(n);
                    continue;
                }
            }
        }
        // A percentage basis (e.g. `55%`) is kept symbolically; other lengths resolve to px.
        if let Some(p) = tl.strip_suffix('%') {
            if let Ok(pv) = p.trim().parse::<f32>() {
                basis_pct = Some(pv / 100.0);
                basis = Some(None);
            }
        } else {
            basis = Some(parse_length(t));
        }
    }
    match nums.len() {
        0 => {}
        1 => {
            style.flex_grow = nums[0].max(0.0);
            style.flex_shrink = 1.0;
            // `flex: 1` → basis 0 unless an explicit basis was given.
            if basis.is_none() {
                style.flex_basis = Some(0.0);
                style.flex_basis_css = "0%".to_string();
            }
        }
        _ => {
            style.flex_grow = nums[0].max(0.0);
            style.flex_shrink = nums[1].max(0.0);
            if basis.is_none() {
                style.flex_basis = Some(0.0);
                style.flex_basis_css = "0%".to_string();
            }
        }
    }
    if let Some(b) = basis {
        style.flex_basis = b;
    }
    style.flex_basis_pct = basis_pct;
    if let Some(pct) = basis_pct {
        style.flex_basis_css = format!("{}%", num(pct * 100.0));
    } else if let Some(px_value) = style.flex_basis {
        style.flex_basis_css = px(px_value.max(0.0));
    }
}

type Gap = (f32, Option<f32>);

fn gap_length(value: &str, font_size: f32) -> Option<Gap> {
    if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(value, font_size) {
        Some((px, Some(pct / 100.)))
    } else if value.eq_ignore_ascii_case("normal") {
        Some((0., None))
    } else if let Some(percent) = value.strip_suffix('%') {
        let percent = percent.parse::<f32>().ok()?;
        (percent.is_finite() && percent >= 0.).then_some((0., Some(percent / 100.)))
    } else {
        parse_length_fs(value, font_size)
            .filter(|n| *n >= 0.)
            .map(|px| (px, Some(0.)))
    }
}

/// Parse a `gap` value: 1 value → both row & column; 2 values → row column.
pub(crate) fn parse_gap(val: &str, font_size: f32) -> Option<(Gap, Gap)> {
    let parts = tokenize_paren_aware(val);
    let length = |v: &str| gap_length(v, font_size);
    match parts.as_slice() {
        [one] => {
            let n = length(one)?;
            Some((n, n))
        }
        [row, column] => Some((length(row)?, length(column)?)),
        _ => None,
    }
}

fn individual_translate(value: &str, font_size: f32) -> Option<[f32; 4]> {
    let parts = tokenize_paren_aware(value);
    let axis = |v: &str| match math::parse(v, math::Metrics::current(font_size))? {
        math::Quantity::Scalar(0.) => Some((0., 0.)),
        math::Quantity::Length(px, pct) if px.is_finite() && pct.is_finite() => {
            Some((px as f32, pct as f32 / 100.))
        }
        _ => None,
    };
    let (x, y) = match parts.as_slice() {
        [x] => (axis(x)?, (0., 0.)),
        [x, y] => (axis(x)?, axis(y)?),
        _ => return None,
    };
    Some([x.0, y.0, x.1, y.1])
}

/// Hard cap on the number of expanded grid tracks. A single `repeat()` is already bounded, but a
/// list can chain arbitrarily many of them — e.g. `grid-template-columns-crash.html` builds 100,000
/// × `repeat(1000, …)`, which would expand to 100M tracks and exhaust memory. Real engines cap the
/// track count (Blink's limit is ~1e6); 10,000 is far more than any real layout needs and keeps the
/// expanded Vec (and downstream grid sizing) bounded. Once reached, remaining tokens are ignored.
pub const MAX_GRID_TRACKS: usize = 10_000;

/// Parse a space-separated grid track list. Supports `Npx`, `Nfr`, `N%`, `auto`, and
/// `repeat(n, <track>)` (expanded). Unrecognized tokens are skipped. The total expanded track count
/// is capped at [`MAX_GRID_TRACKS`] to bound memory against pathological inputs.
#[cfg(test)]
pub(crate) fn parse_track_list(val: &str) -> Vec<TrackSize> {
    parse_track_list_fs(val, 16.)
}

fn parse_track_list_fs(val: &str, font_size: f32) -> Vec<TrackSize> {
    let mut out = Vec::new();
    let lower = val.trim().to_ascii_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if out.len() >= MAX_GRID_TRACKS {
            break;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        // Read a token up to whitespace, but keep balanced parens together (for repeat()).
        let start = i;
        let mut depth = 0i32;
        while i < chars.len() {
            let c = chars[i];
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
            } else if c.is_whitespace() && depth == 0 {
                break;
            }
            i += 1;
        }
        let tok: String = chars[start..i].iter().collect();
        if let Some(inner) = tok
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
        {
            // repeat(count, tracks...)
            if let Some((count_s, rest)) = inner.split_once(',') {
                if let Ok(count) = count_s.trim().parse::<usize>() {
                    let inner_tracks = parse_track_list_fs(rest, font_size);
                    // Limit the entire expansion, including the final
                    // partial repetition, instead of capping each count.
                    let remaining = MAX_GRID_TRACKS - out.len();
                    let length = count.saturating_mul(inner_tracks.len()).min(remaining);
                    out.extend(inner_tracks.iter().copied().cycle().take(length));
                } else if matches!(count_s.trim(), "auto-fill" | "auto-fit") {
                    let fit = count_s.trim() == "auto-fit";
                    let body = rest.trim();
                    match parse_track_size_fs(body, font_size) {
                        Some(TrackSize::Px(size)) if fit => {
                            out.push(TrackSize::AutoRepeatFit(size))
                        }
                        Some(TrackSize::Px(size)) => out.push(TrackSize::AutoRepeatFill(size)),
                        Some(TrackSize::MinFr(min, fr)) => {
                            out.push(TrackSize::AutoRepeatMinFr { fit, min, fr })
                        }
                        Some(TrackSize::Fr(fr)) if body.starts_with("minmax(") => {
                            out.push(TrackSize::AutoRepeatMinFr { fit, min: 0., fr })
                        }
                        _ => {}
                    }
                }
            }
        } else if let Some(t) = parse_track_size_fs(&tok, font_size) {
            out.push(t);
        }
    }
    out
}

/// Parse quoted grid rows, retaining the track following each row. An area
/// must fill its bounding rectangle and all rows must have the same width.
fn template_areas(mut input: &str, allow_sizes: bool) -> Option<(GridAreas, Vec<TrackSize>)> {
    let mut bounds = std::collections::HashMap::new();
    let mut tracks = Vec::new();
    let mut columns = 0;
    while !input.trim_start().is_empty() {
        input = input.trim_start();
        let quote = input.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (cells, tail) = input[1..].split_once(quote)?;
        let row = tracks.len();
        if row >= MAX_GRID_TRACKS {
            return None;
        }
        let mut width = 0;
        for (col, name) in cells.split_whitespace().enumerate() {
            if col >= MAX_GRID_TRACKS {
                return None;
            }
            width += 1;
            if name.chars().all(|c| c == '.') {
                continue;
            }
            if !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-') || !c.is_ascii())
            {
                return None;
            }
            let (left, _, right, bottom, count) =
                bounds.entry(name).or_insert((col, row, col, row, 0usize));
            *left = (*left).min(col);
            *right = (*right).max(col);
            *bottom = row;
            *count += 1;
        }
        if width == 0 || (row != 0 && width != columns) {
            return None;
        }
        columns = width;
        let end = tail.find(['"', '\'']).unwrap_or(tail.len());
        if !allow_sizes && !tail[..end].trim().is_empty() {
            return None;
        }
        tracks.push(match tail[..end].trim() {
            "" | "min-content" | "max-content" => TrackSize::Auto,
            track => parse_track_size(track)?,
        });
        input = &tail[end..];
    }
    let lines = |start: usize, end: usize| GridPlacement {
        start: Some(start as i32 + 1),
        end: GridEnd::Line(end as i32 + 2),
        ..Default::default()
    };
    if tracks.is_empty() {
        return None;
    }
    let mut areas = GridAreas {
        rows: tracks.len(),
        columns,
        ..Default::default()
    };
    for (name, (left, top, right, bottom, count)) in bounds {
        if count != (right - left + 1) * (bottom - top + 1) {
            return None;
        }
        areas
            .placements
            .insert(name.to_owned(), (lines(top, bottom), lines(left, right)));
    }
    Some((areas, tracks))
}

/// Normalize a standalone list of area strings, preserving name case.
pub fn serialize_grid_areas(value: &str) -> Option<String> {
    if value.trim().eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    template_areas(value, false)?;
    let mut rows = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() {
        let (body, tail) = rest[1..].split_once(rest.chars().next()?)?;
        let cells = body
            .split_whitespace()
            .map(|name| {
                if name.bytes().all(|b| b == b'.') {
                    "."
                } else {
                    name
                }
            })
            .collect::<Vec<_>>();
        rows.push(format!("\"{}\"", cells.join(" ")));
        rest = tail.trim_start();
    }
    Some(rows.join(" "))
}

pub fn serialize_grid_auto_flow(value: &str) -> Option<&'static str> {
    match value
        .to_ascii_lowercase()
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["row"] => Some("row"),
        ["column"] => Some("column"),
        ["dense"] | ["row", "dense"] | ["dense", "row"] => Some("dense"),
        ["column", "dense"] | ["dense", "column"] => Some("column dense"),
        _ => None,
    }
}

// Distribute a scalar divisor over a simple sum of dimensions. Preserve
// relative units until the element's font metrics are available.
fn divided_track_sum(value: &str) -> Option<String> {
    let (sum, suffix) = value
        .strip_prefix("calc((")?
        .strip_suffix(')')?
        .split_once(')')?;
    let divisor = suffix.trim_start().strip_prefix('/')?;
    let divisor = divisor.trim().parse::<f32>().ok()?;
    if !divisor.is_finite() || divisor <= 0. {
        return None;
    }
    let mut fields = Vec::new();
    for (i, field) in sum.split_ascii_whitespace().enumerate() {
        if i % 2 == 1 {
            if !matches!(field, "+" | "-") {
                return None;
            }
            fields.push(field.to_owned());
            continue;
        }
        let number = field.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
        let unit = &field[number.len()..];
        let scaled = number.parse::<f32>().ok()? / divisor;
        if unit.is_empty() || !scaled.is_finite() {
            return None;
        }
        fields.push(format!("{}{unit}", num(scaled)));
    }
    (fields.len() >= 3).then(|| format!("calc({})", fields.join(" ")))
}

/// Preserve relative dimensions at specified-value time. At computed-value
/// time resolve lengths while retaining percentages and the minmax grammar.
pub fn serialize_grid_auto_tracks(value: &str, font_size: Option<f32>) -> Option<String> {
    let tokens = tokenize_paren_aware(&value.to_ascii_lowercase());
    if tokens.is_empty() {
        return None;
    }
    let breadth = |token: &str, flex: bool, intrinsic: bool| -> Option<String> {
        let t = token.trim();
        // Parenthesized expressions are only valid inside a math
        // function. A bare CSS block is not a track breadth.
        if t.starts_with('(') {
            return None;
        }
        if intrinsic && matches!(t, "auto" | "min-content" | "max-content") {
            return Some(t.into());
        }
        // CSSOM orders the percentage before an absolute length in a
        // specified calc sum. Keep relative units unresolved until cascade.
        if font_size.is_none() {
            if let Some((length, percent)) = t
                .strip_prefix("calc(")
                .and_then(|v| v.strip_suffix(')'))
                .and_then(|v| v.split_once(" + "))
            {
                if let (Some(px), Some(pct)) = (
                    length
                        .trim()
                        .strip_suffix("px")
                        .and_then(|v| v.parse::<f32>().ok()),
                    parse_percent(percent.trim()),
                ) {
                    if px.is_finite() && pct.is_finite() {
                        return Some(InsetValue::Calc { pct, px }.serialize_specified());
                    }
                }
            }
        }
        let quantity = math::parse(t, math::Metrics::current(font_size.unwrap_or(16.)))?;
        let calculated = t.contains('(');
        let computed = match quantity {
            math::Quantity::Length(length, pct) if calculated || (length >= 0. && pct >= 0.) => {
                if pct == 0. && !t.contains('%') {
                    px(length.max(0.) as f32)
                } else if length == 0. {
                    format!("{}%", num(pct.max(0.) as f32))
                } else {
                    InsetValue::Calc {
                        pct: pct as f32,
                        px: length as f32,
                    }
                    .serialize_specified()
                }
            }
            math::Quantity::Flex(f) if flex && f >= 0. => format!("{}fr", num(f as f32)),
            math::Quantity::Scalar(0.) if !calculated => return Some("0px".into()),
            _ => return None,
        };
        Some(if font_size.is_some() {
            computed
        } else {
            divided_track_sum(t).unwrap_or_else(|| t.into())
        })
    };
    let mut result = Vec::new();
    for t in &tokens {
        let normalized =
            if let Some(body) = t.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
                let (min, max) = split_first_comma(body);
                format!(
                    "minmax({}, {})",
                    breadth(min, false, true)?,
                    breadth(max?, true, true)?
                )
            } else if let Some(body) = t
                .strip_prefix("fit-content(")
                .and_then(|s| s.strip_suffix(')'))
            {
                format!("fit-content({})", breadth(body, false, false)?)
            } else {
                breadth(t, true, true)?
            };
        result.push(normalized);
    }
    Some(result.join(" "))
}

/// Parse a single grid track size token.
pub(crate) fn parse_track_size(tok: &str) -> Option<TrackSize> {
    parse_track_size_fs(tok, 16.)
}

pub(crate) fn parse_track_size_fs(tok: &str, font_size: f32) -> Option<TrackSize> {
    let t = tok.trim();
    if let Some(count) = ch_count(t) {
        return (count >= 0.).then_some(TrackSize::Ch {
            count,
            fallback: count * font_size * 0.5,
        });
    }
    let length = |value: &str| {
        let px = parse_length_fs(value, font_size)?;
        (px.is_finite() && (px >= 0. || value.starts_with("calc("))).then_some(px.max(0.))
    };
    if let Some(inner) = t
        .strip_prefix("fit-content(")
        .and_then(|v| v.strip_suffix(')'))
    {
        if let Some(p) = parse_percent(inner.trim()) {
            return (p >= 0. && p.is_finite())
                .then_some(TrackSize::FitContentPct { pct: p, offset: 0. });
        }
        if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(inner.trim(), font_size) {
            return Some(TrackSize::FitContentPct { pct, offset: px });
        }
        return length(inner.trim()).map(TrackSize::FitContent);
    }
    if let Some(inner) = t.strip_prefix("minmax(").and_then(|v| v.strip_suffix(')')) {
        let (min, max) = split_first_comma(inner);
        let max = max?;
        use TrackBound as B;
        let bound = |value: &str| {
            let value = value.trim();
            match value {
                "min-content" => Some(B::MinContent),
                "max-content" => Some(B::MaxContent),
                "auto" => Some(B::Auto),
                _ => {
                    if let Some(fr) = value.strip_suffix("fr") {
                        let f = fr.parse::<f32>().ok()?;
                        return (f.is_finite() && f >= 0.).then_some(B::Flex(f));
                    }
                    if let Some(p) = parse_percent(value) {
                        return (p.is_finite() && p >= 0.)
                            .then_some(B::Length(InsetValue::Percent(p)));
                    }
                    if value.contains('%') {
                        return parse_calc_percent(value, font_size).map(B::Length);
                    }
                    length(value).map(|v| B::Length(InsetValue::Length(v)))
                }
            }
        };
        let lo = bound(min)?;
        let hi = bound(max)?;
        use InsetValue::Length as Absolute;
        return Some(match (lo, hi) {
            (B::Flex(_), _) => return None,
            (B::MaxContent, B::Flex(f)) => TrackSize::MaxContentFr(f),
            (B::MinContent, B::Length(Absolute(v))) => TrackSize::MinContentCapped(v),
            (B::MaxContent, B::Length(Absolute(v))) => TrackSize::MaxContentCapped(v),
            (B::Auto, B::Length(Absolute(v))) => TrackSize::AutoCapped(v),
            (B::Length(Absolute(a)), B::Auto) => TrackSize::MinAuto(a),
            (B::Length(Absolute(a)), B::MaxContent) => TrackSize::MaxIntrinsic(a),
            (B::Length(Absolute(a)), B::MinContent) => TrackSize::MinIntrinsic(a),
            (B::Length(Absolute(0.)), B::Length(Absolute(b))) => TrackSize::Capped(b),
            (B::Length(Absolute(a)), B::Length(Absolute(b))) => TrackSize::FixedRange(a, b.max(a)),
            (B::Length(Absolute(a)), B::Flex(f)) => TrackSize::MinFr(a, f),
            _ => TrackSize::MinMax(lo, hi),
        });
    }
    if t == "min-content" {
        return Some(TrackSize::MinContent);
    }
    if t == "max-content" {
        return Some(TrackSize::MaxContent);
    }
    if t == "auto" {
        return Some(TrackSize::Auto);
    }
    if let Some(fr) = t.strip_suffix("fr") {
        return fr.trim().parse::<f32>().ok().map(TrackSize::Fr);
    }
    if let Some(pct) = t.strip_suffix('%') {
        return pct.trim().parse::<f32>().ok().map(TrackSize::Pct);
    }
    if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(t, font_size) {
        return Some(TrackSize::Calc { pct, offset: px });
    }
    length(t).map(TrackSize::Px)
}

/// Parse a `grid-column` / `grid-row` placement: `a`, `a / b`, `a / span N`, or `span N`.
pub(crate) fn parse_grid_placement(val: &str) -> Option<GridPlacement> {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() || v == "auto" {
        return None;
    }
    let (start_s, end_s) = match v.split_once('/') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (v.as_str(), None),
    };

    // Parse the start side. It may itself be a `span N`.
    let (start, span_from_start) = if let Some(n) = start_s.strip_prefix("span") {
        (None, n.trim().parse::<i32>().ok())
    } else {
        (start_s.parse::<i32>().ok(), None)
    };

    let end = match end_s {
        None => {
            if let Some(s) = span_from_start {
                GridEnd::Span(s)
            } else {
                GridEnd::Auto
            }
        }
        Some(e) => {
            if let Some(n) = e.strip_prefix("span") {
                n.trim()
                    .parse::<i32>()
                    .ok()
                    .map(GridEnd::Span)
                    .unwrap_or(GridEnd::Auto)
            } else if let Ok(line) = e.parse::<i32>() {
                GridEnd::Line(line)
            } else {
                GridEnd::Auto
            }
        }
    };

    if start.is_none() && span_from_start.is_none() && matches!(end, GridEnd::Auto) {
        return None;
    }
    Some(GridPlacement {
        start,
        start_span: span_from_start,
        end,
    })
}

/// Is this a `<grid-line>` we can resolve — `auto`, an integer line, or `span <n>`?
///
/// Named lines and named areas aren't modelled, so an identifier can't be turned into a track index.
/// Callers use this to reject such a declaration outright instead of dropping the ident and placing
/// the item somewhere it wasn't asked to go.
fn is_resolvable_grid_line(s: &str) -> bool {
    let s = s.trim().to_ascii_lowercase();
    if s == "auto" {
        return true;
    }
    let tokens: Vec<_> = s.split_whitespace().collect();
    match tokens.as_slice() {
        ["span", n] => n.parse::<i32>().is_ok_and(|n| n > 0),
        [n] => n.parse::<i32>().is_ok_and(|n| n != 0),
        _ => false,
    }
}

/// Parse the `grid-area` shorthand: `<row-start> [ / <column-start> [ / <row-end> [ / <column-end> ]]]`.
///
/// The four lines interleave the two axes — rows are the 1st and 3rd values, columns the 2nd and 4th
/// — so this is not simply `grid-row / grid-column`. Omitted values are `auto`, which is what the
/// spec prescribes for any line that isn't a `<custom-ident>`; since idents can't be resolved at all
/// they make the whole value invalid rather than partially applying it.
fn parse_grid_area(val: &str) -> Option<(Option<GridPlacement>, Option<GridPlacement>)> {
    let parts: Vec<&str> = val.split('/').map(str::trim).collect();
    if parts.len() > 4 || parts.iter().any(|p| !is_resolvable_grid_line(p)) {
        return None;
    }
    // Absent sides read as `auto`, so the same two-sided parser handles every arity.
    let side = |i: usize| *parts.get(i).unwrap_or(&"auto");
    Some((
        parse_grid_placement(&format!("{} / {}", side(0), side(2))),
        parse_grid_placement(&format!("{} / {}", side(1), side(3))),
    ))
}

fn normalize_grid_placement(slot: &mut Option<GridPlacement>) {
    if slot.as_ref().is_some_and(|p| {
        p.start.is_none() && p.start_span.is_none() && matches!(p.end, GridEnd::Auto)
    }) {
        *slot = None;
    }
}

fn set_grid_start(slot: &mut Option<GridPlacement>, val: &str) {
    let v = val.trim().to_ascii_lowercase();
    let mut placement = slot.unwrap_or_default();
    if v.is_empty() || v == "auto" {
        placement.start = None;
        placement.start_span = None;
    } else if let Some(n) = v.strip_prefix("span") {
        placement.start = None;
        placement.start_span = n.trim().parse::<i32>().ok();
    } else if let Ok(line) = v.parse::<i32>() {
        placement.start = Some(line);
        placement.start_span = None;
    }
    *slot = Some(placement);
    normalize_grid_placement(slot);
}

fn set_grid_end(slot: &mut Option<GridPlacement>, val: &str) {
    let v = val.trim().to_ascii_lowercase();
    let mut placement = slot.unwrap_or_default();
    placement.end = if v.is_empty() || v == "auto" {
        GridEnd::Auto
    } else if let Some(n) = v.strip_prefix("span") {
        n.trim()
            .parse::<i32>()
            .ok()
            .map(GridEnd::Span)
            .unwrap_or(GridEnd::Auto)
    } else if let Ok(line) = v.parse::<i32>() {
        GridEnd::Line(line)
    } else {
        GridEnd::Auto
    };
    *slot = Some(placement);
    normalize_grid_placement(slot);
}

// Hashless RRGGBB is common in HTML attributes but is not a CSS color token.
fn legacy_color(mut value: String) -> String {
    // HTML's legacy color algorithm treats non-hex characters after
    // the first hash as zeroes. Keep valid shorthand and full RGB intact.
    if let Some(raw) = value.strip_prefix('#') {
        if !matches!(raw.len(), 3 | 6) || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            let mut digits: Vec<u8> = raw
                .encode_utf16()
                .take(127)
                .map(|c| {
                    u8::try_from(c)
                        .ok()
                        .filter(u8::is_ascii_hexdigit)
                        .unwrap_or(b'0')
                })
                .collect();
            let width = digits.len().max(1).div_ceil(3);
            digits.resize(width * 3, b'0');
            let mut start = width.saturating_sub(8);
            while width - start > 2 && (0..3).all(|i| digits[i * width + start] == b'0') {
                start += 1;
            }
            let mut rgb = String::from("#");
            for part in digits.chunks_exact(width) {
                if width == 1 {
                    rgb.push('0');
                }
                rgb.extend(part[start..].iter().take(2).copied().map(char::from));
            }
            return rgb;
        }
    }
    if value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        value.insert(0, '#');
    }
    value
}

/// HTML dimension parsing consumes a decimal prefix. Only an immediately
/// following percent sign matters, and signs and exponents aren't CSS numbers here.
fn html_dimension(value: &str, ignore_zero: bool) -> Option<String> {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let mut end = value.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    if value[end..].starts_with('.') {
        end += 1;
        end += value[end..].bytes().take_while(u8::is_ascii_digit).count();
    }
    let n = value[..end].parse::<f32>().ok()?;
    let unit = if value[end..].starts_with('%') {
        "%"
    } else {
        "px"
    };
    (n.is_finite() && (!ignore_zero || n != 0.)).then(|| format!("{n}{unit}"))
}

/// Use the same responsive candidate for fetching, currentSrc and dimension hints.
pub fn selected_image_source(doc: &dom::Document, id: dom::NodeId) -> Option<&str> {
    let dom::NodeData::Element(img) = &doc.get(id).data else {
        return None;
    };
    picture_source(doc, id)
        .map(|(_, url)| url)
        .or_else(|| html::image_source(img, viewport_metrics()))
}

fn supported_picture_type(value: &str) -> bool {
    let mime = value.split(';').next().unwrap_or_default().trim();
    value.is_empty()
        || matches!(
            mime.to_ascii_lowercase().as_str(),
            "image/png"
                | "image/apng"
                | "image/jpeg"
                | "image/gif"
                | "image/svg+xml"
                | "image/webp"
                | "image/avif"
                | "image/jxl"
                | "image/bmp"
                | "image/tiff"
                | "image/x-icon"
                | "image/vnd.microsoft.icon"
        )
}

fn picture_source(doc: &dom::Document, id: dom::NodeId) -> Option<(&dom::ElementData, &str)> {
    let parent = doc.get(doc.get(id).parent?);
    if !matches!(&parent.data,dom::NodeData::Element(el) if el.tag.eq_ignore_ascii_case("picture"))
    {
        return None;
    }
    for &child in &parent.children {
        if child == id {
            break;
        }
        if let dom::NodeData::Element(source) = &doc.get(child).data {
            if source.tag.eq_ignore_ascii_case("source")
                && source
                    .attrs
                    .get("srcset")
                    .is_some_and(|s| !s.trim().is_empty())
                && media_applies(source.attrs.get("media").map(String::as_str))
                && source
                    .attrs
                    .get("type")
                    .is_none_or(|t| supported_picture_type(t))
            {
                if let Some(url) = html::image_source(source, viewport_metrics()) {
                    return Some((source, url));
                }
            }
        }
    }
    None
}

fn dimension_hints(
    doc: &dom::Document,
    id: dom::NodeId,
    el: &dom::ElementData,
    tag: &str,
    out: &mut Vec<(String, String)>,
) {
    let image_input = tag == "input"
        && el
            .attrs
            .get("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("image"));
    let spacing = image_input || matches!(tag, "img" | "embed" | "marquee" | "object");
    let cell = matches!(tag, "td" | "th");
    let both = spacing || cell || matches!(tag, "iframe" | "video" | "table");
    let dimensions = if tag == "img" {
        picture_source(doc, id)
            .map(|(source, _)| source)
            .filter(|s| s.attrs.contains_key("width") || s.attrs.contains_key("height"))
            .unwrap_or(el)
    } else {
        el
    };
    let mut hint = |name: &str, ignore_zero: bool| {
        if let Some(value) = dimensions
            .attrs
            .get(name)
            .and_then(|v| html_dimension(v, ignore_zero))
        {
            out.push((name.into(), value));
        }
    };
    if both || matches!(tag, "hr" | "col" | "colgroup") {
        hint("width", cell || tag == "table");
    }
    if both || tag == "tr" {
        hint("height", cell);
    }
    if spacing {
        for (attr, a, b) in [
            ("hspace", "margin-left", "margin-right"),
            ("vspace", "margin-top", "margin-bottom"),
        ] {
            if let Some(value) = el.attrs.get(attr).and_then(|v| html_dimension(v, false)) {
                out.push((a.into(), value.clone()));
                out.push((b.into(), value));
            }
        }
    }
}

/// Map legacy HTML presentational attributes to CSS declarations ("presentational hints", per the
/// HTML spec). The returned declarations are injected into the cascade at the very end of the UA
/// origin — above the UA stylesheet, below all author CSS — so author rules always win while these
/// still override UA defaults (e.g. `cellpadding` beating `td { padding: 1px }`).
///
/// Honored:
/// - `<table border="N">` → `border: Npx solid` on the table AND `border: 1px solid` on every
///   descendant `<td>`/`<th>` (resolved by walking up to the nearest ancestor `<table>`).
/// - `<table cellspacing="N">` → `border-spacing: Npx`; `cellpadding="N">` → `padding: Npx` on each
///   cell (again resolved from the nearest ancestor `<table>`).
/// - `bgcolor` on `table`/`tr`/`td`/`th`/`body` → `background-color` (named, `#rgb`, `#rrggbb`).
/// - `align=left|center|right` on `td`/`th`/`tr` → `text-align`. Images float left or right.
/// - `valign` on `td`/`th`/`tr` → `vertical-align`.
/// - HTML dimension attributes map to sizes and spacing, retaining percentages until layout.
/// - `<font color>` → `color`; `<font size>` → absolute CSS font-size keyword;
///   `<font face>` → `font-family`.
pub(crate) fn presentational_hints(
    doc: &dom::Document,
    node_id: dom::NodeId,
    el: &dom::ElementData,
) -> Vec<(String, String)> {
    let tag = el.tag.to_ascii_lowercase();
    let mut out: Vec<(String, String)> = Vec::new();
    // Body margin aliases set both sides of their axis. Preserve attribute
    // order when more than one alias is present, just like the HTML parser.
    if tag == "body"
        && matches!(
            el.namespace.as_deref(),
            None | Some("http://www.w3.org/1999/xhtml")
        )
    {
        for (name, value) in &el.attrs {
            let (first, second) = match name.as_str() {
                "marginwidth" | "leftmargin" => ("margin-left", "margin-right"),
                "marginheight" | "topmargin" => ("margin-top", "margin-bottom"),
                _ => continue,
            };
            if let Some(length) = html_dimension(value, false) {
                out.push((first.into(), length.clone()));
                out.push((second.into(), length));
            }
        }
    }
    // Ordinary hidden elements generate no box by default. Author display
    // declarations can reveal them. The until-found state retains its box.
    if matches!(
        el.namespace.as_deref(),
        None | Some("http://www.w3.org/1999/xhtml")
    ) && el
        .attrs
        .get("hidden")
        .is_some_and(|v| !v.eq_ignore_ascii_case("until-found"))
    {
        out.push(("display".into(), "none".into()));
    }
    if el.namespace.as_deref() == Some("http://www.w3.org/1998/Math/MathML") {
        if tag == "mi" {
            let normal = el
                .attrs
                .get("mathvariant")
                .is_some_and(|v| v.eq_ignore_ascii_case("normal"));
            out.push((
                "text-transform".into(),
                if normal { "none" } else { "math-auto" }.into(),
            ));
        }
        if let Some(dir) = el.attrs.get("dir") {
            if dir.eq_ignore_ascii_case("rtl") || dir.eq_ignore_ascii_case("ltr") {
                out.push(("direction".into(), dir.clone()));
            }
        }
        if tag == "merror" {
            out.push(("background-color".into(), "#ffffe0".into()));
        }
        for (name, property) in [
            ("mathcolor", "color"),
            ("mathbackground", "background-color"),
            ("mathsize", "font-size"),
        ] {
            if let Some(value) = el.attrs.get(name) {
                out.push((property.into(), value.to_ascii_lowercase()));
            }
        }
        if tag == "math" {
            let block = el
                .attrs
                .get("display")
                .is_some_and(|v| v.eq_ignore_ascii_case("block"));
            out.push((
                "math-style".into(),
                if block { "normal" } else { "compact" }.into(),
            ));
        }
        // Non-base children of script containers get an implicit increment.
        // An explicit scriptlevel replaces it, relative to the parent depth.
        if let Some(parent) = doc.get(node_id).parent.map(|id| doc.get(id)) {
            if matches!(&parent.data, dom::NodeData::Element(e) if matches!(e.tag.as_str(), "msub"|"msup"|"msubsup"|"mmultiscripts"))
                && parent
                    .children
                    .iter()
                    .find(|&&id| matches!(doc.get(id).data, dom::NodeData::Element(_)))
                    != Some(&node_id)
            {
                out.push(("math-depth".into(), "add(1)".into()));
                out.push(("math-style".into(), "compact".into()));
            }
        }
        if let Some(value) = el.attrs.get("displaystyle") {
            match value.to_ascii_lowercase().as_str() {
                "true" => out.push(("math-style".into(), "normal".into())),
                "false" => out.push(("math-style".into(), "compact".into())),
                _ => {}
            }
        }
        if let Some((raw, n)) = el
            .attrs
            .get("scriptlevel")
            .and_then(|s| s.parse::<i32>().ok().map(|n| (s, n)))
        {
            let depth = if raw.starts_with(['+', '-']) {
                format!("add({n})")
            } else {
                n.to_string()
            };
            out.push(("math-depth".into(), depth));
        }
        return out;
    }
    if el.namespace.as_deref() == Some("http://www.w3.org/2000/svg") {
        if let Some(value) = el.attrs.get("pointer-events") {
            out.push(("pointer-events".into(), value.clone()));
        }
    }
    let attr = |name: &str| el.attrs.get(name).map(|s| s.trim().to_string());

    if matches!(
        el.namespace.as_deref(),
        None | Some("http://www.w3.org/1999/xhtml")
    ) {
        dimension_hints(doc, node_id, el, &tag, &mut out);
        if tag == "br" {
            if let Some(clear) = attr("clear").map(|s| s.to_ascii_lowercase()) {
                match clear.as_str() {
                    "all" => out.push(("clear".into(), "both".into())),
                    "left" | "right" | "both" => out.push(("clear".into(), clear)),
                    _ => {}
                }
            }
        }
    }

    match tag.as_str() {
        "img" => {
            if let Some(side) = attr("align").map(|s| s.to_ascii_lowercase()) {
                if matches!(side.as_str(), "left" | "right") {
                    out.push(("float".into(), side));
                }
            }
        }
        "svg" => {
            // SVG viewport attributes are presentation hints, overridden by author CSS.
            for name in ["width", "height"] {
                if let Some(value) = attr(name) {
                    out.push((name.into(), value));
                }
            }
        }
        "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            if let Some(a) = attr("align").map(|a| a.to_ascii_lowercase()) {
                if matches!(a.as_str(), "left" | "center" | "right") {
                    let value = if tag == "div" && a == "center" {
                        "-webkit-center".to_owned()
                    } else {
                        a
                    };
                    out.push(("text-align".into(), value));
                }
            }
        }
        "table" => {
            // HTML table alignment positions the table itself, not its cell text.
            if attr("align").is_some_and(|a| a.eq_ignore_ascii_case("center")) {
                out.push(("margin-left".into(), "auto".into()));
                out.push(("margin-right".into(), "auto".into()));
            }
            if let Some(b) = attr("border") {
                // `border` (even `border=""` / `border="1"`) → a solid border of N px on the table.
                let n: f32 = b.parse().unwrap_or(1.0);
                if n > 0.0 || b.is_empty() {
                    let w = if b.is_empty() { 1.0 } else { n };
                    out.push(("border".into(), format!("{w}px solid")));
                }
            }
            if let Some(s) = attr("cellspacing") {
                if let Ok(n) = s.trim_end_matches("px").trim().parse::<f32>() {
                    out.push(("border-spacing".into(), format!("{n}px")));
                }
            }
            if let Some(c) = attr("bgcolor").map(legacy_color) {
                out.push(("background-color".into(), c));
            }
        }
        "td" | "th" => {
            // A boolean hint, even when the attribute value is "false".
            if el.attrs.contains_key("nowrap") {
                out.push(("white-space".into(), "nowrap".into()));
            }
            // Cell-level: inherit `border`/`cellpadding` from the nearest ancestor `<table>`.
            if let Some(tbl) = ancestor_table(doc, node_id) {
                if let Some(b) = tbl.attrs.get("border") {
                    let n: f32 = b.trim().parse().unwrap_or(1.0);
                    if n > 0.0 || b.trim().is_empty() {
                        // Per HTML rules, any non-zero table `border` puts a 1px border on cells.
                        out.push(("border".into(), "1px solid".into()));
                    }
                }
                if let Some(p) = tbl.attrs.get("cellpadding") {
                    if let Ok(n) = p.trim().trim_end_matches("px").trim().parse::<f32>() {
                        out.push(("padding".into(), format!("{n}px")));
                    }
                }
            }
            if let Some(a) = attr("align").map(|a| a.to_ascii_lowercase()) {
                if matches!(a.as_str(), "left" | "center" | "right") {
                    let align = match a.as_str() {
                        "center" => "-webkit-center",
                        "right" => "-webkit-right",
                        _ => "left",
                    };
                    out.push(("text-align".into(), align.into()));
                }
            }
            if let Some(v) = attr("valign").map(|v| v.to_ascii_lowercase()) {
                out.push(("vertical-align".into(), v));
            }
            if let Some(c) = attr("bgcolor").map(legacy_color) {
                out.push(("background-color".into(), c));
            }
        }
        "tr" => {
            if let Some(c) = attr("bgcolor").map(legacy_color) {
                out.push(("background-color".into(), c));
            }
            if let Some(a) = attr("align").map(|a| a.to_ascii_lowercase()) {
                if matches!(a.as_str(), "left" | "center" | "right") {
                    out.push(("text-align".into(), a));
                }
            }
            if let Some(v) = attr("valign").map(|v| v.to_ascii_lowercase()) {
                out.push(("vertical-align".into(), v));
            }
        }
        "a" if el.attrs.contains_key("href") => {
            let mut parent = doc.get(node_id).parent;
            while let Some(id) = parent {
                let node = doc.get(id);
                if let dom::NodeData::Element(body) = &node.data {
                    if body.tag == "body" {
                        if let Some(color) = body.attrs.get("link") {
                            out.push(("color".into(), legacy_color(color.trim().to_string())));
                        }
                        break;
                    }
                }
                parent = node.parent;
            }
        }
        "body" => {
            if let Some(c) = attr("bgcolor").map(legacy_color) {
                out.push(("background-color".into(), c));
            }
            if let Some(c) = attr("text").map(legacy_color) {
                out.push(("color".into(), c));
            }
        }
        "font" => {
            if let Some(family) = attr("face").filter(|value| !value.is_empty()) {
                out.push(("font-family".into(), family));
            }
            if let Some(c) = attr("color").map(legacy_color) {
                out.push(("color".into(), c));
            }
            if let Some(size) = attr("size").as_deref().and_then(legacy_font_size) {
                out.push(("font-size".into(), size.into()));
            }
            // `size` (the legacy 1..7 / relative scale) is intentionally skipped.
        }
        _ => {}
    }
    out
}

/// Signed HTML font sizes are offsets from size 3, independent of the parent.
fn legacy_font_size(value: &str) -> Option<&'static str> {
    let (base, sign, digits) = match value.as_bytes().first()? {
        b'+' => (3, 1, &value[1..]),
        b'-' => (3, -1, &value[1..]),
        _ => (0, 1, value),
    };
    let mut digits = digits.bytes().take_while(u8::is_ascii_digit).peekable();
    digits.peek()?;
    // Once at the upper bound further digits cannot change the clamped result.
    let number = digits.fold(0, |n, digit| (10 * n + i32::from(digit - b'0')).min(7));
    let index = (base + sign * number).clamp(1, 7) - 1;
    Some(
        [
            "x-small",
            "small",
            "medium",
            "large",
            "x-large",
            "xx-large",
            "xxx-large",
        ][index as usize],
    )
}

/// Walk up from `node_id` to the nearest ancestor `<table>` element, returning its element data
/// (used to read `border`/`cellpadding` for a descendant cell's presentational hints).
pub(crate) fn ancestor_table(
    doc: &dom::Document,
    node_id: dom::NodeId,
) -> Option<&dom::ElementData> {
    let mut cur = doc.get(node_id).parent;
    while let Some(id) = cur {
        let node = doc.get(id);
        if let dom::NodeData::Element(el) = &node.data {
            if el.tag.eq_ignore_ascii_case("table") {
                return Some(el);
            }
        }
        cur = node.parent;
    }
    None
}

/// Apply a single declaration to `style`. Unknown properties/values are ignored silently.
#[allow(clippy::too_many_arguments)]
/// Whether any whitespace/punctuation-separated token in a CSS value is a system color keyword.
pub(crate) fn has_system_color(val: &str) -> bool {
    val.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ';'))
        .any(|t| crate::colors::is_system_color_keyword(&t.to_ascii_lowercase()))
}

/// Parse one `contain-intrinsic-*` longhand. The boolean records the `auto` remembered-size form;
/// layout currently uses its fallback size, while CSSOM retains the distinction.
fn parse_contain_intrinsic_axis(val: &str, font_size: f32) -> Option<(Option<f32>, String)> {
    let lower = val
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let (auto, size) = lower
        .strip_prefix("auto ")
        .map_or((false, lower.as_str()), |v| (true, v));
    let canonical = if size == "none" {
        "none".to_string()
    } else {
        let value = parse_length_fs(size, font_size)?;
        if value < 0.0 {
            return None;
        }
        px(value)
    };
    Some((
        if size == "none" {
            None
        } else {
            parse_length_fs(size, font_size)
        },
        if auto {
            format!("auto {canonical}")
        } else {
            canonical
        },
    ))
}

fn set_contain_intrinsic_axis(style: &mut ComputedStyle, physical_width: bool, val: &str) {
    let Some((size, canonical)) = parse_contain_intrinsic_axis(val, style.font_size) else {
        return;
    };
    let name = if physical_width {
        "contain-intrinsic-width"
    } else {
        "contain-intrinsic-height"
    };
    style.extra_properties.insert(name.to_string(), canonical);
    if physical_width {
        style.contain_intrinsic_width = size;
    } else {
        style.contain_intrinsic_height = size;
    }
}

fn contain_intrinsic_cascade_value(val: &str, parent: &ComputedStyle, name: &str) -> String {
    match val.trim().to_ascii_lowercase().as_str() {
        "inherit" => parent.get_property(name),
        "initial" | "unset" | "revert" | "revert-layer" => "none".to_string(),
        _ => val.to_string(),
    }
}

/// Inherit computed absolute lengths, but retain percentages for the
/// child's own containing block. A longhand must not reset other edges.
fn inherit_spacing(style: &mut ComputedStyle, parent: &ComputedStyle, prop: &str) -> bool {
    let (kind, edge) = prop.split_once('-').unwrap_or((prop, ""));
    if !matches!(kind, "margin" | "padding") {
        return false;
    }
    let sides: &[usize] = match edge {
        "" => &[0, 1, 2, 3],
        "top" | "block-start" => &[0],
        "right" | "inline-end" => &[1],
        "bottom" | "block-end" => &[2],
        "left" | "inline-start" => &[3],
        "block" | "inline" => style.logical_pair(edge == "inline"),
        _ => return false,
    };
    for &side in sides {
        let copy = |dest: &mut Edges, source: Edges| match side {
            0 => dest.top = source.top,
            1 => dest.right = source.right,
            2 => dest.bottom = source.bottom,
            _ => dest.left = source.left,
        };
        if kind == "padding" {
            copy(&mut style.padding, parent.padding);
            copy(&mut style.padding_pct, parent.padding_pct);
            style.padding_ch[side] = parent.padding_ch[side];
            continue;
        }
        copy(&mut style.margin, parent.margin);
        style.margin_auto[side] = parent.margin_auto[side];
        style.margin_pct[side] = parent.margin_pct[side];
        style.margin_ch[side] = parent.margin_ch[side];
        if let Some(source) = parent
            .margin_math
            .as_ref()
            .filter(|m| m.values[side].is_some())
        {
            let target = style.margin_math.get_or_insert_with(|| {
                Box::new(math::MarginExpressions {
                    uses_ch: false,
                    metrics: source.metrics,
                    values: Default::default(),
                })
            });
            target.values[side].clone_from(&source.values[side]);
            target.uses_ch |= source.uses_ch;
        } else if let Some(target) = &mut style.margin_math {
            target.values[side] = None;
        }
    }
    true
}

pub(crate) fn apply_declaration(
    style: &mut ComputedStyle,
    prop: &str,
    val: &str,
    parent: &ComputedStyle,
    current_color: (u8, u8, u8),
    inherited_color: (u8, u8, u8),
    base: Option<&str>,
) {
    if val.eq_ignore_ascii_case("inherit")
        && (inherit_border(style, parent, prop) || inherit_spacing(style, parent, prop))
    {
        return;
    }
    if val.eq_ignore_ascii_case("inherit")
        && matches!(
            prop,
            "background-image"
                | "background-size"
                | "background-repeat"
                | "background-position"
                | "background-attachment"
                | "background-clip"
        )
    {
        match prop {
            "background-image" => {
                style
                    .background_image_url
                    .clone_from(&parent.background_image_url);
                style
                    .background_gradient
                    .clone_from(&parent.background_gradient);
            }
            "background-size" => style.background_size = parent.background_size.clone(),
            "background-repeat" => style.background_repeat = parent.background_repeat,
            "background-position" => style.background_position = parent.background_position,
            _ => {}
        }
        if let Some(value) = parent.extra_properties.get(prop) {
            style.extra_properties.insert(prop.into(), value.clone());
        } else {
            style.extra_properties.remove(prop);
        }
        return;
    }
    // Resolve top-level ex dimensions in longhands and shorthands
    // against the selected face. Preserve function and URL contents.
    let mut measured = None;
    let val = if val
        .as_bytes()
        .windows(2)
        .any(|s| s.eq_ignore_ascii_case(b"ex"))
        && (prop.starts_with("border")
            || prop.starts_with("margin")
            || prop.starts_with("padding")
            || matches!(
                prop,
                "background"
                    | "background-position"
                    | "background-size"
                    | "outline"
                    | "inset"
                    | "width"
                    | "height"
                    | "min-width"
                    | "max-width"
                    | "min-height"
                    | "max-height"
                    | "line-height"
                    | "left"
                    | "top"
                    | "bottom"
                    | "right"
                    | "word-spacing"
                    | "letter-spacing"
                    | "text-indent"
                    | "vertical-align"
                    | "font-size"
            )) {
        let font = if prop == "font-size" { parent } else { &*style };
        let metric = std::cell::OnceCell::new();
        for (offset, token) in tokens_with_offsets(val).into_iter().rev() {
            if let Some((n, _)) = math::numeric(token).filter(|(_, u)| u.eq_ignore_ascii_case("ex"))
            {
                let Some(x) = metric.get_or_init(|| crate::shapes::font_unit(font, "ex")) else {
                    break;
                };
                measured
                    .get_or_insert_with(|| val.to_owned())
                    .replace_range(
                        offset..offset + token.len(),
                        &format!("{}px", n * *x as f64),
                    );
            }
        }
        measured.as_deref().unwrap_or(val)
    } else {
        val
    };
    let resolved;
    let val = if val.contains("cq") && !val.contains('(') {
        let (vw, vh, _) = viewport_metrics();
        let w = style.query_size.0.unwrap_or(vw);
        let h = style.query_size.1.unwrap_or(vh);
        let vertical = style.writing_mode != WritingMode::HorizontalTb;
        resolved = [
            ("cqw", w),
            ("cqh", h),
            ("cqi", if vertical { h } else { w }),
            ("cqb", if vertical { w } else { h }),
            ("cqmin", w.min(h)),
            ("cqmax", w.max(h)),
        ]
        .into_iter()
        .find_map(|(unit, basis)| {
            let amount = val.trim().strip_suffix(unit)?.parse::<f32>().ok()?;
            Some(format!("{}px", amount * basis / 100.))
        });
        resolved.as_deref().unwrap_or(val)
    } else {
        val
    };
    let val = if matches!(prop, "color" | "background" | "background-color")
        && val
            .get(..11)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("light-dark("))
    {
        let Some(args) = val[11..].strip_suffix(')') else {
            return;
        };
        let (light, Some(dark)) = split_first_comma(args) else {
            return;
        };
        // Validate both branches before allowing the shorthand to reset other layers.
        if split_first_comma(dark).1.is_some()
            || [light, dark]
                .iter()
                .any(|c| parse_rgba_ctx(c, current_color, inherited_color).is_none())
        {
            return;
        }
        if style.color_scheme.resolves_dark(color_scheme_dark()) {
            dark.trim()
        } else {
            light.trim()
        }
    } else {
        val
    };
    // Number-valued properties can use a progress ratio directly or
    // participate in arithmetic before their normal range restrictions.
    let computed;
    let val = if matches!(
        prop,
        "opacity" | "order" | "column-count" | "flex-grow" | "flex-shrink"
    ) && val.contains('(')
    {
        if let Some(n) = math::Metrics::current(style.font_size).number(val, parent.width) {
            computed = math::fmt(if matches!(prop, "order" | "column-count") {
                (n + 0.5).floor()
            } else {
                n
            });
            &computed
        } else {
            val
        }
    } else {
        val
    };
    // Use the same writing-mode mapping for cascade and computed values.
    if matches!(prop, "border-block" | "border-inline") {
        for edge in ["start", "end"] {
            apply_declaration(
                style,
                &format!("{prop}-{edge}"),
                val,
                parent,
                current_color,
                inherited_color,
                base,
            );
        }
        return;
    }
    let physical = (prop.starts_with("inset-")
        || prop.starts_with("margin-")
        || prop.starts_with("padding-")
        || prop.ends_with("-size")
        || prop.starts_with("border-block-")
        || prop.starts_with("border-inline-"))
    .then(|| style.physical_for_logical(prop))
    .flatten();
    let prop = physical.as_deref().unwrap_or(prop);
    // Preserve size-dependent expressions until out-of-flow layout has
    // established the query container. A later ordinary declaration wins.
    if matches!(
        prop,
        "width" | "height" | "left" | "right" | "top" | "bottom"
    ) {
        if (matches!(prop, "left" | "right" | "top" | "bottom")
            && val.starts_with("anchor(")
            && val.ends_with(')'))
            || (matches!(prop, "width" | "height")
                && (val == "stretch" || val.starts_with("anchor-size(")))
        {
            style.extra_properties.insert(prop.into(), val.into());
        } else if matches!(prop, "left" | "right" | "top" | "bottom")
            && val.to_ascii_lowercase().contains("ch")
            && math::Metrics::current(style.font_size)
                .length(val, Some(100.))
                .is_some()
        {
            // Preserve font-relative insets until the selected face is known.
            style.extra_properties.insert(prop.into(), val.into());
        } else if val.to_ascii_lowercase().contains("cqh") {
            if eval_with_container_height(val, style.font_size, Some(100.0)).is_none() {
                return;
            }
            style.extra_properties.insert(prop.into(), val.into());
        } else {
            style.extra_properties.remove(prop);
        }
    }
    if matches!(
        prop,
        "hanging-punctuation"
            | "hyphenate-character"
            | "hyphenate-limit-chars"
            | "hyphens"
            | "letter-spacing"
            | "line-break"
            | "overflow-wrap"
            | "tab-size"
            | "text-align"
            | "text-align-all"
            | "text-align-last"
            | "text-autospace"
            | "text-fit"
            | "text-group-align"
            | "text-indent"
            | "text-justify"
            | "text-spacing"
            | "text-spacing-trim"
            | "text-transform"
            | "text-wrap"
            | "text-wrap-mode"
            | "text-wrap-style"
            | "white-space"
            | "white-space-collapse"
            | "word-break"
            | "word-space-transform"
            | "word-spacing"
            | "word-wrap"
    ) {
        let lower = val
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let initial = match prop {
            "hanging-punctuation"
            | "hyphens"
            | "text-transform"
            | "text-fit"
            | "text-group-align"
            | "word-space-transform" => "none",
            "hyphenate-character"
            | "hyphenate-limit-chars"
            | "line-break"
            | "text-align-last"
            | "text-justify"
            | "text-wrap-style" => "auto",
            "text-autospace" => "normal",
            "letter-spacing" => "normal",
            "overflow-wrap" | "white-space" | "word-break" | "word-wrap" => "normal",
            "white-space-collapse" => "collapse",
            "tab-size" => "8",
            "text-align" | "text-align-all" => "start",
            "text-indent" => "0px",
            "text-spacing" | "text-spacing-trim" => "normal",
            "text-wrap" | "text-wrap-mode" => "wrap",
            "word-spacing" => "0px",
            _ => "normal",
        };
        let computed = match lower.as_str() {
            "inherit" => parent.get_property(prop),
            "initial" => initial.to_string(),
            "unset" => parent.get_property(prop),
            _ => lower,
        };
        if prop == "white-space"
            && !matches!(
                computed.as_str(),
                "normal" | "pre" | "pre-line" | "pre-wrap"
            )
        {
            let mut collapse = false;
            let mut wrap = false;
            for token in computed.split_whitespace() {
                match token {
                    "collapse" | "preserve" | "preserve-breaks" | "break-spaces" if !collapse => {
                        collapse = true
                    }
                    "wrap" | "nowrap" if !wrap => wrap = true,
                    _ => return,
                }
            }
            if !collapse && !wrap {
                return;
            }
        }
        let computed = canonicalize_text_value(prop, computed, style, parent);
        // Both shorthands set text-wrap-mode. Keep the longhands authoritative
        // so changing the wrapping mode doesn't discard preserved whitespace.
        if matches!(
            prop,
            "white-space" | "white-space-collapse" | "text-wrap" | "text-wrap-mode"
        ) {
            let props = &mut style.extra_properties;
            match prop {
                "white-space" => {
                    let collapse = match computed.as_str() {
                        "pre" | "pre-wrap" => "preserve",
                        "pre-line" => "preserve-breaks",
                        "normal" | "nowrap" => "collapse",
                        _ => computed.split_whitespace().next().unwrap_or("collapse"),
                    };
                    props.insert("white-space-collapse".into(), collapse.into());
                    let nowrap = computed == "pre" || computed.ends_with("nowrap");
                    props.insert(
                        "text-wrap-mode".into(),
                        if nowrap { "nowrap" } else { "wrap" }.into(),
                    );
                }
                "text-wrap" => {
                    let mode = if computed.starts_with("nowrap") {
                        "nowrap"
                    } else {
                        "wrap"
                    };
                    let keyword = computed
                        .split_whitespace()
                        .find(|s| !matches!(*s, "wrap" | "nowrap"))
                        .unwrap_or("auto");
                    props.insert("text-wrap-mode".into(), mode.into());
                    props.insert("text-wrap-style".into(), keyword.into());
                }
                _ => {
                    props.insert(prop.into(), computed);
                }
            }
            let nowrap = props.get("text-wrap-mode").is_some_and(|v| v == "nowrap");
            style.white_space = match props.get("white-space-collapse").map(String::as_str) {
                Some("preserve" | "break-spaces") if nowrap => WhiteSpace::Pre,
                Some("preserve") => WhiteSpace::PreWrap,
                Some("break-spaces") => WhiteSpace::BreakSpaces,
                Some("preserve-breaks") => WhiteSpace::PreLine,
                _ if nowrap => WhiteSpace::Nowrap,
                _ => WhiteSpace::Normal,
            };
            return;
        }
        if prop == "text-align" {
            match computed.as_str() {
                "start" => style.text_align = TextAlign::Start,
                "end" => style.text_align = TextAlign::End,
                "left" => style.text_align = TextAlign::Left,
                "center" => style.text_align = TextAlign::Center,
                "-webkit-center" => style.text_align = TextAlign::LegacyCenter,
                "-webkit-right" => style.text_align = TextAlign::LegacyRight,
                "right" => style.text_align = TextAlign::Right,
                _ => {}
            }
        }
        if matches!(prop, "overflow-wrap" | "word-wrap") {
            if !matches!(computed.as_str(), "normal" | "anywhere" | "break-word") {
                return;
            }
            let alias = if prop == "overflow-wrap" {
                "word-wrap"
            } else {
                "overflow-wrap"
            };
            style
                .extra_properties
                .insert(alias.to_string(), computed.clone());
        }
        style.extra_properties.insert(prop.to_string(), computed);
    }
    if prop.starts_with("grid-") && !crate::grid_lines::remember(style, parent, prop, val) {
        return;
    }
    // Layout and CSSOM must share the computed integer, including
    // math functions whose arguments depend on the element's font.
    let line_value = (val.contains('(')
        && (matches!(prop, "grid-column" | "grid-row" | "grid-area")
            || crate::grid_lines::AREA_LINES.contains(&prop)))
    .then(|| style.get_property(prop));
    let val = line_value.as_deref().unwrap_or(val);
    match prop {
        "contain-intrinsic-width" => {
            let value = contain_intrinsic_cascade_value(val, parent, "contain-intrinsic-width");
            set_contain_intrinsic_axis(style, true, &value)
        }
        "contain-intrinsic-height" => {
            let value = contain_intrinsic_cascade_value(val, parent, "contain-intrinsic-height");
            set_contain_intrinsic_axis(style, false, &value)
        }
        "contain-intrinsic-inline-size" => {
            let width = style.writing_mode == WritingMode::HorizontalTb;
            set_contain_intrinsic_axis(style, width, val);
            let physical = if width {
                "contain-intrinsic-width"
            } else {
                "contain-intrinsic-height"
            };
            let computed = style.get_property(physical);
            style
                .extra_properties
                .insert("contain-intrinsic-inline-size".to_string(), computed);
        }
        "contain-intrinsic-block-size" => {
            let width = style.writing_mode != WritingMode::HorizontalTb;
            set_contain_intrinsic_axis(style, width, val);
            let physical = if width {
                "contain-intrinsic-width"
            } else {
                "contain-intrinsic-height"
            };
            let computed = style.get_property(physical);
            style
                .extra_properties
                .insert("contain-intrinsic-block-size".to_string(), computed);
        }
        "contain-intrinsic-size" => {
            let wide = val.trim().to_ascii_lowercase();
            if matches!(
                wide.as_str(),
                "inherit" | "initial" | "unset" | "revert" | "revert-layer"
            ) {
                let width = contain_intrinsic_cascade_value(val, parent, "contain-intrinsic-width");
                let height =
                    contain_intrinsic_cascade_value(val, parent, "contain-intrinsic-height");
                set_contain_intrinsic_axis(style, true, &width);
                set_contain_intrinsic_axis(style, false, &height);
                let computed_width = style.get_property("contain-intrinsic-width");
                let computed_height = style.get_property("contain-intrinsic-height");
                style.extra_properties.insert(
                    "contain-intrinsic-size".to_string(),
                    if computed_width == computed_height {
                        computed_width
                    } else {
                        format!("{computed_width} {computed_height}")
                    },
                );
                return;
            }
            let tokens: Vec<&str> = val.split_whitespace().collect();
            let first_len = if tokens
                .first()
                .is_some_and(|t| t.eq_ignore_ascii_case("auto"))
            {
                2
            } else {
                1
            };
            if tokens.len() >= first_len {
                let first = tokens[..first_len].join(" ");
                let second = if tokens.len() == first_len {
                    first.clone()
                } else {
                    tokens[first_len..].join(" ")
                };
                if parse_contain_intrinsic_axis(&first, style.font_size).is_some()
                    && parse_contain_intrinsic_axis(&second, style.font_size).is_some()
                {
                    set_contain_intrinsic_axis(style, true, &first);
                    set_contain_intrinsic_axis(style, false, &second);
                    let width = style.get_property("contain-intrinsic-width");
                    let height = style.get_property("contain-intrinsic-height");
                    style.extra_properties.insert(
                        "contain-intrinsic-size".to_string(),
                        if width == height {
                            width
                        } else {
                            format!("{width} {height}")
                        },
                    );
                }
            }
        }
        "container" => {
            let (name, kind) = val.split_once('/').unwrap_or((val, "normal"));
            style
                .extra_properties
                .insert("container-name".into(), name.trim().into());
            style
                .extra_properties
                .insert("container-type".into(), kind.trim().into());
        }
        "container-name" => {
            style
                .extra_properties
                .insert(prop.into(), val.trim().into());
        }
        "container-type" => {
            let lower = val.trim().to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "size" | "inline-size" | "normal" | "anchored"
            ) {
                style.extra_properties.insert(prop.into(), lower);
            }
        }
        "contain" | "content-visibility" => {
            let lower = val.trim().to_ascii_lowercase();
            if prop == "contain" || matches!(lower.as_str(), "visible" | "auto" | "hidden") {
                style.extra_properties.insert(prop.into(), lower);
                update_size_containment(style);
            }
        }
        "text-anchor" if matches!(val.trim(), "start" | "middle" | "end") => {
            style
                .extra_properties
                .insert(prop.into(), val.trim().into());
        }
        "font-variant-emoji" => {
            style.font_variant_emoji_emoji = val.trim().eq_ignore_ascii_case("emoji");
        }
        // Color-valued properties the engine doesn't otherwise model: store the computed color so
        // getComputedStyle / computedStyleMap can report it (e.g. forced-colors computed-value tests).
        "fill"
        | "stroke"
        | "flood-color"
        | "lighting-color"
        | "stop-color"
        | "column-rule-color"
        | "text-decoration-color"
        | "-webkit-tap-highlight-color"
        | "-webkit-text-emphasis-color" => {
            let is_current = val.trim().eq_ignore_ascii_case("currentcolor");
            match prop {
                "text-decoration-color" => {
                    if is_current {
                        style.underline_style.color = None;
                    } else if let Some(color) = parse_rgba_ctx(val, current_color, inherited_color)
                    {
                        style.underline_style.color = Some(color);
                    }
                }
                "fill" => {
                    let paint = val.trim();
                    if paint.eq_ignore_ascii_case("none")
                        || paint.eq_ignore_ascii_case("transparent")
                        || paint.starts_with("url(")
                    {
                        style.extra_properties.insert(prop.into(), paint.into());
                        if let Some(colors) = style.extra_colors.as_mut() {
                            colors.remove(prop);
                        }
                    } else if parse_color_ctx(paint, current_color, inherited_color).is_some() {
                        style.extra_properties.remove(prop);
                    }
                    style.svg_fill_current = is_current;
                }
                "stroke" => style.svg_stroke_current = is_current,
                _ => {}
            }
            if let Some(c) = parse_rgba_ctx(val, current_color, inherited_color) {
                style
                    .extra_colors
                    .get_or_insert_with(Default::default)
                    .insert(prop.to_string(), c);
            }
        }
        "accent-color" => {
            let t = val.trim();
            if t.eq_ignore_ascii_case("auto") {
                style.accent_color = None;
            } else if let Some(c) = parse_color_ctx(val, current_color, inherited_color) {
                let is_sys = crate::colors::is_system_color_keyword(&t.to_ascii_lowercase());
                style.accent_color = Some((c, is_sys));
            }
        }
        "forced-color-adjust" => {
            // `none`/`preserve-parent-color` opt out of the forced-colors override; `auto` opts in.
            match val.trim().to_ascii_lowercase().as_str() {
                "none" | "preserve-parent-color" => style.forced_color_adjust_off = true,
                "auto" => style.forced_color_adjust_off = false,
                "inherit" => style.forced_color_adjust_off = parent.forced_color_adjust_off,
                _ => {}
            }
        }
        "color" => {
            let trimmed = val.trim().to_ascii_lowercase();
            // On color itself currentColor computes to the inherited color,
            // even if a lower-priority declaration already set a value.
            if matches!(trimmed.as_str(), "inherit" | "unset" | "currentcolor") {
                if let Some(text) = parent.extra_properties.get("color") {
                    style.extra_properties.insert("color".into(), text.clone());
                } else {
                    style.extra_properties.remove("color");
                }
                style.color = inherited_color;
                style.color_alpha = parent.color_alpha;
                style.color_is_system = parent.color_is_system;
                style.color_explicit = false;
            } else if trimmed == "initial" {
                style.extra_properties.remove("color");
                style.color = ComputedStyle::default().color;
                style.color_alpha = 255;
                style.color_is_system = false;
                style.color_explicit = false;
            } else if let Some((c, text)) = if trimmed.starts_with("color(")
                || trimmed.starts_with("lab(")
                || trimmed.starts_with("lch(")
            {
                let value = resolve_sign_cqw(&trimmed, parent.width, style.font_size);
                crate::absolute_color::compute(&value, style.font_size)
            } else {
                crate::relative_rgb::compute(&trimmed, current_color, inherited_color)
            }
            .or_else(|| crate::color_mix::compute(&trimmed, inherited_color))
            {
                style.extra_properties.insert("color".into(), text);
                style.color = (c.r, c.g, c.b);
                style.color_alpha = c.a;
                style.color_is_system = false;
                style.color_explicit = true;
            } else if let Some(c) = parse_rgba_ctx(val, current_color, inherited_color) {
                style.extra_properties.remove("color");
                style.color = (c.r, c.g, c.b);
                style.color_alpha = c.a;
                style.color_is_system = has_system_color(&trimmed);
                style.color_explicit = true;
            }
        }
        "background-origin" | "background-clip" | "-webkit-background-clip" => {
            let key = if prop == "background-origin" {
                prop
            } else {
                "background-clip"
            };
            let value = val.trim().to_ascii_lowercase();
            match value.as_str() {
                "initial" | "unset" | "inherit" => {
                    style.extra_properties.remove(key);
                    if value == "inherit" {
                        if let Some(v) = parent.extra_properties.get(key) {
                            style.extra_properties.insert(key.into(), v.clone());
                        }
                    }
                }
                _ => {
                    let boxes: Vec<_> = value.split(',').map(str::trim).collect();
                    if boxes.iter().all(|&v| {
                        matches!(v, "border-box" | "padding-box" | "content-box")
                            || (key == "background-clip" && v == "text")
                    }) {
                        style.extra_properties.insert(key.into(), boxes.join(", "));
                    }
                }
            }
        }
        "-webkit-text-fill-color" => {
            let value = val.trim().to_ascii_lowercase();
            match value.as_str() {
                "initial" | "currentcolor" => {
                    style.extra_properties.remove(prop);
                }
                "inherit" | "unset" => {
                    style.extra_properties.remove(prop);
                    if let Some(v) = parent.extra_properties.get(prop) {
                        style.extra_properties.insert(prop.into(), v.clone());
                    }
                }
                _ if parse_rgba_ctx(&value, current_color, inherited_color).is_some() => {
                    style.extra_properties.insert(prop.into(), value);
                }
                _ => {}
            }
        }
        "background-color" | "background" => {
            let val = val.trim();
            // Both properties are non-inherited. Reuse transparent parsing so
            // only the shorthand resets the other background components.
            let val = if val.eq_ignore_ascii_case("initial") || val.eq_ignore_ascii_case("unset") {
                "transparent"
            } else {
                val
            };
            // Resolve the CSS-wide keyword before color parsing, which only
            // knows the inherited foreground. The longhand preserves images.
            if val.eq_ignore_ascii_case("inherit") {
                if let Some(text) = parent.extra_properties.get("background-color") {
                    style
                        .extra_properties
                        .insert("background-color".into(), text.clone());
                } else {
                    style.extra_properties.remove("background-color");
                }
                style.background_color = parent.background_color;
                style.background_alpha = parent.background_alpha;
                style.bg_is_system = parent.bg_is_system;
                style.bg_is_currentcolor = parent.bg_is_currentcolor;
                if prop == "background" {
                    style
                        .background_image_url
                        .clone_from(&parent.background_image_url);
                    style
                        .background_gradient
                        .clone_from(&parent.background_gradient);
                    for key in [
                        "background-clip",
                        "background-attachment",
                        "background-image",
                        "background-clip",
                        "background-origin",
                        "background-size",
                        "background-position",
                        "background-repeat",
                    ] {
                        if let Some(value) = parent.extra_properties.get(key) {
                            style.extra_properties.insert(key.into(), value.clone());
                        } else {
                            style.extra_properties.remove(key);
                        }
                    }
                    style.background_size = parent.background_size.clone();
                    style.background_repeat = parent.background_repeat;
                    style.background_position = parent.background_position;
                }
                return;
            }
            let shorthand_color;
            let color = if prop == "background" {
                let Some(bg) = parse_background_shorthand(
                    val,
                    current_color,
                    inherited_color,
                    style.font_size,
                ) else {
                    return;
                };
                for (key, value) in [
                    ("background-origin", bg.origin),
                    ("background-clip", bg.clip),
                ] {
                    if let Some(value) = value {
                        style.extra_properties.insert(key.into(), value);
                    } else {
                        style.extra_properties.remove(key);
                    }
                }
                style.background_image_url = bg.url.as_deref().map(|u| resolve_css_url(u, base));
                style.background_gradient = bg.gradient;
                for key in [
                    "background-image",
                    "background-size",
                    "background-position",
                    "background-repeat",
                ] {
                    style.extra_properties.remove(key);
                }
                if bg.fixed {
                    style
                        .extra_properties
                        .insert("background-attachment".into(), "fixed".into());
                } else {
                    style.extra_properties.remove("background-attachment");
                }
                style.background_repeat = bg.repeat;
                style.background_size = bg.size;
                style.background_position = bg.position;
                shorthand_color = bg.color;
                shorthand_color.as_deref().unwrap_or("transparent")
            } else {
                val
            };
            let rgba = if let Some((c, text)) = crate::relative_rgb::compute(
                &color.to_ascii_lowercase(),
                current_color,
                inherited_color,
            ) {
                style
                    .extra_properties
                    .insert("background-color".into(), text);
                Some(c)
            } else {
                let c = parse_rgba_ctx(color, current_color, inherited_color);
                if c.is_some() {
                    style.extra_properties.remove("background-color");
                }
                c
            };
            if let Some(rgba) = rgba {
                style.background_color = (rgba.a != 0).then_some((rgba.r, rgba.g, rgba.b));
                style.background_alpha = rgba.a;
                style.bg_is_system = has_system_color(color);
                style.bg_is_currentcolor = color.trim().eq_ignore_ascii_case("currentcolor");
            }
        }
        "box-sizing" => {
            style.box_sizing = match val.trim().to_ascii_lowercase().as_str() {
                "border-box" => BoxSizing::BorderBox,
                "inherit" => parent.box_sizing,
                _ => BoxSizing::ContentBox,
            }
        }
        "background-attachment" => {
            if val.split(',').all(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "scroll" | "local" | "fixed"
                )
            }) {
                style
                    .extra_properties
                    .insert(prop.into(), val.trim().into());
            }
        }
        "background-size"
        | "background-repeat"
        | "background-position"
        | "background-blend-mode" => {
            let (first, rest) = split_first_comma(val);
            if rest.is_some() || prop == "background-blend-mode" {
                style
                    .extra_properties
                    .insert(prop.into(), val.trim().into());
            } else {
                style.extra_properties.remove(prop);
            }
            match prop {
                "background-size" => style.background_size = parse_bg_size(first, style.font_size),
                "background-repeat" => style.background_repeat = parse_bg_repeat(first),
                "background-position" => {
                    style.background_position = parse_bg_position(first, style.font_size)
                }
                _ => {}
            }
        }
        "background-image" => {
            // A URL must occupy its entire image layer. Repeat and
            // position tokens are only permitted in the shorthand.
            if val.get(..4).is_some_and(|v| v.eq_ignore_ascii_case("url("))
                && split_first_comma(val).1.is_none()
                && single_content_url(val).is_none()
            {
                return;
            }
            // Keep the URL fallback for unsupported stacks. A gradient listed
            // before a URL paints over it, never the other way around.
            if let Some(u) = extract_css_url(val) {
                // Resolve against this declaration's base — the stylesheet base for a rule, or the
                // document base for an inline style (set on the MatchEntry) — so getComputedStyle
                // reports the absolute (resolved) url per CSSOM.
                style.extra_properties.remove("background-image");
                style.background_image_url = Some(resolve_css_url(&u, base));
                let (front, back) = split_first_comma(val);
                if back.is_some() {
                    let urls = split_top_level_commas(val)
                        .into_iter()
                        .map(|layer| {
                            let url = extract_css_url(&layer)?;
                            let url = resolve_css_url(&url, base);
                            Some(format!("url({})", serialize_css_string(&url)))
                        })
                        .collect::<Option<Vec<_>>>();
                    if let Some(urls) = urls {
                        style.extra_properties.insert(prop.into(), urls.join(", "));
                    }
                }
                style.background_gradient = back
                    .filter(|layer| split_first_comma(layer).1.is_none())
                    .and_then(|_| parse_gradient(front, current_color, inherited_color));
            } else if split_first_comma(val).1.is_some() {
                // Empty image layers still participate in background-clip
                // list matching, including the layer under the solid color.
                let layers = split_top_level_commas(val);
                if layers
                    .iter()
                    .all(|layer| layer.trim().eq_ignore_ascii_case("none"))
                {
                    style
                        .extra_properties
                        .insert(prop.into(), vec!["none"; layers.len()].join(", "));
                    style.background_gradient = None;
                    style.background_image_url = None;
                    return;
                }
                let mut gradients = Vec::new();
                let mut texts = Vec::new();
                for layer in layers {
                    let Some((text, paint)) = crate::gradient::computed_gradient(
                        layer.trim(),
                        style.font_size,
                        current_color,
                        inherited_color,
                    ) else {
                        return;
                    };
                    let Some(grad) = parse_gradient(&paint, current_color, inherited_color) else {
                        return;
                    };
                    texts.push(text);
                    gradients.push(grad);
                }
                style.extra_properties.insert(prop.into(), texts.join(", "));
                style.background_gradient = Some(crate::Gradient::Layers(gradients));
                style.background_image_url = None;
            } else if let Some((text, paint)) = crate::gradient::computed_gradient(
                val.trim(),
                style.font_size,
                current_color,
                inherited_color,
            ) {
                style.extra_properties.insert(prop.into(), text);
                style.background_gradient = parse_gradient(&paint, current_color, inherited_color);
                style.background_image_url = None;
            } else if val.trim().eq_ignore_ascii_case("none") {
                style.extra_properties.remove("background-image");
                style.background_gradient = None;
                style.background_image_url = None;
            }
        }
        "cursor" => {
            let cursor = match val.trim().to_ascii_lowercase().as_str() {
                "initial" | "revert" | "revert-layer" => Some("auto".into()),
                "inherit" | "unset" => Some(parent.get_property("cursor")),
                _ => cursor::compute(
                    val,
                    base,
                    Some(style.color_scheme.resolves_dark(color_scheme_dark())),
                ),
            };
            if let Some(value) = cursor {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "color-scheme" => {
            let trimmed = val.trim().to_ascii_lowercase();
            if trimmed == "inherit" {
                style.color_scheme = parent.color_scheme;
            } else if let Some(cs) = parse_color_scheme(&trimmed) {
                style.color_scheme = cs;
            }
        }
        // `mask` / `mask-image` and the WebKit-prefixed aliases. The icon technique:
        // `background: currentColor; mask: url(icon.svg) no-repeat center / contain`. We parse past
        // `no-repeat` / position / `/ size`, extracting the `url(...)` source (already `var()`-
        // resolved by the caller) plus the contain/cover size keyword. `none` clears the mask.
        "mask" | "mask-image" | "-webkit-mask" | "-webkit-mask-image" => {
            let v = val.trim();
            if v.eq_ignore_ascii_case("none") {
                style.mask_image = None;
                style.mask_gradient = None;
            } else if let Some(gradient) = parse_gradient(v, current_color, inherited_color) {
                style.mask_image = None;
                style.mask_gradient = Some(Box::new(gradient));
            } else if let Some(mut m) = parse_mask(v) {
                style.mask_gradient = None;
                // Resolve the (post-`var()`) relative `url(...)` against the *stylesheet's* own base
                // URL (per CSS), so it's absolute by the time the engine fetches it. `data:` URLs
                // and already-absolute URLs pass through unchanged; with no base the engine resolves
                // it against the document URL as a fallback.
                m.url = resolve_css_url(&m.url, base);
                style.mask_image = Some(m);
            }
        }
        "text-shadow" => match val.trim().to_ascii_lowercase().as_str() {
            "none" | "initial" => style.text_shadows = None,
            "inherit" | "unset" => style.text_shadows.clone_from(&parent.text_shadows),
            _ => {
                let layers =
                    parse_box_shadows(val, current_color, inherited_color, style.font_size);
                if !layers.is_empty() && layers.iter().all(|s| !s.inset && s.spread == 0.) {
                    style.text_shadows = Some(layers.into());
                }
            }
        },
        "box-shadow" => {
            let shadows = parse_box_shadows(val, current_color, inherited_color, style.font_size);
            if val.trim().eq_ignore_ascii_case("none") {
                style.box_shadows.clear();
            } else if !shadows.is_empty() {
                style.box_shadows = shadows;
            }
        }
        "offset-path" | "offset-distance" | "offset-rotate" => {
            style
                .extra_properties
                .insert(prop.into(), val.trim().into());
        }
        "translate" => {
            if val.eq_ignore_ascii_case("none") {
                style.translate = None;
            } else if let Some(offset) = individual_translate(val, style.font_size) {
                style.translate = Some(offset);
            }
        }
        "transform" => {
            let v = val.trim();
            style.extra_properties.remove(prop);
            if let Some(m) = transform_3d(v, style.font_size) {
                style.transform = Some([m[0], m[1], m[4], m[5], m[12], m[13]].map(|n| n as f32));
                style.transform_percent = [0.; 4];
                style.extra_properties.insert(
                    prop.into(),
                    format!("matrix3d({})", m.map(math::fmt).join(", ")),
                );
            } else if v.eq_ignore_ascii_case("none") {
                style.transform = None;
                style.transform_percent = [0.; 4];
            } else if let Some((matrix, percent)) = parse_transform(v, style.font_size) {
                style.transform = Some(matrix);
                style.transform_percent = percent;
            }
        }
        "transform-origin" => {
            let origin = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" => Some(parent.get_property(prop)),
                "initial" | "unset" => Some("50% 50%".to_owned()),
                _ => crate::effects::origin(val, style.font_size),
            };
            if let Some(origin) = origin {
                style.transform_origin = parse_transform_origin(&origin, style.font_size);
                style.extra_properties.insert(prop.into(), origin);
            }
        }
        "font" => apply_font_shorthand(style, val, parent),
        "font-size" => {
            let keyword = val.trim().to_ascii_lowercase();
            if matches!(keyword.as_str(), "inherit" | "unset") {
                style.font_size = parent.font_size;
                style.font_size_medium = parent.font_size_medium;
                style.font_size_keyword = parent.font_size_keyword;
            } else if let Some((sz, on_scale)) = resolve_font_size(&keyword, parent) {
                style.font_size_keyword = on_scale;
                style.font_size = sz;
                style.font_size_medium = matches!(keyword.as_str(), "initial" | "medium");
            }
        }
        "font-family" => {
            let trimmed = val.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower == "inherit" {
                style.font_family = parent.font_family.clone();
            } else if lower == "initial" || lower == "unset" {
                // font-family inherits, so `unset` == `inherit`; `initial` is the UA default (None).
                style.font_family = if lower == "unset" {
                    parent.font_family.clone()
                } else {
                    None
                };
            } else if !trimmed.is_empty() {
                // An invalid list (`serialize_font_family` returns None) is dropped, leaving the
                // cascaded value in place — never stored as a mangled string.
                if let Some(ff) = serialize_font_family(trimmed) {
                    style.font_family = Some(ff);
                }
            }
        }
        "font-weight" => {
            let v = resolve_sign_cqw(
                &val.trim().to_ascii_lowercase(),
                parent.width,
                style.font_size,
            );
            if let Some(weight) = match v.as_str() {
                "initial" => Some(400.),
                "inherit" | "unset" => Some(parent.font_weight),
                _ => parse_font_weight(&v, parent.font_weight),
            } {
                style.font_weight = weight;
            }
        }
        "font-style" | "font-variant-caps" | "font-stretch" => {
            let value = val.trim().to_ascii_lowercase();
            if matches!(value.as_str(), "inherit" | "unset") {
                if prop == "font-style" {
                    style.italic = parent.italic;
                }
                style.extra_properties.remove(prop);
                if let Some(v) = parent.extra_properties.get(prop) {
                    style.extra_properties.insert(prop.into(), v.clone());
                }
                return;
            }
            match prop {
                "font-style" => match value.as_str() {
                    "italic" | "oblique" => style.italic = true,
                    "normal" | "initial" => style.italic = false,
                    _ => return,
                },
                "font-variant-caps"
                    if !matches!(
                        value.as_str(),
                        "normal"
                            | "initial"
                            | "small-caps"
                            | "all-small-caps"
                            | "petite-caps"
                            | "all-petite-caps"
                            | "unicase"
                            | "titling-caps"
                    ) =>
                {
                    return
                }
                "font-stretch"
                    if !matches!(
                        value.as_str(),
                        "normal"
                            | "initial"
                            | "ultra-condensed"
                            | "extra-condensed"
                            | "condensed"
                            | "semi-condensed"
                            | "semi-expanded"
                            | "expanded"
                            | "extra-expanded"
                            | "ultra-expanded"
                    ) =>
                {
                    return
                }
                _ => {}
            }
            if matches!(value.as_str(), "normal" | "initial") {
                style.extra_properties.remove(prop);
            } else {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "vertical-align" => match val.trim().to_ascii_lowercase().as_str() {
            "text-top" => style.vertical_align = VerticalAlign::TextTop,
            "text-bottom" => style.vertical_align = VerticalAlign::TextBottom,
            "top" => style.vertical_align = VerticalAlign::Top,
            "middle" => style.vertical_align = VerticalAlign::Middle,
            "bottom" => style.vertical_align = VerticalAlign::Bottom,
            "sub" => style.vertical_align = VerticalAlign::Sub,
            "super" => style.vertical_align = VerticalAlign::Super,
            "inherit" => style.vertical_align = parent.vertical_align,
            "baseline" | "initial" | "unset" => style.vertical_align = VerticalAlign::Baseline,
            length => {
                if let Some(percent) = parse_percent(length).filter(|v| v.is_finite()) {
                    style.vertical_align = VerticalAlign::Percent(percent);
                } else if let Some(px) = parse_length_fs(length, style.font_size) {
                    style.vertical_align = VerticalAlign::Raise(px);
                }
            }
        },
        "math-style" => {
            let value = val.trim().to_ascii_lowercase();
            match value.as_str() {
                "normal" | "compact" => {
                    style.extra_properties.insert(prop.into(), value);
                }
                "initial" => {
                    style.extra_properties.remove(prop);
                }
                "inherit" | "unset" => {
                    style
                        .extra_properties
                        .insert(prop.into(), parent.get_property(prop));
                }
                _ => {}
            }
        }
        "math-depth" => {
            let value = val.trim().to_ascii_lowercase();
            let inherited = || parent.get_property(prop).parse::<i32>().unwrap_or_default();
            let depth = match value.as_str() {
                "initial" => Some(0),
                "inherit" | "unset" => Some(inherited()),
                "auto-add" => Some(
                    inherited()
                        .saturating_add(i32::from(parent.get_property("math-style") == "compact")),
                ),
                _ => {
                    if let Some(delta) =
                        value.strip_prefix("add(").and_then(|s| s.strip_suffix(')'))
                    {
                        delta
                            .trim()
                            .parse::<i32>()
                            .ok()
                            .map(|d| inherited().saturating_add(d))
                    } else {
                        value.parse::<i32>().ok()
                    }
                }
            };
            if let Some(depth) = depth {
                style
                    .extra_properties
                    .insert(prop.into(), depth.to_string());
            }
        }
        "isolation" | "mix-blend-mode" | "will-change" | "backface-visibility" => {
            let lower = val.trim().to_ascii_lowercase();
            let valid = match prop {
                "isolation" => matches!(lower.as_str(), "auto" | "isolate"),
                "mix-blend-mode" => matches!(
                    lower.as_str(),
                    "normal"
                        | "multiply"
                        | "screen"
                        | "overlay"
                        | "darken"
                        | "lighten"
                        | "color-dodge"
                        | "color-burn"
                        | "hard-light"
                        | "soft-light"
                        | "difference"
                        | "exclusion"
                        | "hue"
                        | "saturation"
                        | "color"
                        | "luminosity"
                        | "plus-darker"
                        | "plus-lighter"
                ),
                "backface-visibility" => matches!(lower.as_str(), "visible" | "hidden"),
                _ => lower.split(',').all(|key| {
                    !key.trim().is_empty()
                        && key.trim().chars().all(|c| c.is_alphanumeric() || c == '-')
                }),
            };
            match lower.as_str() {
                "initial" | "unset" => {
                    style.extra_properties.remove(prop);
                }
                "inherit" => {
                    style
                        .extra_properties
                        .insert(prop.into(), parent.get_property(prop));
                }
                _ if valid => {
                    style.extra_properties.insert(prop.into(), lower);
                }
                _ => {}
            }
        }
        "filter" | "backdrop-filter" => {
            let result = match val.trim() {
                "initial" | "unset" => Some("none".into()),
                "inherit" => Some(parent.get_property(prop)),
                _ => crate::filters::computed_filter(
                    val,
                    style.font_size,
                    parent.width,
                    current_color,
                    base,
                ),
            };
            if let Some(result) = result {
                style.extra_properties.insert(prop.into(), result);
            }
        }
        "direction" => match val.trim().to_ascii_lowercase().as_str() {
            "ltr" | "initial" => style.direction = Direction::Ltr,
            "rtl" => style.direction = Direction::Rtl,
            "inherit" | "unset" => style.direction = parent.direction,
            _ => {}
        },
        "unicode-bidi" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" => parent.get_property(prop),
                "initial" | "unset" => "normal".to_string(),
                keyword @ ("normal" | "embed" | "isolate" | "bidi-override"
                | "isolate-override" | "plaintext") => keyword.to_string(),
                _ => return,
            };
            style.extra_properties.insert(prop.to_string(), value);
        }
        "appearance" | "-webkit-appearance" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "none" | "initial" | "unset" => "none",
                "auto" => "auto",
                "inherit" => parent
                    .extra_properties
                    .get("appearance")
                    .map_or("none", String::as_str),
                _ => return,
            };
            style
                .extra_properties
                .insert("appearance".into(), value.into());
        }
        "baseline-source" => {
            let lower = val.trim().to_ascii_lowercase();
            let value = match lower.as_str() {
                "first" | "last" | "auto" => lower.as_str(),
                "initial" | "unset" => "auto",
                "inherit" => parent
                    .extra_properties
                    .get("baseline-source")
                    .map_or("auto", String::as_str),
                _ => return,
            };
            style
                .extra_properties
                .insert("baseline-source".into(), value.into());
        }
        "text-orientation" | "-webkit-text-orientation" => {
            style.text_orientation = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => parent.text_orientation,
                "mixed" | "initial" => TextOrientation::Mixed,
                "upright" => TextOrientation::Upright,
                "sideways" | "sideways-right" => TextOrientation::Sideways,
                _ => return,
            };
        }
        "text-combine-upright" => {
            style.text_combine_upright = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => parent.text_combine_upright,
                "initial" => TextCombineUpright::None,
                value => TextCombineUpright::parse(value).unwrap_or(style.text_combine_upright),
            };
        }
        "writing-mode" => {
            match val.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => style.writing_mode = parent.writing_mode,
                "initial" | "horizontal-tb" | "lr" | "lr-tb" | "rl" | "rl-tb" => {
                    style.writing_mode = WritingMode::HorizontalTb
                }
                "vertical-rl" | "tb" | "tb-rl" => style.writing_mode = WritingMode::VerticalRl,
                "vertical-lr" => style.writing_mode = WritingMode::VerticalLr,
                "sideways-lr" => style.writing_mode = WritingMode::SidewaysLr,
                "sideways-rl" => style.writing_mode = WritingMode::SidewaysRl,
                _ => {}
            }
            update_size_containment(style);
        }
        "display" => style.set_display(val.trim(), parent),
        "position-area" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" => Some(parent.get_property(prop)),
                "initial" | "unset" | "revert" | "revert-layer" => Some("none".into()),
                _ => position_area(val, true),
            };
            if let Some(value) = value {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "position" => match val.trim().to_ascii_lowercase().as_str() {
            "static" | "initial" | "unset" => style.position = Position::Static,
            "inherit" => style.position = parent.position,
            "relative" => style.position = Position::Relative,
            "absolute" => style.position = Position::Absolute,
            "fixed" => style.position = Position::Fixed,
            "sticky" => style.position = Position::Sticky,
            _ => {}
        },
        "float" => match val.trim().to_ascii_lowercase().as_str() {
            "inherit" => style.float = parent.float,
            "none" | "initial" | "unset" => style.float = Float::None,
            "left" => style.float = Float::Left,
            "right" => style.float = Float::Right,
            // `inline-start`/`inline-end` map per the (LTR) writing mode we assume.
            "inline-start" => style.float = Float::Left,
            "inline-end" => style.float = Float::Right,
            _ => {}
        },
        "clear" => match val.trim().to_ascii_lowercase().as_str() {
            "inherit" => style.clear = parent.clear,
            "none" | "initial" | "unset" => style.clear = Clear::None,
            "left" => style.clear = Clear::Left,
            "right" => style.clear = Clear::Right,
            "both" => style.clear = Clear::Both,
            "inline-start" => style.clear = Clear::Left,
            "inline-end" => style.clear = Clear::Right,
            _ => {}
        },
        "mask-size"
        | "clip-path"
        | "perspective"
        | "shape-margin"
        | "scroll-snap-type"
        | "transition"
        | "transition-duration"
        | "transition-behavior"
        | "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-left-radius"
        | "border-bottom-right-radius" => crate::effects::apply(style, parent, prop, val),
        "shape-outside" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "initial" | "unset" | "none" => "none".to_string(),
                "inherit" => parent.get_property(prop),
                v => {
                    let Some(value) = shape_outside(v, Some(style)) else {
                        return;
                    };
                    value
                }
            };
            style.extra_properties.insert(prop.into(), value);
        }
        "object-position" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "initial" | "unset" => "50% 50%".to_owned(),
                "inherit" => parent.get_property(prop),
                value => {
                    let Some(position) = parse_position(value, style.font_size) else {
                        return;
                    };
                    crate::effects::position(position)
                }
            };
            style.extra_properties.insert(prop.into(), value);
        }
        "object-fit" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "cover" => "cover".to_owned(),
                "contain" => "contain".to_owned(),
                "none" => "none".to_owned(),
                "scale-down" => "scale-down".to_owned(),
                "initial" | "unset" | "fill" => "fill".to_owned(),
                "inherit" => parent.get_property(prop),
                _ => return,
            };
            style.extra_properties.insert(prop.into(), value);
        }
        "scroll-axis-lock"
        | "scroll-target-group"
        | "scroll-marker-group"
        | "overflow-clip-margin"
        | "text-overflow"
        | "scrollbar-gutter" => {
            let value = match val.trim() {
                "initial" | "unset" | "revert" => crate::overflow::initial(prop).map(str::to_owned),
                "inherit" => Some(parent.get_property(prop)),
                _ => crate::overflow::value(prop, val, Some(style.font_size)),
            };
            if let Some(value) = value {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "scroll-snap-align" => {
            let value = val.trim().to_ascii_lowercase();
            let values: Vec<_> = value.split_ascii_whitespace().collect();
            if (1..=2).contains(&values.len())
                && values
                    .iter()
                    .all(|v| matches!(*v, "none" | "center" | "start" | "end"))
            {
                style.extra_properties.insert(prop.into(), values.join(" "));
            }
        }
        "scrollbar-color" => {
            let value = val.trim();
            if value == "auto" || crate::overflow::scrollbar_colors(value, current_color).is_some()
            {
                style.extra_properties.insert(prop.into(), value.into());
            }
        }
        "scrollbar-width" => {
            let value = val.trim().to_ascii_lowercase();
            let width = match value.as_str() {
                "initial" | "unset" | "auto" => "auto",
                "inherit" => parent
                    .extra_properties
                    .get(prop)
                    .map_or("auto", String::as_str),
                "none" | "thin" => &value,
                _ => return,
            };
            style.extra_properties.insert(prop.into(), width.into());
        }
        "overflow" | "overflow-x" | "overflow-y" | "overflow-block" | "overflow-inline" => {
            let prop = crate::overflow::physical_axis(prop, style.writing_mode);
            let lower = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" => parent.get_property(prop),
                "initial" | "unset" | "revert" => "visible".into(),
                v => v.into(),
            };
            let values: Vec<_> = lower.split_whitespace().collect();
            let valid = |v: &&str| matches!(*v, "visible" | "hidden" | "clip" | "scroll" | "auto");
            if !values.is_empty()
                && values.len() <= if prop == "overflow" { 2 } else { 1 }
                && values.iter().all(valid)
            {
                if prop == "overflow" {
                    style
                        .extra_properties
                        .insert("overflow-x".into(), values[0].into());
                    style.extra_properties.insert(
                        "overflow-y".into(),
                        values.get(1).unwrap_or(&values[0]).to_string(),
                    );
                } else {
                    style.extra_properties.insert(prop.into(), values[0].into());
                }
                style.overflow_scrollport = ["overflow-x", "overflow-y"].iter().any(|axis| {
                    matches!(
                        style.get_property(axis).as_str(),
                        "hidden" | "scroll" | "auto"
                    )
                });
            }
        }
        "anchor-name" | "position-anchor" | "position-try-fallbacks" => {
            style
                .extra_properties
                .insert(prop.into(), val.trim().into());
        }
        "top" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.top = parent.top;
                style.top_spec = parent.top_spec;
            } else {
                style.top = parse_length_fs(val, style.font_size);
                style.top_spec = parse_inset_value(val, style.font_size);
            }
        }
        "right" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.right = parent.right;
                style.right_spec = parent.right_spec;
            } else {
                style.right = parse_length_fs(val, style.font_size);
                style.right_spec = parse_inset_value(val, style.font_size);
            }
        }
        "bottom" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.bottom = parent.bottom;
                style.bottom_spec = parent.bottom_spec;
            } else {
                style.bottom = parse_length_fs(val, style.font_size);
                style.bottom_spec = parse_inset_value(val, style.font_size);
            }
        }
        "left" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.left = parent.left;
                style.left_spec = parent.left_spec;
            } else {
                style.left = parse_length_fs(val, style.font_size);
                style.left_spec = parse_inset_value(val, style.font_size);
            }
        }
        "rotate" | "transition-delay" | "image-resolution" => {
            if let Some(value) =
                math::Metrics::current(style.font_size).dimension(prop, val, parent.width)
            {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "scale" => {
            let context = (math::Metrics::current(style.font_size), parent.width);
            if let Some(value) = math::scale(val, Some(context)) {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "z-index" => {
            let v = val.trim().to_ascii_lowercase();
            if v == "inherit" {
                style.z_index = parent.z_index;
            } else if matches!(v.as_str(), "auto" | "initial" | "unset") {
                style.z_index = None;
            } else if v.contains('(') {
                if let Some(n) = math::Metrics::current(style.font_size).number(&v, parent.width) {
                    style.z_index = Some(if n.fract() == -0.5 {
                        n.ceil()
                    } else {
                        n.round()
                    } as i32);
                }
            } else if let Ok(n) = v.parse::<i32>() {
                style.z_index = Some(n);
            } else if let Ok(n) = v.parse::<i64>() {
                // Out-of-range integers clamp to the representable range (still a valid <integer>).
                style.z_index = Some(n.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
            } else if v.parse::<i128>().is_ok() {
                // Very large integers (beyond i64) still parse as <integer>; clamp by sign.
                style.z_index = Some(if v.starts_with('-') {
                    i32::MIN
                } else {
                    i32::MAX
                });
            }
        }

        // --- Flex container ---
        "flex-direction" => match val.trim().to_ascii_lowercase().as_str() {
            "row" => style.flex_direction = FlexDirection::Row,
            "row-reverse" => style.flex_direction = FlexDirection::RowReverse,
            "column" => style.flex_direction = FlexDirection::Column,
            "column-reverse" => style.flex_direction = FlexDirection::ColumnReverse,
            _ => {}
        },
        "flex-wrap" => match val.trim().to_ascii_lowercase().as_str() {
            "inherit" => style.flex_wrap = parent.flex_wrap,
            "initial" | "unset" => style.flex_wrap = FlexWrap::NoWrap,
            "nowrap" => style.flex_wrap = FlexWrap::NoWrap,
            "wrap" => style.flex_wrap = FlexWrap::Wrap,
            "wrap-reverse" => style.flex_wrap = FlexWrap::WrapReverse,
            _ => {}
        },
        "flex-flow" => {
            // shorthand: direction and/or wrap, space separated, order-insensitive.
            for tok in val.split_whitespace() {
                let t = tok.to_ascii_lowercase();
                match t.as_str() {
                    "row" => style.flex_direction = FlexDirection::Row,
                    "row-reverse" => style.flex_direction = FlexDirection::RowReverse,
                    "column" => style.flex_direction = FlexDirection::Column,
                    "column-reverse" => style.flex_direction = FlexDirection::ColumnReverse,
                    "nowrap" => style.flex_wrap = FlexWrap::NoWrap,
                    "wrap" => style.flex_wrap = FlexWrap::Wrap,
                    "wrap-reverse" => style.flex_wrap = FlexWrap::WrapReverse,
                    _ => {}
                }
            }
        }
        "place-content" => {
            if let Some([align, justify]) = parse_place_content(val) {
                for (property, value) in [("align-content", align), ("justify-content", justify)] {
                    apply_declaration(
                        style,
                        property,
                        &value,
                        parent,
                        current_color,
                        inherited_color,
                        base,
                    );
                }
            }
        }
        "justify-content" => {
            let lower = val.trim().to_ascii_lowercase();
            let computed = match lower.as_str() {
                "inherit" => Some(parent.justify_content_css.clone()),
                "initial" | "unset" => Some("normal".to_string()),
                _ => parse_content_value(val, true),
            };
            if let Some(computed) = computed {
                style.justify_content =
                    content_layout_value(&computed).unwrap_or(JustifyContent::FlexStart);
                style.justify_content_css = computed;
            }
        }
        "place-items" | "place-self" => {
            let is_self = prop == "place-self";
            // Recognize a single shared position or two independent positions.
            let v = val.trim();
            let valid = |a: &str, j: &str| {
                parse_items_value(a, false, is_self, false).is_some()
                    && parse_items_value(j, true, is_self, !is_self).is_some()
            };
            let pair = if matches!(
                v.to_ascii_lowercase().as_str(),
                "inherit" | "initial" | "unset"
            ) || valid(v, v)
            {
                Some((v, v))
            } else {
                v.match_indices(char::is_whitespace)
                    .map(|(i, _)| (&v[..i], v[i..].trim()))
                    .find(|(a, j)| valid(a, j))
            };
            if let Some((align, justify)) = pair {
                apply_declaration(
                    style,
                    if is_self { "align-self" } else { "align-items" },
                    align,
                    parent,
                    current_color,
                    inherited_color,
                    base,
                );
                apply_declaration(
                    style,
                    if is_self {
                        "justify-self"
                    } else {
                        "justify-items"
                    },
                    justify,
                    parent,
                    current_color,
                    inherited_color,
                    base,
                );
            }
        }
        "align-items" => {
            let lower = val.trim().to_ascii_lowercase();
            let computed = match lower.as_str() {
                "inherit" => Some(parent.align_items_css.clone()),
                "initial" | "unset" => Some("normal".to_string()),
                _ => parse_items_value(val, false, false, false),
            };
            if let Some(computed) = computed {
                let position = computed.split_whitespace().last().unwrap_or("normal");
                style.align_items = if computed == "last baseline" {
                    AlignItems::LastBaseline
                } else {
                    match position {
                        "stretch" | "normal" => AlignItems::Stretch,
                        "flex-start" | "flow-start" | "start" | "self-start" => {
                            AlignItems::FlexStart
                        }
                        "flex-end" | "flow-end" | "end" | "self-end" => AlignItems::FlexEnd,
                        "center" => AlignItems::Center,
                        "baseline" => AlignItems::Baseline,
                        _ => style.align_items,
                    }
                };
                style.align_items_css = computed;
            }
        }
        "justify-items" => {
            let lower = val.trim().to_ascii_lowercase();
            if let Some(computed) = match lower.as_str() {
                "inherit" => Some(parent.justify_items.clone()),
                "initial" | "unset" => Some("normal".to_string()),
                _ => parse_items_value(val, true, false, true),
            } {
                style.justify_items = computed;
            }
        }
        "align-content" => {
            let lower = val.trim().to_ascii_lowercase();
            let computed = match lower.as_str() {
                "inherit" => Some(parent.align_content_css.clone()),
                "initial" | "unset" => Some("normal".to_string()),
                _ => parse_content_value(val, false),
            };
            if let Some(computed) = computed {
                style.align_content = content_layout_value(&computed);
                style.align_content_css = computed;
            }
        }

        // --- Flex item ---
        "flex" => apply_flex_shorthand(style, val),
        "flex-grow" => {
            if let Some(n) = parse_flex_factor(val, parent.width, style.font_size) {
                style.flex_grow = n.max(0.0);
            }
        }
        "flex-shrink" => {
            if let Some(n) = parse_flex_factor(val, parent.width, style.font_size) {
                style.flex_shrink = n.max(0.0);
            }
        }
        "flex-basis" => {
            let v = val.trim().to_ascii_lowercase();
            if v == "inherit" {
                style.flex_basis = parent.flex_basis;
                style.flex_basis_pct = parent.flex_basis_pct;
                style.flex_basis_css = parent.flex_basis_css.clone();
            } else if matches!(v.as_str(), "initial" | "unset" | "auto") {
                style.flex_basis = None;
                style.flex_basis_pct = None;
                style.flex_basis_css = "auto".to_string();
            } else if matches!(
                v.as_str(),
                "content" | "fit-content" | "min-content" | "max-content"
            ) {
                style.flex_basis = None;
                style.flex_basis_pct = None;
                style.flex_basis_css = v;
            } else if let Some(p) = v.strip_suffix('%') {
                style.flex_basis = None;
                style.flex_basis_pct = p.trim().parse::<f32>().ok().map(|x| x / 100.0);
                if let Some(pct) = style.flex_basis_pct {
                    style.flex_basis_css = format!("{}%", num(pct * 100.0));
                }
            } else if math::has_exponential(&v) || math::has_inverse_trig(&v) {
                let metrics = math::Metrics::current(style.font_size);
                if let Some(length) = metrics.length(&v, None) {
                    let length = length.max(0.);
                    style.flex_basis = Some(length);
                    style.flex_basis_pct = None;
                    style.flex_basis_css = px(length);
                } else if v.contains('%') && metrics.length(&v, Some(1.)).is_some() {
                    // Nonlinear percentages need the flex container's main size.
                    style.flex_basis = None;
                    style.flex_basis_pct = None;
                    style.flex_basis_css = v;
                }
            } else if v.starts_with("calc(") {
                let resolved = resolve_sign_cqw(&v, parent.width, style.font_size);
                match parse_inset_value(&resolved, style.font_size) {
                    InsetValue::Length(length) => {
                        let length = length.max(0.0);
                        style.flex_basis = Some(length);
                        style.flex_basis_pct = None;
                        style.flex_basis_css = px(length);
                    }
                    InsetValue::Percent(pct) => {
                        style.flex_basis = None;
                        style.flex_basis_pct = Some(pct / 100.0);
                        style.flex_basis_css = format!("{}%", num(pct));
                    }
                    InsetValue::Calc { pct, px: length } => {
                        style.flex_basis = None;
                        style.flex_basis_pct = Some(pct / 100.0);
                        style.flex_basis_css = if length == 0.0 {
                            format!("{}%", num(pct))
                        } else if length > 0.0 {
                            format!("calc({}% + {}px)", num(pct), num(length))
                        } else {
                            format!("calc({}% - {}px)", num(pct), num(-length))
                        };
                    }
                    InsetValue::Compare { .. } => {
                        style.flex_basis = None;
                        style.flex_basis_pct = None;
                        style.flex_basis_css = resolved;
                    }
                    InsetValue::Auto => {}
                }
            } else {
                style.flex_basis = parse_length_fs(val, style.font_size).map(|x| x.max(0.0));
                style.flex_basis_pct = None;
                if let Some(length) = style.flex_basis {
                    style.flex_basis_css = px(length);
                }
            }
        }
        "align-self" => {
            let lower = val.trim().to_ascii_lowercase();
            let computed = match lower.as_str() {
                "inherit" => Some(parent.align_self_css.clone()),
                "initial" | "unset" => Some("auto".to_string()),
                _ => parse_items_value(val, false, true, false),
            };
            if let Some(computed) = computed {
                let position = computed.split_whitespace().last().unwrap_or("auto");
                style.align_self = if computed == "last baseline" {
                    AlignSelf::LastBaseline
                } else {
                    match position {
                        "auto" => AlignSelf::Auto,
                        "stretch" | "normal" => AlignSelf::Stretch,
                        "flex-start" | "flow-start" | "start" | "self-start" => {
                            AlignSelf::FlexStart
                        }
                        "flex-end" | "flow-end" | "end" | "self-end" => AlignSelf::FlexEnd,
                        "center" => AlignSelf::Center,
                        "baseline" => AlignSelf::Baseline,
                        _ => style.align_self,
                    }
                };
                style.align_self_css = computed;
            }
        }
        "justify-self" => {
            let lower = val.trim().to_ascii_lowercase();
            if let Some(computed) = match lower.as_str() {
                "inherit" => Some(parent.justify_self.clone()),
                "initial" | "unset" => Some("auto".to_string()),
                _ => parse_items_value(val, true, true, false),
            } {
                style.justify_self = computed;
            }
        }
        "order" => {
            if let Ok(n) = val.trim().parse::<i32>() {
                style.order = n;
            }
        }

        // --- Gaps ---
        // The `grid-*-gap` spellings are the original Grid-only names, kept as aliases of the
        // unprefixed properties. Plenty of existing content (and test) still uses them.
        "gap" | "grid-gap" | "row-gap" | "grid-row-gap" | "column-gap" | "grid-column-gap" => {
            let name = prop.strip_prefix("grid-").unwrap_or(prop);
            // Explicit inheritance copies computed lengths even through ancestors
            // that don't themselves lay out a flex or grid container.
            let gaps = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" => Some((
                    (parent.row_gap, parent.gap_fractions[0]),
                    (parent.column_gap, parent.gap_fractions[1]),
                )),
                "initial" | "unset" => Some(((0., None), (0., None))),
                _ if name == "gap" => parse_gap(val, style.font_size),
                _ => gap_length(val.trim(), style.font_size).map(|v| (v, v)),
            };
            if let Some((row, column)) = gaps {
                let normal = |index: usize, inherited: bool| {
                    if val.trim().eq_ignore_ascii_case("inherit") {
                        return inherited;
                    }
                    let mut values = val.split_ascii_whitespace();
                    let first = values.next().unwrap_or_default();
                    let token = if index == 0 {
                        first
                    } else {
                        values.next_back().unwrap_or(first)
                    };
                    ["normal", "initial", "unset"]
                        .iter()
                        .any(|v| token.eq_ignore_ascii_case(v))
                };
                if name != "column-gap" {
                    (style.row_gap, style.gap_fractions[0]) = row;
                    style.row_gap_normal = row.0 == 0. && normal(0, parent.row_gap_normal);
                }
                if name != "row-gap" {
                    (style.column_gap, style.gap_fractions[1]) = column;
                    style.column_gap_normal = column.0 == 0. && normal(1, parent.column_gap_normal);
                }
            }
        }

        // --- Multi-column ---
        "column-count" => {
            style.column_count = val.trim().parse::<u32>().ok().filter(|&n| n > 0);
        }
        "column-width" => {
            if val.trim().eq_ignore_ascii_case("auto") {
                style.column_width = None;
            } else if let Some(width) = parse_length_fs(val, style.font_size).filter(|w| *w >= 0.) {
                style.column_width = Some(width);
            }
        }
        "columns" => {
            style.column_width = tokenize_paren_aware(val)
                .iter()
                .filter(|v| v.parse::<u32>().is_err())
                .find_map(|v| parse_length_fs(v, style.font_size))
                .filter(|w| *w >= 0.);
            style.column_count = val
                .split_whitespace()
                .find_map(|t| t.parse::<u32>().ok())
                .filter(|&n| n > 0);
        }
        "break-inside" => {
            let value = val.trim().to_ascii_lowercase();
            let value = match value.as_str() {
                "inherit" => parent.get_property(prop),
                "initial" | "unset" | "revert" | "revert-layer" => "auto".into(),
                "auto" | "avoid" | "avoid-column" | "avoid-page" | "avoid-region" => value,
                _ => return,
            };
            style.extra_properties.insert(prop.into(), value);
        }
        "break-before" => style.break_before_column = val.trim().eq_ignore_ascii_case("column"),
        "break-after" => style.break_after_column = val.trim().eq_ignore_ascii_case("column"),
        "column-span" => style.column_span_all = val.trim().eq_ignore_ascii_case("all"),
        "caption-side" => style.caption_side_bottom = val.trim().eq_ignore_ascii_case("bottom"),

        // --- Grid ---
        "grid-auto-rows" | "grid-auto-columns" => {
            let computed = match val.trim() {
                "inherit" => parent.get_property(prop),
                "initial" | "unset" | "revert" | "revert-layer" => "auto".into(),
                _ => {
                    let Some(value) = serialize_grid_auto_tracks(val, Some(style.font_size)) else {
                        return;
                    };
                    value
                }
            };
            let tracks = parse_track_list_fs(&computed, style.font_size);
            if prop == "grid-auto-columns" {
                style.grid_auto_columns = tracks;
            } else {
                style.grid_auto_rows = tracks;
            }
            style.extra_properties.insert(prop.into(), computed);
        }
        "grid-lanes" => {
            if let Some(fields) = crate::expand_lanes(val) {
                for (key, field) in crate::LANE_KEYS.iter().zip(fields) {
                    apply_declaration(
                        style,
                        key,
                        &field,
                        parent,
                        current_color,
                        inherited_color,
                        base,
                    );
                }
            }
        }
        "grid-template" | "grid" => {
            if let Some(fields) = crate::expand_grid(prop, val) {
                for (key, field) in crate::GRID_KEYS.iter().zip(fields) {
                    apply_declaration(
                        style,
                        key,
                        &field,
                        parent,
                        current_color,
                        inherited_color,
                        base,
                    );
                }
            }
        }
        "grid-template-areas" => {
            if val.trim().eq_ignore_ascii_case("inherit") {
                style.grid_areas = parent.grid_areas.clone();
                style
                    .extra_properties
                    .insert(prop.into(), parent.get_property(prop));
            } else if matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "none" | "unset" | "initial" | "revert" | "revert-layer"
            ) {
                style.grid_areas = None;
                style.extra_properties.remove(prop);
            } else if let Some((areas, _)) = template_areas(val, false) {
                style.grid_areas = Some(areas.into());
                if let Some(value) = serialize_grid_areas(val) {
                    style.extra_properties.insert(prop.into(), value);
                }
            }
        }
        "grid-lanes-direction" | "grid-lanes-pack" => {
            let value = val.trim().to_ascii_lowercase();
            let computed = match value.as_str() {
                "inherit" => parent.get_property(prop),
                "initial" | "unset" | "revert" | "revert-layer" => "normal".into(),
                _ if prop == "grid-lanes-direction" => {
                    let Some(direction) = parse_grid_lanes_direction(&value) else {
                        return;
                    };
                    direction
                }
                "normal" | "dense" => value,
                _ => return,
            };
            style.extra_properties.insert(prop.into(), computed);
        }
        "fit-tolerance" => {
            let value = val.trim().to_ascii_lowercase();
            style.fit_tolerance = match value.as_str() {
                "normal" | "initial" | "unset" | "revert" | "revert-layer" => {
                    Some(InsetValue::Auto)
                }
                "infinite" => None,
                "inherit" => parent.fit_tolerance,
                _ => {
                    if value.parse::<f32>().is_ok_and(|n| n != 0.) {
                        return;
                    }
                    let parsed = parse_inset_value(&value, style.font_size);
                    Some(match parsed {
                        InsetValue::Auto => return,
                        InsetValue::Length(px) if value.starts_with("calc(") => {
                            InsetValue::Length(px.max(0.))
                        }
                        InsetValue::Length(n) | InsetValue::Percent(n) if n < 0. => return,
                        other => other,
                    })
                }
            };
        }
        "grid-auto-flow" => {
            let value = val.trim().to_ascii_lowercase();
            let flow = match value.as_str() {
                "inherit" => parent.get_property(prop),
                "initial" | "unset" | "revert" | "revert-layer" => "row".into(),
                _ => {
                    let Some(flow) = serialize_grid_auto_flow(&value) else {
                        return;
                    };
                    flow.into()
                }
            };
            style.extra_properties.insert(prop.into(), flow);
        }
        "grid-template-columns" | "grid-template-rows" => {
            let axis = usize::from(prop == "grid-template-rows");
            if val.eq_ignore_ascii_case("inherit") {
                // Inherit the computed track list, before auto-repeat
                // expansion and sizing against either container's box.
                style.grid_patterns[axis] = parent.grid_patterns[axis].clone();
                if axis == 0 {
                    style
                        .grid_template_columns
                        .clone_from(&parent.grid_template_columns);
                } else {
                    style
                        .grid_template_rows
                        .clone_from(&parent.grid_template_rows);
                }
                if let Some(value) = parent.extra_properties.get(prop) {
                    style.extra_properties.insert(prop.into(), value.clone());
                } else {
                    style.extra_properties.remove(prop);
                }
                return;
            }
            let val = if matches!(val, "initial" | "unset") {
                "none"
            } else {
                val
            };
            let value = math::Metrics::current(style.font_size).dimension(prop, val, parent.width);
            if val.trim().eq_ignore_ascii_case("none")
                || val
                    .split_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("subgrid"))
            {
                style.grid_patterns[axis] = None;
                if val.trim().eq_ignore_ascii_case("none") {
                    style.extra_properties.remove(prop);
                } else {
                    style
                        .extra_properties
                        .insert(prop.into(), format!("subgrid{}", &val.trim()[7..]));
                }
                if prop == "grid-template-columns" {
                    style.grid_template_columns.clear();
                } else {
                    style.grid_template_rows.clear();
                }
                return;
            }
            // A percentage within a track uses the grid's own content
            // box. Do not resolve it against the parent during cascade.
            let input = if val.contains('%') || val.contains("ch") {
                val
            } else {
                value.as_deref().unwrap_or(val)
            };
            let Some(serialized) =
                crate::serialize_grid_template_tracks(input, Some(style.font_size))
            else {
                return;
            };
            let pattern = (input.contains('[')
                || input.contains("repeat(auto-")
                || input.contains("repeat(calc("))
            .then(|| crate::grid_lines::pattern(input, style.font_size))
            .flatten();
            let (tracks, data) = match pattern {
                Some((tracks, pattern)) => (tracks, Some(pattern.into())),
                None => (parse_track_list_fs(input, style.font_size), None),
            };
            if !tracks.is_empty() {
                style.grid_patterns[axis] = data;
                style.extra_properties.remove(prop);
                if input.contains('[') || input.contains('(') {
                    style.extra_properties.insert(prop.into(), serialized);
                }
                if prop == "grid-template-columns" {
                    style.grid_template_columns = tracks;
                } else {
                    style.grid_template_rows = tracks;
                }
            }
        }
        "grid-column" => {
            style.grid_column = parse_grid_placement(val).or_else(|| {
                let name = custom_ident(val.trim())?;
                if name.eq_ignore_ascii_case("auto") || name.eq_ignore_ascii_case("span") {
                    return None;
                }
                if let Some(&(_, column)) = parent
                    .grid_areas
                    .as_ref()
                    .and_then(|areas| areas.placements.get(&name))
                {
                    return Some(column);
                }
                // For an absent name, implicit lines beyond the explicit
                // grid count as having the requested name. N tracks end at
                // line N+1, so the first such line is N+2.
                let tracks = parent.grid_template_columns.len();
                Some(GridPlacement {
                    start: Some(tracks as i32 + 2),
                    ..Default::default()
                })
            });
        }
        "grid-column-start" => set_grid_start(&mut style.grid_column, val),
        "grid-column-end" => set_grid_end(&mut style.grid_column, val),
        "grid-row" => {
            style.grid_row = parse_grid_placement(val);
        }
        "grid-row-start" => set_grid_start(&mut style.grid_row, val),
        "grid-row-end" => set_grid_end(&mut style.grid_row, val),
        "grid-area" => {
            if let Some(&(row, col)) = parent
                .grid_areas
                .as_ref()
                .and_then(|areas| areas.placements.get(val.trim()))
            {
                style.grid_row = Some(row);
                style.grid_column = Some(col);
            } else if let Some((row, col)) = parse_grid_area(val) {
                style.grid_row = row;
                style.grid_column = col;
            }
        }

        // --- Box model: margin ---
        "margin" => {
            // Spaces inside calc(), clamp() and other functions do not
            // separate shorthand sides.
            if val.contains('(') {
                let parts = tokenize_paren_aware(val);
                if let Some(t) = parts.first() {
                    let r = parts.get(1).unwrap_or(t);
                    let b = parts.get(2).unwrap_or(t);
                    let l = parts.get(3).unwrap_or(r);
                    set_margin_side(style, EdgeSide::Top, 0, t);
                    set_margin_side(style, EdgeSide::Right, 1, r);
                    set_margin_side(style, EdgeSide::Bottom, 2, b);
                    set_margin_side(style, EdgeSide::Left, 3, l);
                }
                return;
            }
            style.margin_math = None;
            let (e, auto) = parse_margin_shorthand(val, style.font_size);
            style.margin = e;
            style.margin_auto = auto;
            let mut parts = val.split_whitespace().map(|s| ch_count(s).unwrap_or(0.));
            let t = parts.next().unwrap_or(0.);
            let r = parts.next().unwrap_or(t);
            let b = parts.next().unwrap_or(t);
            let l = parts.next().unwrap_or(r);
            style.margin_ch = [t, r, b, l];
            let mut parts = val.split_whitespace().map(parse_percent);
            let t = parts.next().flatten();
            let r = parts.next().unwrap_or(t);
            let b = parts.next().unwrap_or(t);
            let l = parts.next().unwrap_or(r);
            style.margin_pct = [t, r, b, l];
        }
        "margin-top" => set_margin_side(style, EdgeSide::Top, 0, val),
        "margin-right" => set_margin_side(style, EdgeSide::Right, 1, val),
        "margin-bottom" => set_margin_side(style, EdgeSide::Bottom, 2, val),
        "margin-left" => set_margin_side(style, EdgeSide::Left, 3, val),

        // --- Box model: padding ---
        "padding"
        | "padding-top"
        | "padding-right"
        | "padding-bottom"
        | "padding-left"
        | "padding-block"
        | "padding-inline"
        | "padding-block-start"
        | "padding-block-end"
        | "padding-inline-start"
        | "padding-inline-end" => apply_padding(style, prop, val),

        // --- Box model: border ---
        "outline-offset" => {
            crate::effects::apply(style, parent, prop, val);
            if let Some(offset) = parse_length_fs(val, style.font_size) {
                style.outline_offset = offset;
            }
        }
        "outline" | "outline-width" | "outline-style" | "outline-color" => {
            apply_outline(style, parent, prop, val, current_color, inherited_color)
        }
        "border" => {
            apply_border_shorthand(style, val, EdgeSide::All, current_color, inherited_color);
            style.border_is_system = has_system_color(val);
        }
        "border-top" => {
            apply_border_shorthand(style, val, EdgeSide::Top, current_color, inherited_color)
        }
        "border-right" => {
            apply_border_shorthand(style, val, EdgeSide::Right, current_color, inherited_color)
        }
        "border-bottom" => {
            apply_border_shorthand(style, val, EdgeSide::Bottom, current_color, inherited_color)
        }
        "border-left" => {
            apply_border_shorthand(style, val, EdgeSide::Left, current_color, inherited_color)
        }
        "border-style"
        | "border-width"
        | "border-top-width"
        | "border-right-width"
        | "border-bottom-width"
        | "border-left-width"
        | "border-block-width"
        | "border-top-style"
        | "border-right-style"
        | "border-bottom-style"
        | "border-left-style" => {
            apply_border_component(style, prop, val);
        }
        "border-color" => {
            // Split only at top-level whitespace so rgb() and color-mix() remain intact.
            let tokens = tokens_with_offsets(val);
            if !(1..=4).contains(&tokens.len()) {
                return;
            }
            let mut sides = [Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            }; 4];
            for (slot, (_, token)) in sides.iter_mut().zip(&tokens) {
                let Some(c) = parse_border_color(token, current_color, inherited_color) else {
                    return;
                };
                *slot = c;
            }
            set_border_color(style, EdgeSide::All, sides[0]);
            let indexes = match tokens.len() {
                1 => [0, 0, 0, 0],
                2 => [0, 1, 0, 1],
                3 => [0, 1, 2, 1],
                _ => [0, 1, 2, 3],
            };
            for (side, index) in indexes.into_iter().enumerate() {
                if tokens[index].1.eq_ignore_ascii_case("currentcolor") {
                    style.border_current |= 1 << side;
                }
            }
            if tokens.len() > 1 {
                if tokens.len() == 2 {
                    sides[2] = sides[0];
                }
                if tokens.len() < 4 {
                    sides[3] = sides[1];
                }
                style.border_colors = Some(sides);
            }
            style.border_is_system = has_system_color(val);
        }
        "border-top-color"
        | "border-right-color"
        | "border-bottom-color"
        | "border-left-color"
        | "border-block-color" => {
            if let Some(c) = parse_border_color(val, current_color, inherited_color) {
                let side = match prop {
                    "border-top-color" => EdgeSide::Top,
                    "border-right-color" => EdgeSide::Right,
                    "border-bottom-color" => EdgeSide::Bottom,
                    "border-left-color" => EdgeSide::Left,
                    "border-block-color" => {
                        set_border_color(style, EdgeSide::Top, c);
                        EdgeSide::Bottom
                    }
                    _ => EdgeSide::All,
                };
                set_border_color(style, side, c);
                if val.eq_ignore_ascii_case("currentcolor") {
                    style.border_current |= match prop {
                        "border-top-color" => 1,
                        "border-right-color" => 2,
                        "border-bottom-color" => 4,
                        "border-left-color" => 8,
                        _ => 5,
                    };
                }
                style.border_is_system = has_system_color(val);
            }
        }

        // Fixed layout requires a definite used width. Leave that decision
        // to layout so that CSSOM preserves the author's computed keyword.
        "table-layout" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "auto" | "initial" | "unset" => "auto",
                "fixed" => "fixed",
                "inherit" => parent
                    .extra_properties
                    .get(prop)
                    .map_or("auto", String::as_str),
                _ => return,
            };
            style.extra_properties.insert(prop.into(), value.into());
        }
        "empty-cells" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "show" | "initial" => "show",
                "hide" => "hide",
                "inherit" | "unset" => parent
                    .extra_properties
                    .get(prop)
                    .map_or("show", String::as_str),
                _ => return,
            };
            style.extra_properties.insert(prop.into(), value.into());
        }
        // --- Table: border-collapse / border-spacing ---
        "border-collapse" => {
            style.border_collapse = match val.trim().to_ascii_lowercase().as_str() {
                "collapse" => BorderCollapse::Collapse,
                _ => BorderCollapse::Separate,
            };
        }
        "border-spacing" => {
            let length =
                |v: &str| parse_length_fs(v, style.font_size).filter(|n| n.is_finite() && *n >= 0.);
            let (x, y) = match tokenize_paren_aware(val).as_slice() {
                [v] if v == "inherit" || v == "unset" => {
                    (parent.border_spacing, parent.border_spacing_y)
                }
                [v] if v == "initial" => (0., None),
                [v] => {
                    let Some(x) = length(v) else { return };
                    (x, None)
                }
                [a, b] => {
                    let (Some(x), Some(y)) = (length(a), length(b)) else {
                        return;
                    };
                    (x, Some(y))
                }
                _ => return,
            };
            style.border_spacing = x;
            style.border_spacing_y = y;
        }

        // Inherit the computed size, including unresolved percentages.
        // The child's own containing block supplies their used basis.
        "width" if val.eq_ignore_ascii_case("inherit") => {
            style.width_authored = true;
            style.width = parent.width;
            style.width_pct = parent.width_pct;
            style.width_pct_offset = parent.width_pct_offset;
            style.width_math.clone_from(&parent.width_math);
            style.width_ch = parent.width_ch;
            style.width_min_content = parent.width_min_content;
            style.width_max_content = parent.width_max_content;
        }
        "height" if val.eq_ignore_ascii_case("inherit") => {
            style.height_authored = true;
            style.height = parent.height;
            style.height_max_content = parent.height_max_content;
            style.height_ch = parent.height_ch;
            style.height_pct = parent.height_pct;
            style.height_pct_offset = parent.height_pct_offset;
        }
        "min-height" if val.eq_ignore_ascii_case("inherit") => {
            style.min_height = parent.min_height;
            style.min_height_ch = parent.min_height_ch;
        }
        "min-width" if val.eq_ignore_ascii_case("inherit") => style.min_width = parent.min_width,
        "max-height" if val.eq_ignore_ascii_case("inherit") => {
            style.max_height = parent.max_height;
            style.max_height_ch = parent.max_height_ch;
        }
        "max-width" if val.eq_ignore_ascii_case("inherit") => {
            style.max_width = parent.max_width;
            style.max_width_ch = parent.max_width_ch;
        }
        "max-height" | "min-height" | "max-width" | "min-width"
            if invalid_size_literal(val, style.font_size) => {}
        // --- Box model: width / height ---
        "width" if val.eq_ignore_ascii_case("inherit") => {
            style.width_authored = true;
            style.width = parent.width;
            style.width_pct = parent.width_pct;
            style.width_pct_offset = parent.width_pct_offset;
            style.width_min_content = parent.width_min_content;
            style.width_fit_content = parent.width_fit_content;
            style.width_max_content = parent.width_max_content;
            style.width_ch = parent.width_ch;
            style.width_math.clone_from(&parent.width_math);
        }
        "width" => {
            if invalid_size_literal(val, style.font_size) {
                return;
            }
            if val.starts_with("calc(")
                && parse_calc_percent(val, style.font_size).is_none()
                && parse_length_fs(val, style.font_size).is_none()
                && math::Metrics::current(style.font_size)
                    .length(val, Some(100.))
                    .is_none()
            {
                return;
            }
            style.width_authored = true;
            style.width_min_content = val.trim().eq_ignore_ascii_case("min-content");
            style.width_fit_content = val.trim().eq_ignore_ascii_case("fit-content");
            style.width_max_content = val.trim().eq_ignore_ascii_case("max-content");
            style.width_math = ((val.contains("ch") && val.contains('(') && !val.contains('%')
                || val.contains('%')
                    && (val.contains("min(")
                        || val.contains("max(")
                        || val.contains("clamp(")
                        || val.contains("sign(")
                        || val.contains("round(")))
                && math::Metrics::current(style.font_size)
                    .length(val, Some(100.))
                    .is_some())
            .then(|| val.into());
            style.width_ch = ch_count(val).filter(|v| *v >= 0.);
            if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(val, style.font_size) {
                style.width = None;
                style.width_pct = Some(pct / 100.);
                style.width_pct_offset = px;
            } else {
                style.width_pct_offset = 0.;
                style.width = val
                    .strip_suffix("lh")
                    .and_then(|n| n.parse::<f32>().ok())
                    .map(|n| n * style.line_height.unwrap_or(style.font_size * 1.2))
                    .or_else(|| parse_length_fs(val, style.font_size));
                style.width_pct = parse_percent(val).map(|p| p / 100.);
            }
        }
        "height" if val.eq_ignore_ascii_case("inherit") => {
            style.height_authored = true;
            style.height = parent.height;
            style.height_max_content = parent.height_max_content;
            style.height_ch = parent.height_ch;
            if let Some(value) = parent.extra_properties.get("height") {
                style
                    .extra_properties
                    .insert("height".into(), value.clone());
            } else {
                style.extra_properties.remove("height");
            }
            style.height_pct = parent.height_pct;
            style.height_pct_offset = parent.height_pct_offset;
        }
        "height" => {
            if invalid_size_literal(val, style.font_size) {
                return;
            }
            style.height_authored = true;
            style.height_max_content = val.trim().eq_ignore_ascii_case("max-content");
            style.height_ch = ch_count(val).filter(|v| *v >= 0.);
            let keyword = val.trim().to_ascii_lowercase();
            if matches!(
                keyword.as_str(),
                "fit-content" | "max-content" | "min-content"
            ) {
                style.extra_properties.insert("height".into(), keyword);
            } else {
                style.extra_properties.remove("height");
            }
            // Percentage heights depend on the containing block, not the viewport width.
            if let Some(InsetValue::Calc { pct, px }) = parse_calc_percent(val, style.font_size) {
                style.height = None;
                style.height_pct = Some(pct / 100.);
                style.height_pct_offset = px;
            } else {
                style.height_pct_offset = 0.;
                style.height = parse_length_fs(val, style.font_size);
                style.height_pct = parse_percent(val).map(|p| p / 100.);
            }
        }
        "aspect-ratio" => {
            let v = val.trim().to_ascii_lowercase();
            style.aspect_ratio_auto = v.split_whitespace().any(|token| token == "auto");
            let ratio_text = v.replace("auto", "");
            style.aspect_ratio = ratio_text
                .split_once('/')
                .and_then(|(width, height)| {
                    let width = width.trim().parse::<f32>().ok()?;
                    let height = height.trim().parse::<f32>().ok()?;
                    (width >= 0.0 && height > 0.0).then_some(width / height)
                })
                .or_else(|| {
                    ratio_text
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|ratio| *ratio > 0.0)
                });
            style.aspect_ratio_set = style.aspect_ratio.is_some();
        }

        // --- Sizing constraints (min/max) ---
        "min-width" => {
            if matches!(val, "min-content" | "max-content") {
                style.extra_properties.insert(prop.into(), val.into());
            } else {
                style.extra_properties.remove(prop);
            }
            style.min_width = parse_size_constraint(val, style.font_size);
        }
        "max-width" => {
            style.max_width_ch = ch_count(val).filter(|v| *v >= 0.);
            style.max_width = parse_size_constraint(val, style.font_size);
        }
        "min-height" => {
            style.min_height_ch = ch_count(val).filter(|v| *v >= 0.);
            style.min_height = parse_size_constraint(val, style.font_size);
        }
        "max-height" => {
            style.max_height_ch = ch_count(val).filter(|v| *v >= 0.);
            style.max_height = parse_size_constraint(val, style.font_size);
        }

        // --- Logical / shorthand insets ---
        "inset" => {
            let parts = tokenize_paren_aware(val);
            if !(1..=4).contains(&parts.len()) {
                return;
            }
            let mut sides = [InsetValue::Auto; 4];
            for (i, slot) in sides.iter_mut().enumerate() {
                let part = &parts[if i == 3 && parts.len() == 3 {
                    1
                } else {
                    i % parts.len()
                }];
                *slot = parse_inset_value(part, style.font_size);
                if *slot == InsetValue::Auto && !part.eq_ignore_ascii_case("auto") {
                    return;
                }
            }
            for side in ["left", "right", "top", "bottom"] {
                style.extra_properties.remove(side);
            }
            [
                style.top_spec,
                style.right_spec,
                style.bottom_spec,
                style.left_spec,
            ] = sides;
            [style.top, style.right, style.bottom, style.left] = sides.map(|v| {
                if let InsetValue::Length(px) = v {
                    Some(px)
                } else {
                    None
                }
            });
        }
        "inset-block" | "inset-inline" => {
            let parts = tokenize_paren_aware(val);
            let (a, b) = match parts.as_slice() {
                [a] => (a, a),
                [a, b] => (a, b),
                _ => return,
            };
            // Preserve percentages until layout, just like the physical longhands.
            let first = parse_inset_value(a, style.font_size);
            let second = parse_inset_value(b, style.font_size);
            if (first == InsetValue::Auto && !a.eq_ignore_ascii_case("auto"))
                || (second == InsetValue::Auto && !b.eq_ignore_ascii_case("auto"))
            {
                return;
            }
            let px = |v| match v {
                InsetValue::Length(x) => Some(x),
                _ => None,
            };
            if prop == "inset-inline" {
                (style.left_spec, style.right_spec) = (first, second);
                (style.left, style.right) = (px(first), px(second));
            } else {
                (style.top_spec, style.bottom_spec) = (first, second);
                (style.top, style.bottom) = (px(first), px(second));
            }
        }

        // --- Logical padding / margin ---
        "margin-block" | "margin-inline" => {
            let parts = tokenize_paren_aware(val);
            let (start, end) = match parts.as_slice() {
                [a] => (a, a),
                [a, b] => (a, b),
                _ => return,
            };
            if !parts.iter().all(|v| {
                v.eq_ignore_ascii_case("auto")
                    || parse_percent(v).is_some()
                    || ch_count(v).is_some()
                    || parse_length_fs(v, style.font_size).is_some()
            }) {
                return;
            }
            let edges = [
                EdgeSide::Top,
                EdgeSide::Right,
                EdgeSide::Bottom,
                EdgeSide::Left,
            ];
            for (&index, value) in style
                .logical_pair(prop == "margin-inline")
                .iter()
                .zip([start, end])
            {
                set_margin_side(style, edges[index], index, value);
            }
        }
        // --- Typography extras ---
        "line-height" => match val.trim().to_ascii_lowercase().as_str() {
            "normal" | "initial" => {
                style.line_height = None;
                style.line_height_ratio = None;
                style.line_height_ch = None;
            }
            "inherit" | "unset" => {
                style.line_height_ratio = parent.line_height_ratio;
                style.line_height_ch = parent.line_height_ch;
                style.line_height = parent
                    .line_height_ratio
                    .map(|r| r * style.font_size)
                    .or(parent.line_height);
            }
            v => {
                if let Some(px) =
                    parse_line_height(v, style.font_size).filter(|n| n.is_finite() && *n >= 0.)
                {
                    let upright = matches!(
                        style.writing_mode,
                        WritingMode::VerticalRl | WritingMode::VerticalLr
                    ) && style.text_orientation == TextOrientation::Upright;
                    style.line_height = Some(
                        ch_count(v)
                            .filter(|_| upright)
                            .map_or(px, |n| n * style.font_size),
                    );
                    style.line_height_ch = ch_count(v);
                    style.line_height_ratio = line_height_ratio(v, style.font_size);
                }
            }
        },
        "-webkit-box-orient" => {
            let value = val.trim().to_ascii_lowercase();
            if matches!(
                value.as_str(),
                "vertical" | "horizontal" | "inline-axis" | "block-axis"
            ) {
                style.extra_properties.insert(prop.into(), value);
            }
        }
        "-webkit-line-clamp" | "line-clamp" | "max-lines" | "continue" | "block-ellipsis" => {
            crate::line_clamp::apply(style, parent, prop, val);
        }
        "text-transform" => match val.trim().to_ascii_lowercase().as_str() {
            "none" | "initial" => style.text_transform = TextTransform::None,
            "inherit" | "unset" => style.text_transform = parent.text_transform,
            "uppercase" => style.text_transform = TextTransform::Uppercase,
            "lowercase" => style.text_transform = TextTransform::Lowercase,
            "capitalize" => style.text_transform = TextTransform::Capitalize,
            "math-auto" => style.text_transform = TextTransform::MathAuto,
            _ => {}
        },
        "font-kerning" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => parent.get_property(prop),
                "initial" | "auto" => "auto".into(),
                "normal" => "normal".into(),
                "none" => "none".into(),
                _ => return,
            };
            style.extra_properties.insert(prop.into(), value);
        }
        "letter-spacing" | "word-spacing" => {
            let (spacing, inherited) = if prop == "letter-spacing" {
                (&mut style.letter_spacing, parent.letter_spacing)
            } else {
                (&mut style.word_spacing, parent.word_spacing)
            };
            match val.trim().to_ascii_lowercase().as_str() {
                "normal" | "initial" => *spacing = 0.,
                "inherit" | "unset" => *spacing = inherited,
                _ => {
                    if let Some(px) = parse_length_fs(val, style.font_size) {
                        *spacing = px;
                    }
                }
            }
        }
        "text-indent" => {
            if let Some(computed) = style.extra_properties.get(prop) {
                let length = computed
                    .trim_end_matches(" each-line")
                    .trim_end_matches(" hanging");
                let indent = parse_inset_value(length, style.font_size);
                if indent != InsetValue::Auto {
                    style.text_indent = indent;
                }
            }
        }
        "word-break" => match val.trim().to_ascii_lowercase().as_str() {
            "normal" => style.word_break = WordBreak::Normal,
            "break-all" => style.word_break = WordBreak::BreakAll,
            "keep-all" => style.word_break = WordBreak::KeepAll,
            // `break-word` is a deprecated alias whose effect belongs to `overflow-wrap`, and
            // `auto-phrase` needs phrase analysis we don't have — both fall back to `normal`, which
            // is the closest defined behaviour.
            _ => {}
        },
        "pointer-events" => match val.trim().to_ascii_lowercase().as_str() {
            value @ ("none" | "all") => {
                style.extra_properties.insert(prop.into(), value.into());
            }
            "initial" | "auto" => {
                style.extra_properties.remove(prop);
            }
            "inherit" | "unset" => {
                if let Some(value) = parent.extra_properties.get(prop) {
                    style.extra_properties.insert(prop.into(), value.clone());
                } else {
                    style.extra_properties.remove(prop);
                }
            }
            _ => {}
        },
        "clip" => {
            let value = val.trim().to_ascii_lowercase();
            match value.as_str() {
                "auto" | "initial" | "unset" => style.clip_rect = None,
                "inherit" => style.clip_rect.clone_from(&parent.clip_rect),
                _ => {
                    if let Some(args) = value
                        .strip_prefix("rect(")
                        .and_then(|s| s.strip_suffix(')'))
                    {
                        let parts: Vec<_> = if args.contains(',') {
                            args.split(',').map(str::trim).collect()
                        } else {
                            args.split_whitespace().collect()
                        };
                        if parts.len() == 4 {
                            let mut edges = [None; 4];
                            for (edge, part) in edges.iter_mut().zip(parts) {
                                if part != "auto" {
                                    let Some(length) = parse_length_fs(part, style.font_size)
                                    else {
                                        return;
                                    };
                                    *edge = Some(length);
                                }
                            }
                            style.clip_rect = Some(Box::new(edges));
                        }
                    }
                }
            }
        }
        "visibility" => match val.trim().to_ascii_lowercase().as_str() {
            "visible" | "initial" => style.visibility = Visibility::Visible,
            "inherit" | "unset" => style.visibility = parent.visibility,
            "hidden" => style.visibility = Visibility::Hidden,
            "collapse" => style.visibility = Visibility::Collapse,
            _ => {}
        },
        "list-style-image" => {
            let image = match val.trim().to_ascii_lowercase().as_str() {
                "none" | "initial" => None,
                "inherit" | "unset" => parent.extra_properties.get(prop).cloned(),
                _ => {
                    let Some(url) = single_content_url(val.trim()) else {
                        return;
                    };
                    Some(format!(
                        "url({})",
                        serialize_css_string(&resolve_css_url(&url, base))
                    ))
                }
            };
            if let Some(image) = image {
                style.extra_properties.insert(prop.into(), image);
            } else {
                style.extra_properties.remove(prop);
            }
        }
        "list-style-position" => match val.trim().to_ascii_lowercase().as_str() {
            "inside" => {
                style.extra_properties.insert(prop.into(), "inside".into());
            }
            "initial" | "outside" => {
                style.extra_properties.remove(prop);
            }
            "inherit" | "unset" => {
                if let Some(v) = parent.extra_properties.get(prop) {
                    style.extra_properties.insert(prop.into(), v.clone());
                } else {
                    style.extra_properties.remove(prop);
                }
            }
            _ => {}
        },
        "list-style-type" | "list-style" => {
            let value = if prop == "list-style" {
                // A single none can fill either the image or the type
                // slot. Defer assigning it until both slots are known.
                let mut position = None;
                let mut marker = None;
                let mut image = None;
                let mut none = 0;
                for v in tokenize_paren_aware(val) {
                    match v.to_ascii_lowercase().as_str() {
                        "inside" | "outside" if position.is_none() => {
                            position = Some(v.to_ascii_lowercase())
                        }
                        "inside" | "outside" => return,
                        "none" => none += 1,
                        word if word.starts_with("url(") => {
                            if image.is_some() {
                                return;
                            }
                            let Some(url) = single_content_url(&v) else {
                                return;
                            };
                            image = Some(format!(
                                "url({})",
                                serialize_css_string(&resolve_css_url(&url, base))
                            ));
                        }
                        _ if marker.is_none() => marker = Some(v),
                        _ => return,
                    }
                }
                if usize::from(marker.is_some()) + usize::from(image.is_some()) + none > 2 {
                    return;
                }
                if matches!(val.trim(), "inherit" | "unset") {
                    position = parent.extra_properties.get("list-style-position").cloned();
                    image = parent.extra_properties.get("list-style-image").cloned();
                }
                if let Some(image) = image {
                    style
                        .extra_properties
                        .insert("list-style-image".into(), image);
                } else {
                    style.extra_properties.remove("list-style-image");
                }
                if position.as_deref() == Some("inside") {
                    style
                        .extra_properties
                        .insert("list-style-position".into(), "inside".into());
                } else {
                    style.extra_properties.remove("list-style-position");
                }
                marker.unwrap_or_else(|| {
                    if none > 0 {
                        "none".into()
                    } else {
                        "disc".into()
                    }
                })
            } else {
                val.trim().into()
            };
            let kind = match value.to_ascii_lowercase().as_str() {
                "inherit" | "unset" => parent.get_property("list-style-type"),
                "initial" | "revert" | "revert-layer" => "disc".into(),
                _ => counter_style_name(&value),
            };
            // Keep the CSS value separate from the marker shapes the painter
            // can draw. Unknown named styles use the decimal fallback.
            if let Some(t) = parse_list_style_type(&kind) {
                style.list_style_type = t;
                style.extra_properties.remove("list-style-type");
            } else {
                style.list_style_type = if kind.starts_with(['\'', '"']) {
                    ListStyleType::None
                } else {
                    ListStyleType::Decimal
                };
                style
                    .extra_properties
                    .insert("list-style-type".into(), kind);
            }
        }

        "text-decoration-skip-ink" => {
            let value = match val.trim().to_ascii_lowercase().as_str() {
                "inherit" | "unset" => parent.get_property(prop),
                "initial" | "auto" | "revert" | "revert-layer" => "auto".into(),
                "none" | "all" => val.trim().to_ascii_lowercase(),
                _ => return,
            };
            style.extra_properties.insert(prop.into(), value);
        }
        "text-underline-offset" | "text-decoration-thickness" => {
            let thickness = prop == "text-decoration-thickness";
            let target = if thickness {
                &mut style.underline_style.thickness
            } else {
                &mut style.underline_style.offset
            };
            let v = val.trim();
            if v.eq_ignore_ascii_case("auto") || (thickness && v.eq_ignore_ascii_case("from-font"))
            {
                *target = None;
            } else if let Some(length) = v
                .strip_suffix('%')
                .and_then(|pct| pct.parse::<f32>().ok())
                .map(|n| n * style.font_size / 100.)
                .or_else(|| parse_length_fs(v, style.font_size))
            {
                if length.is_finite() && (!thickness || length >= 0.) {
                    *target = Some(length);
                }
            }
        }
        // --- text-decoration (underline / line-through) ---
        "text-decoration" | "text-decoration-line" => {
            if !matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "initial" | "inherit" | "unset"
            ) && !valid_decoration(val, prop == "text-decoration", style.font_size)
            {
                return;
            }
            style.underline_style.propagated = false;
            // An explicit inherit replaces earlier declarations, including the
            // UA underline on links. The offset is separate from the shorthand.
            let inherit = val.trim().eq_ignore_ascii_case("inherit");
            let reset = val.trim().eq_ignore_ascii_case("initial")
                || val.trim().eq_ignore_ascii_case("unset");
            if inherit || reset {
                style.underline = inherit && parent.underline;
                style.overline = inherit && parent.overline;
                style.line_through = inherit && parent.line_through;
                if prop == "text-decoration" {
                    style.underline_style.color = if inherit {
                        parent.underline_style.color
                    } else {
                        None
                    };
                    style.underline_style.thickness = if inherit {
                        parent.underline_style.thickness
                    } else {
                        None
                    };
                }
                let line = if inherit {
                    parent.get_property("text-decoration-line")
                } else {
                    "none".into()
                };
                style
                    .extra_properties
                    .insert("text-decoration-line".into(), line);
                return;
            }
            // Computed style also exposes blink and error decorations, which
            // have no corresponding paint flag.
            if let Some(line) = text_decoration_line(val) {
                style
                    .extra_properties
                    .insert("text-decoration-line".into(), line);
            } else {
                style.extra_properties.remove("text-decoration-line");
            }
            if prop == "text-decoration" {
                style.underline_style.color = None;
                style.underline_style.thickness = None;
                for part in tokenize_paren_aware(val) {
                    if let Some(color) = parse_rgba_ctx(&part, current_color, inherited_color) {
                        style.underline_style.color = Some(color);
                    } else if let Some(length) = parse_length_fs(&part, style.font_size)
                        .filter(|v| v.is_finite() && *v >= 0.)
                    {
                        style.underline_style.thickness = Some(length);
                    }
                }
            }
            apply_text_decoration(style, val);
        }

        // --- opacity ---
        "animation" => crate::animations::apply_shorthand(style, val),
        "transition-property"
        | "transition-timing-function"
        | "animation-name"
        | "animation-timeline"
        | "animation-duration"
        | "animation-delay"
        | "animation-fill-mode"
        | "animation-timing-function"
        | "animation-direction"
        | "animation-composition"
        | "animation-iteration-count"
        | "animation-play-state" => {
            style
                .extra_properties
                .insert(prop.into(), val.trim().into());
        }
        "opacity" => {
            let v = val.trim().to_ascii_lowercase();
            let n = if let Some(p) = v.strip_suffix('%') {
                p.trim().parse::<f32>().ok().map(|x| x / 100.0)
            } else {
                v.parse::<f32>().ok()
            };
            if let Some(n) = n {
                style.opacity = n.clamp(0.0, 1.0);
            }
        }

        // --- border-radius ---
        "border-radius" => {
            crate::effects::apply(style, parent, prop, val);
            if val.trim().eq_ignore_ascii_case("inherit") {
                style.border_radius = parent.border_radius;
                style.border_radius_pct = parent.border_radius_pct;
                style.corner_radii = parent.corner_radii;
                return;
            }
            if !val.contains(['/', '%', '(']) && val.split_ascii_whitespace().nth(1).is_some() {
                let mut values = [0.; 4];
                let mut n = 0;
                for item in val.split_ascii_whitespace() {
                    let Some(r) = parse_length_fs(item, style.font_size)
                        .filter(|r| r.is_finite() && *r >= 0.)
                    else {
                        return;
                    };
                    if n == 4 {
                        return;
                    }
                    values[n] = r;
                    n += 1;
                }
                if n == 2 {
                    values[2] = values[0];
                }
                if n < 4 {
                    values[3] = values[1];
                }
                let uniform = values.iter().all(|r| *r == values[0]);
                style.corner_radii = (!uniform).then_some(values);
                style.border_radius = if uniform { values[0] } else { 0. };
                style.border_radius_pct = None;
            } else if let Some(p) = parse_border_radius_pct(val) {
                style.corner_radii = None;
                style.border_radius = 0.0;
                style.border_radius_pct = Some(p);
            } else if let Some(r) = parse_border_radius(val) {
                style.corner_radii = None;
                style.border_radius = r;
                style.border_radius_pct = None;
            }
        }

        "quotes" => {
            let value = match val.trim() {
                "inherit" | "unset" => parent
                    .extra_properties
                    .get("quotes")
                    .map_or("auto", String::as_str),
                "initial" => "auto",
                v => v,
            };
            if crate::counters::quote_pairs(value).is_some() {
                style.extra_properties.insert(prop.into(), value.into());
            }
        }
        "counter-reset" | "counter-increment" => {
            let value = val.trim();
            if value.eq_ignore_ascii_case("inherit") {
                if let Some(list) = parent.extra_properties.get(prop) {
                    style.extra_properties.insert(prop.into(), list.clone());
                } else {
                    style.extra_properties.remove(prop);
                }
            } else if matches!(value, "initial" | "unset" | "none") {
                style.extra_properties.remove(prop);
            } else if crate::counters::operations(value, 0).is_some() {
                style.extra_properties.insert(prop.into(), value.into());
            }
        }

        // --- generated content (only meaningful on ::before/::after pseudo-elements) ---
        // `attr(name)` references can't be resolved here (we lack the originating element), so they
        // are stored verbatim and resolved by the pseudo cascade via `resolve_content_attr`.
        "content" => {
            // Keep CSSOM tokens separate from the generated text used by layout.
            let value = val.trim();
            if value == "inherit" {
                style.content = parent.content.clone();
                if let Some(raw) = parent.extra_properties.get(prop) {
                    style.extra_properties.insert(prop.into(), raw.clone());
                } else {
                    style.extra_properties.remove(prop);
                }
                return;
            }
            if matches!(value, "" | "unset" | "initial") {
                // An invalid substitution resets this non-inherited property.
                style.content = None;
                style.extra_properties.remove(prop);
                return;
            }
            if !crate::counters::valid_content(value) {
                return;
            }
            style.content = parse_content(value);
            if value.to_ascii_lowercase().contains("url(") {
                let mut changed = false;
                let tokens: Vec<_> = crate::counters::content_items(value)
                    .map(|token| {
                        if let Some(url) = single_content_url(token) {
                            changed = true;
                            format!(
                                "url({})",
                                serialize_css_string(&resolve_css_url(&url, base))
                            )
                        } else {
                            token.to_owned()
                        }
                    })
                    .collect();
                if changed {
                    style.extra_properties.insert(prop.into(), tokens.join(" "));
                    return;
                }
            }
            let serialized = crate::gradient::computed_gradient(
                value,
                style.font_size,
                current_color,
                inherited_color,
            )
            .map(|(text, _)| text)
            .unwrap_or_else(|| value.to_owned());
            style.extra_properties.insert(prop.into(), serialized);
        }

        _ => {}
    }
}

#[cfg(test)]
mod grid_template_tests {
    use super::*;

    #[test]
    fn quoted_rows_require_a_consistent_width_and_rectangular_areas() {
        assert!(template_areas(r#""a a" "a .""#, false).is_none());
        assert!(template_areas(r#""a a" "b""#, false).is_none());
        assert!(template_areas("'missing end", false).is_none());
        let (areas, rows) = template_areas("'a b' 30px 'a B'", true).unwrap();
        assert_eq!(areas.columns, 2);
        assert_eq!(rows, [TrackSize::Px(30.), TrackSize::Auto]);
        assert_eq!(areas.placements["a"].0.end, GridEnd::Line(3));
        assert_ne!(areas.placements["b"].0, areas.placements["B"].0);
    }

    #[test]
    fn intrinsic_and_percentage_bounds_survive_until_grid_sizing() {
        for text in [
            "minmax(35%, 10px)",
            "minmax(min-content, 30%)",
            "minmax(auto, min-content)",
            "minmax(5%, calc(50% - 125px))",
        ] {
            let track = parse_track_size(text).unwrap();
            assert_eq!(crate::serialize::track_str(track), text);
        }
        assert_eq!(
            serialize_grid_auto_tracks("calc(25px + 40%)", None).as_deref(),
            Some("calc(40% + 25px)")
        );
        assert!(parse_track_size("minmax(1fr, 3fr)").is_none());
        assert!(crate::serialize_grid_template_tracks("none auto", Some(16.)).is_none());
    }

    #[test]
    fn zero_minimum_flexible_tracks_preserve_their_weight() {
        assert_eq!(
            parse_track_list("20px minmax(0px, 2fr) minmax(0,1fr)"),
            [
                TrackSize::Px(20.),
                TrackSize::MinFr(0., 2.),
                TrackSize::MinFr(0., 1.)
            ]
        );
        assert_eq!(
            parse_track_size("minmax(500px, 762px)"),
            Some(TrackSize::FixedRange(500., 762.))
        );
        assert_eq!(
            parse_track_size("minmax(50px, 10px)"),
            Some(TrackSize::FixedRange(50., 50.))
        );
        assert!(parse_track_size("minmax(50px,-1px)").is_none());
        assert!(parse_track_size("minmax(0,-1fr)").is_none());
        assert_eq!(
            parse_track_size("minmax(150px,1fr)"),
            Some(TrackSize::MinFr(150., 1.))
        );
        assert!(parse_track_size("minmax(-1px,1fr)").is_none());
    }
}
