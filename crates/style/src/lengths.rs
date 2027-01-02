use crate::*;

/// Which side(s) of a box a value targets.
#[derive(Clone, Copy, PartialEq)]
pub enum EdgeSide {
    Top,
    Right,
    Bottom,
    Left,
    All,
}

/// The shell exposes one CSS viewport without retractable browser chrome.
/// Small, large and dynamic viewport sizes therefore coincide on resize.
fn viewport_length(value: f32, unit: &str) -> Option<f32> {
    let basis = match unit {
        "vw" | "svw" | "lvw" | "dvw" => assumed_viewport_width(),
        "vh" | "svh" | "lvh" | "dvh" => assumed_viewport_height(),
        "vmin" | "svmin" | "lvmin" | "dvmin" => {
            assumed_viewport_width().min(assumed_viewport_height())
        }
        "vmax" | "svmax" | "lvmax" | "dvmax" => {
            assumed_viewport_width().max(assumed_viewport_height())
        }
        _ => return None,
    };
    Some(value * basis / 100.0)
}

/// Evaluate a CSS length value that may use the math functions `min()`, `max()`, `clamp()`, and
/// `calc()`, resolving to a final px `f32`. `font_size_px` is the element's font size, used to
/// resolve `em` (and is the basis for `%` would-be percentages — but percentages in lengths are
/// resolved here against [`assumed_viewport_width()`] as an approximation, since the real
/// percentage basis isn't known until layout). Units handled: `px`, `rem` (×16), `em`
/// (×`font_size_px`), `pt` (×4/3), `vw` (=`assumed_viewport_width()`/100×n), `vh`
/// (=`assumed_viewport_height()`/100×n), `%` (×`assumed_viewport_width()`/100 — approximate), and a
/// bare unitless number (used as-is, e.g. multipliers / `calc(2 * 3px)`). Nested functions are
/// supported. Any unknown unit/function or a parse failure yields `None` so callers fall back to
/// their existing behavior; it never panics.
///
/// Returns `None` for plain lengths that contain no math function — callers should only reach for
/// this when a `(`/math token is present, then fall back to their own parser.
pub(crate) fn eval_length(value: &str, font_size_px: f32) -> Option<f32> {
    eval_with_container_height(value, font_size_px, None)
}

/// Resolve a length once the nearest size container's content height is known.
pub fn eval_with_container_height(
    value: &str,
    font_size_px: f32,
    container_height: Option<f32>,
) -> Option<f32> {
    eval_math(
        value,
        Some(font_size_px),
        container_height,
        assumed_viewport_width(),
    )
}

/// For font-size and line-height, percentages in math expressions resolve
/// against the same font size as em units.
pub(crate) fn font_length(value: &str, size: f32) -> Option<f32> {
    eval_math(value, Some(size), None, size).map(|n| n.max(0.))
}

/// A missing font size selects number-only math and rejects dimension tokens.
fn eval_math(
    value: &str,
    font_size: Option<f32>,
    container_height: Option<f32>,
    percent_basis: f32,
) -> Option<f32> {
    let lower = value.trim().to_ascii_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut p = MathParser {
        allow_nonfinite: false,
        channels: None,
        percentage_basis: None,
        chars: &chars,
        pos: 0,
        font_size,
        container_height,
        percent_basis,
    };
    evaluate(&mut p)
}

/// Color math uses channel values in the origin's numeric scale and resolves
/// percentages against 255 for RGB or 1 for alpha, never against the viewport.
pub(crate) fn eval_with_channels(
    value: &str,
    channels: &[f32; 4],
    names: [&'static str; 4],
    basis: f32,
) -> Option<f32> {
    let chars: Vec<char> = value.chars().collect();
    evaluate(&mut MathParser {
        chars: &chars,
        channels: Some((channels, names)),
        percentage_basis: Some(basis),
        ..Default::default()
    })
}

/// A percentage in a color weight is relative to 100, independent of the viewport.
pub(crate) fn eval_mix_weight(value: &str) -> Option<f32> {
    if !value.starts_with("calc(") || !value.contains('%') {
        return None;
    }
    let chars: Vec<_> = value.chars().collect();
    evaluate(&mut MathParser {
        chars: &chars,
        percentage_basis: Some(100.),
        font_size: Some(crate::cascade::root_em()),
        ..Default::default()
    })
}

/// CSS math retains NaN and infinity until the consuming channel is resolved.
pub(crate) fn eval_color_channel(value: &str, em: f32, percent_basis: f32) -> Option<f32> {
    let chars: Vec<_> = value.chars().collect();
    evaluate(&mut MathParser {
        chars: &chars,
        allow_nonfinite: true,
        font_size: Some(em),
        percent_basis,
        ..Default::default()
    })
}

fn evaluate(p: &mut MathParser<'_>) -> Option<f32> {
    p.skip_ws();
    let v = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.chars.len() {
        return None; // trailing garbage → bail
    }
    if p.allow_nonfinite || v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// A tiny recursive-descent evaluator for CSS length math (`calc`/`min`/`max`/`clamp` and the
/// terms they contain). Operates on a lowercased char slice. Each evaluated value is already
/// resolved to px (or a unitless number for bare numbers / multipliers).
#[derive(Default)]
pub(crate) struct MathParser<'a> {
    allow_nonfinite: bool,
    channels: Option<(&'a [f32; 4], [&'static str; 4])>,
    percentage_basis: Option<f32>,
    chars: &'a [char],
    pos: usize,
    font_size: Option<f32>,
    container_height: Option<f32>,
    percent_basis: f32,
}

impl<'a> MathParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    /// `expr := term (('+' | '-') term)*`
    fn parse_expr(&mut self) -> Option<f32> {
        let mut acc = self.parse_term()?;
        loop {
            self.skip_ws();
            if matches!(self.peek(), Some('+' | '-'))
                && !(self.chars[self.pos - 1].is_whitespace()
                    && self
                        .chars
                        .get(self.pos + 1)
                        .is_some_and(|c| c.is_whitespace()))
            {
                return None;
            }
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    acc += self.parse_term()?;
                }
                Some('-') => {
                    self.pos += 1;
                    acc -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Some(acc)
    }

    /// `term := factor (('*' | '/') factor)*`
    fn parse_term(&mut self) -> Option<f32> {
        let mut acc = self.parse_factor()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    acc *= self.parse_factor()?;
                }
                Some('/') => {
                    self.pos += 1;
                    let d = self.parse_factor()?;
                    if d == 0.0 && !self.allow_nonfinite {
                        return None;
                    }
                    acc /= d;
                }
                _ => break,
            }
        }
        Some(acc)
    }

    /// `factor := '(' expr ')' | func | number-with-unit`
    fn parse_factor(&mut self) -> Option<f32> {
        self.skip_ws();
        match self.peek()? {
            '(' => {
                self.pos += 1;
                let v = self.parse_expr()?;
                self.skip_ws();
                if self.peek() == Some(')') {
                    self.pos += 1;
                    Some(v)
                } else {
                    None
                }
            }
            '+' => {
                // Unary plus.
                self.pos += 1;
                self.parse_factor()
            }
            '-' => {
                // Unary minus.
                self.pos += 1;
                self.parse_factor().map(|v| -v)
            }
            c if c.is_ascii_alphabetic() => self.parse_function(),
            _ => self.parse_value(),
        }
    }

    /// Parse a `min()/max()/clamp()/calc()` call (the identifier and its parenthesized,
    /// comma-separated argument list).
    fn parse_function(&mut self) -> Option<f32> {
        let name_start = self.pos;
        while self.pos < self.chars.len()
            && (self.chars[self.pos].is_ascii_alphabetic() || self.chars[self.pos] == '-')
        {
            self.pos += 1;
        }
        let name: String = self.chars[name_start..self.pos].iter().collect();
        self.skip_ws();
        if self.peek() != Some('(') {
            if self.allow_nonfinite {
                match name.as_str() {
                    "nan" => return Some(f32::NAN),
                    "infinity" => return Some(f32::INFINITY),
                    _ => {}
                }
            }
            let (channels, names) = self.channels?;
            let channel = names.iter().position(|&keyword| keyword == name)?;
            return Some(channels[channel]);
        }
        self.pos += 1; // consume '('
        let mut args: Vec<f32> = Vec::new();
        loop {
            let v = self.parse_expr()?;
            args.push(v);
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.pos += 1;
                    continue;
                }
                Some(')') => {
                    self.pos += 1;
                    break;
                }
                _ => return None,
            }
        }
        match name.as_str() {
            "calc" => {
                if args.len() == 1 {
                    Some(args[0])
                } else {
                    None
                }
            }
            "sign" if args.len() == 1 => Some(if args[0] == 0. { 0. } else { args[0].signum() }),
            "min" => args.iter().cloned().reduce(f32::min),
            "max" => args.iter().cloned().reduce(f32::max),
            "clamp" => {
                if args.len() == 3 {
                    // clamp(lo, val, hi) == max(lo, min(val, hi))
                    Some(args[0].max(args[1].min(args[2])))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Parse a single numeric token with an optional unit, resolving it to px (or a unitless
    /// number). The numeric part may be a float; the unit is a trailing run of letters or `%`.
    fn parse_value(&mut self) -> Option<f32> {
        let start = self.pos;
        while self.pos < self.chars.len()
            && (self.chars[self.pos].is_ascii_digit() || self.chars[self.pos] == '.')
        {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        let num: f32 = self.chars[start..self.pos]
            .iter()
            .collect::<String>()
            .parse()
            .ok()?;
        // Read a trailing unit (letters or `%`).
        let unit_start = self.pos;
        while self.pos < self.chars.len()
            && (self.chars[self.pos].is_ascii_alphabetic() || self.chars[self.pos] == '%')
        {
            self.pos += 1;
        }
        let unit: String = self.chars[unit_start..self.pos].iter().collect();
        if let Some(basis) = self.percentage_basis {
            if unit == "%" {
                return Some(num / 100. * basis);
            }
        }
        if self.font_size.is_none() && !unit.is_empty() {
            return None;
        }
        match unit.as_str() {
            "" => Some(num), // unitless number (multiplier / line-height factor)
            "px" => Some(num),
            "rem" => Some(num * crate::cascade::root_em()),
            "em" => Some(num * self.font_size?),
            "pt" => Some(num * 4.0 / 3.0),
            "cqh" => Some(num * self.container_height? / 100.0),
            "%" => Some(num / 100.0 * self.percent_basis),
            _ => viewport_length(num, &unit),
        }
    }
}

/// True if a value contains a length math function we can evaluate (`calc`/`min`/`max`/`clamp`).
pub(crate) fn has_math_func(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("calc(")
        || lower.contains("min(")
        || lower.contains("max(")
        || lower.contains("clamp(")
}

/// Each decoration can occur once, in any order. CSSOM uses grammar order.
pub fn text_decoration_line(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    if matches!(value.as_str(), "none" | "spelling-error" | "grammar-error") {
        return Some(value);
    }
    let mut lines = Vec::new();
    for line in ["underline", "overline", "line-through", "blink"] {
        if value.split_ascii_whitespace().any(|word| word == line) {
            lines.push(line);
        }
    }
    (!lines.is_empty() && lines.len() == value.split_ascii_whitespace().count())
        .then(|| lines.join(" "))
}

/// Only predefined counter styles fold case. Author-supplied identifiers
/// and string markers retain their spelling.
pub fn counter_style_name(value: &str) -> String {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "japanese-informal" => "japanese".into(),
        "korean-hangul-formal" => "korean-hangul".into(),
        "korean-hanja-informal" => "korean-hanja".into(),
        "simp-chinese-informal" => "simp-chinese".into(),
        "trad-chinese-informal" | "cjk-ideographic" => "trad-chinese".into(),
        "none"
        | "decimal"
        | "decimal-leading-zero"
        | "arabic-indic"
        | "armenian"
        | "upper-armenian"
        | "lower-armenian"
        | "bengali"
        | "cambodian"
        | "khmer"
        | "cjk-decimal"
        | "devanagari"
        | "georgian"
        | "gujarati"
        | "gurmukhi"
        | "hebrew"
        | "kannada"
        | "lao"
        | "malayalam"
        | "mongolian"
        | "myanmar"
        | "oriya"
        | "persian"
        | "lower-roman"
        | "upper-roman"
        | "tamil"
        | "telugu"
        | "thai"
        | "tibetan"
        | "lower-alpha"
        | "lower-latin"
        | "upper-alpha"
        | "upper-latin"
        | "lower-greek"
        | "hiragana"
        | "hiragana-iroha"
        | "katakana"
        | "katakana-iroha"
        | "disc"
        | "circle"
        | "square"
        | "disclosure-open"
        | "disclosure-closed"
        | "cjk-earthly-branch"
        | "cjk-heavenly-stem"
        | "japanese"
        | "japanese-formal"
        | "korean-hangul"
        | "korean-hanja"
        | "korean-hanja-formal"
        | "simp-chinese"
        | "simp-chinese-formal"
        | "trad-chinese"
        | "trad-chinese-formal"
        | "ethiopic-numeric"
        | "nko-ordinal" => lower,
        _ => value.into(),
    }
}

/// Parse a single `list-style-type` keyword into a [`ListStyleType`] (None for unknown tokens).
pub(crate) fn parse_list_style_type(val: &str) -> Option<ListStyleType> {
    match val.trim().to_ascii_lowercase().as_str() {
        "disclosure-open" => Some(ListStyleType::DisclosureOpen),
        "disclosure-closed" => Some(ListStyleType::DisclosureClosed),
        "disc" => Some(ListStyleType::Disc),
        "circle" => Some(ListStyleType::Circle),
        "square" => Some(ListStyleType::Square),
        "decimal" => Some(ListStyleType::Decimal),
        "none" => Some(ListStyleType::None),
        _ => None,
    }
}

/// Parse a CSS length to px. Accepts `Npx`, `Npt` (×4/3), and bare numbers (px). `auto`,
/// percentages, and unparseable values yield `None`. `0` (unitless) yields `Some(0)`.
/// Length math functions (`calc`/`min`/`max`/`clamp`) are evaluated via [`eval_length`] (with a
/// default 16px font size for `em`, since this parser has no element context).
pub(crate) fn parse_length(val: &str) -> Option<f32> {
    parse_length_fs(val, 16.0)
}

/// Like [`parse_length`] but resolves `em` against the supplied element `font_size` (CSS px). The
/// non-em paths are identical. Used for box-model edges (margin/padding), where the UA sheet uses
/// `em` values that must scale with each element's font size (e.g. `h1 { margin: 0.67em 0 }`).
pub(crate) fn parse_length_fs(val: &str, font_size: f32) -> Option<f32> {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() || v == "auto" {
        return None;
    }
    if math::has_step_or_sign(&v) {
        return math::Metrics::current(font_size).length(&v, None);
    }
    if has_math_func(&v) {
        return math::Metrics::current(font_size)
            .length(&v, None)
            .or_else(|| eval_length(&v, font_size));
    }
    if v.ends_with('%') {
        return None; // percentages unsupported for now
    }
    let num = |suffix: &str| {
        v.strip_suffix(suffix)
            .and_then(|n| n.trim().parse::<f32>().ok())
    };
    if let Some(px) = num("px") {
        Some(px)
    } else if let Some(pt) = num("pt") {
        Some(pt * 4.0 / 3.0)
    } else if let Some(rem) = num("rem") {
        Some(rem * crate::cascade::root_em())
    } else if let Some(em) = num("em") {
        // em resolves against the element's own font size.
        Some(em * font_size)
    } else if v.ends_with(|c: char| c.is_ascii_alphabetic()) {
        let number = v.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        viewport_length(number.trim_end().parse().ok()?, &v[number.len()..])
            .or_else(|| math::Metrics::current(font_size).length(&v, None))
    } else {
        v.parse::<f32>().ok()
    }
}

/// Split a declaration value into `(value_without_importance, is_important)`. A trailing
/// `!important` (case-insensitive, with optional whitespace around the `!`) sets the flag and is
/// stripped so the remaining value parses cleanly.
pub(crate) fn split_importance(val: &str) -> (&str, bool) {
    let trimmed = val.trim_end();
    // Inspect the ASCII suffix without copying or lowercasing the declaration.
    if let Some(pos) = trimmed.len().checked_sub("important".len()) {
        if trimmed
            .get(pos..)
            .is_some_and(|s| s.eq_ignore_ascii_case("important"))
        {
            if let Some(value) = trimmed[..pos].trim_end().strip_suffix('!') {
                return (value.trim_end(), true);
            }
        }
    }
    (trimmed, false)
}

/// Parse the *specified* value of an inset longhand into an [`InsetValue`], retaining percentages
/// and percentage-bearing `calc()` symbolically (their basis isn't known until layout). Absolute
/// lengths (incl. `em`/`rem`) are absolutized to px via [`parse_length_fs`]. The `calc()` parsing
/// handles the simple `<percentage> ± <length>` and bare `<percentage>` forms the inset WPT tests
/// use (`calc(10% - 1px)`); richer calc still resolves its length part and any percentage.
pub(crate) fn parse_inset_value(val: &str, font_size: f32) -> InsetValue {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() || v == "auto" {
        return InsetValue::Auto;
    }
    // Plain percentage: `10%`.
    if let Some(p) = v
        .strip_suffix('%')
        .and_then(|n| n.trim().parse::<f32>().ok())
    {
        return InsetValue::Percent(p);
    }
    // calc() / math functions that mention a percentage: split into percentage + length terms.
    if has_math_func(&v) {
        if v.contains('%') {
            if let Some(comparison) = inset_comparison(&v, font_size) {
                return comparison;
            }
            if let Some(iv) = parse_calc_percent(&v, font_size) {
                return iv;
            }
        }
        // No percentage (or unparseable): fall back to a fully-absolutized length.
        if let Some(px) = eval_length(&v, font_size) {
            return InsetValue::Length(px);
        }
        return InsetValue::Auto;
    }
    match parse_length_fs(&v, font_size) {
        Some(px) => InsetValue::Length(px),
        None => InsetValue::Auto,
    }
}

// A viewport-based approximation can choose the wrong branch, especially
// for vertical insets. Keep the two sums until layout supplies the basis.
fn inset_comparison(value: &str, font_size: f32) -> Option<InsetValue> {
    let value = value
        .strip_prefix("calc(")
        .and_then(|v| v.strip_suffix(')'))
        .unwrap_or(value)
        .trim();
    let (name, args) = value.strip_suffix(')')?.split_once('(')?;
    let minimum = match name {
        "min" => true,
        "max" => false,
        _ => return None,
    };
    let args = split_top_commas(args);
    let [a, b] = args.as_slice() else { return None };
    let term = |arg: &str| match math::parse(arg, math::Metrics::current(font_size))? {
        math::Quantity::Length(px, pct) => Some((pct as f32, px as f32)),
        _ => None,
    };
    let terms = [term(a)?, term(b)?];
    (terms[0].0 != terms[1].0).then_some(InsetValue::Compare { minimum, terms })
}

/// Parse a `calc()` of the form `calc(<percentage> [+|-] <length>)` (or just `calc(<percentage>)`)
/// into an [`InsetValue::Calc`]. The length part is absolutized to px. Terms may appear in either
/// order. Returns `None` if the expression isn't this shape (caller falls back).
pub(crate) fn parse_calc_percent(val: &str, font_size: f32) -> Option<InsetValue> {
    if (val.contains("progress(") || val.starts_with("calc(")) && val.contains('%') {
        if let Some(math::Quantity::Length(px, pct)) =
            math::parse(val, math::Metrics::current(font_size))
        {
            return Some(InsetValue::Calc {
                pct: pct as f32,
                px: px as f32,
            });
        }
    }
    // Strip the outer `calc(...)`.
    let inner = val.trim().strip_prefix("calc(")?.strip_suffix(')')?.trim();
    let mut pct = 0.0f32;
    let mut px = 0.0f32;
    let mut found_pct = false;
    // Split into signed terms. We scan for top-level `+`/`-` operators (the WPT cases have no
    // nesting). A leading sign is allowed; operators must be space-separated per CSS calc syntax.
    let mut sign = 1.0f32;
    for (i, tok) in inner.split_whitespace().enumerate() {
        match tok {
            "+" => sign = 1.0,
            "-" => sign = -1.0,
            _ => {
                if i == 0 && tok == "-" {
                    sign = -1.0;
                    continue;
                }
                if let Some(p) = tok.strip_suffix('%').and_then(|n| n.parse::<f32>().ok()) {
                    pct += sign * p;
                    found_pct = true;
                } else {
                    px += sign * parse_length_fs(tok, font_size)?;
                }
                sign = 1.0;
            }
        }
    }
    if !found_pct {
        return None;
    }
    Some(InsetValue::Calc { pct, px })
}

/// Parse a length for an *edge* (margin/padding/border-width), resolving `em` against `font_size`.
/// Like [`parse_length_fs`] but `auto`/`none` → 0. Unparseable → `None` (leave as-is).
pub(crate) fn parse_edge_length(val: &str, font_size: f32) -> Option<f32> {
    let v = val.trim().to_ascii_lowercase();
    if v == "auto" {
        return Some(0.0); // limitation: margin/padding `auto` collapses to 0
    }
    if v == "none" {
        return Some(0.0);
    }
    parse_length_fs(val, font_size)
}

/// Set one side of an `Edges` from a single length value (ignored if unparseable). `em` resolves
/// against `font_size`.
pub(crate) fn set_edge(edges: &mut Edges, side: EdgeSide, val: &str, font_size: f32) {
    if let Some(px) = parse_edge_length(val, font_size) {
        match side {
            EdgeSide::Top => edges.top = px,
            EdgeSide::Right => edges.right = px,
            EdgeSide::Bottom => edges.bottom = px,
            EdgeSide::Left => edges.left = px,
            EdgeSide::All => *edges = Edges::all(px),
        }
    }
}

/// A ch length stays unresolved until the element's font is available.
pub(crate) fn ch_count(value: &str) -> Option<f32> {
    let v = value.trim();
    let (number, unit) = v.split_at_checked(v.len().checked_sub(2)?)?;
    if !unit.eq_ignore_ascii_case("ch") {
        return None;
    }
    number.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Set one margin side, tracking `auto` (which resolves to 0 in the f32 — the layout resolves it).
pub(crate) fn set_margin_side(style: &mut ComputedStyle, side: EdgeSide, idx: usize, val: &str) {
    let ch = ch_count(val);
    style.margin_ch[idx] = ch.unwrap_or(0.);
    style.margin_pct[idx] = parse_percent(val);
    let lower = val.to_ascii_lowercase();
    if lower.contains('%') && lower.contains('(')
        || lower.contains("ch") && math::has_step_or_sign(&lower)
    {
        let metrics = math::Metrics::current(style.font_size);
        let expressions = style.margin_math.get_or_insert_with(|| {
            Box::new(math::MarginExpressions {
                uses_ch: false,
                values: Default::default(),
                metrics,
            })
        });
        expressions.uses_ch |= lower.contains("ch");
        expressions.values[idx] = Some(val.to_owned());
        style.margin_auto[idx] = false;
        set_edge(&mut style.margin, side, "0", style.font_size);
        return;
    }
    if let Some(expressions) = &mut style.margin_math {
        expressions.values[idx] = None;
    }
    if ch.is_some()
        || style.margin_pct[idx].is_some()
        || matches!(lower.trim(), "unset" | "initial")
    {
        style.margin_auto[idx] = false;
        set_edge(&mut style.margin, side, "0", style.font_size);
    } else if val.trim().eq_ignore_ascii_case("auto") {
        style.margin_auto[idx] = true;
        set_edge(&mut style.margin, side, "0", style.font_size);
    } else {
        style.margin_auto[idx] = false;
        set_edge(&mut style.margin, side, val, style.font_size);
    }
}

/// Parse the `margin` shorthand (1–4 values), returning the px [`Edges`] (`auto` → 0) and a per-side
/// `[top, right, bottom, left]` flag marking which were `auto`.
pub(crate) fn parse_margin_shorthand(val: &str, font_size: f32) -> (Edges, [bool; 4]) {
    let one = |t: &str| -> (f32, bool) {
        if t.eq_ignore_ascii_case("auto") {
            (0.0, true)
        } else if ch_count(t).is_some() {
            // Layout adds the measured zero advance for this component.
            // Do not also add the parser's half-em estimate.
            (0., false)
        } else {
            (parse_edge_length(t, font_size).unwrap_or(0.0), false)
        }
    };
    let v: Vec<(f32, bool)> = val.split_whitespace().map(one).collect();
    let (t, r, b, l) = match v.len() {
        0 => return (Edges::default(), [false; 4]),
        1 => (v[0], v[0], v[0], v[0]),
        2 => (v[0], v[1], v[0], v[1]),
        3 => (v[0], v[1], v[2], v[1]),
        _ => (v[0], v[1], v[2], v[3]),
    };
    (
        Edges {
            top: t.0,
            right: r.0,
            bottom: b.0,
            left: l.0,
        },
        [t.1, r.1, b.1, l.1],
    )
}

fn border_width(token: &str, font_size: f32) -> Option<f32> {
    match token.to_ascii_lowercase().as_str() {
        "thin" => Some(1.),
        "medium" => Some(3.),
        "thick" => Some(5.),
        v if v.parse::<f32>().is_ok_and(|n| n != 0.) => None,
        v => parse_length_fs(v, font_size).filter(|n| n.is_finite() && *n >= 0.),
    }
}

/// Parse a `border-width` shorthand of 1–4 values.
/// CSS order: `all` / `vert horiz` / `top horiz bottom` / `top right bottom left`.
/// Invalid components invalidate the entire declaration.
pub(crate) fn parse_edges_shorthand(val: &str, font_size: f32) -> Option<Edges> {
    let mut parts = Vec::with_capacity(4);
    for token in tokenize_paren_aware(val) {
        // A decimal point after a unit starts another CSS dimension even
        // without whitespace, e.g. minified `.3em.3em 0` dropdown borders.
        let mut start = 0;
        for (i, bytes) in token.as_bytes().windows(3).enumerate() {
            if bytes[0].is_ascii_alphabetic() && bytes[1] == b'.' && bytes[2].is_ascii_digit() {
                let width = border_width(&token[start..=i], font_size)?;
                parts.push(width);
                start = i + 1;
            }
        }
        parts.push(border_width(&token[start..], font_size)?);
    }
    match parts.len() {
        1 => Some(Edges::all(parts[0])),
        2 => Some(Edges {
            top: parts[0],
            bottom: parts[0],
            right: parts[1],
            left: parts[1],
        }),
        3 => Some(Edges {
            top: parts[0],
            right: parts[1],
            left: parts[1],
            bottom: parts[2],
        }),
        4 => Some(Edges {
            top: parts[0],
            right: parts[1],
            bottom: parts[2],
            left: parts[3],
        }),
        _ => None,
    }
}

/// Keep specified widths while a side is hidden. Changing its style later
/// reveals the stored width, independent of declaration order.
pub(crate) fn apply_border_component(style: &mut ComputedStyle, prop: &str, val: &str) {
    let mask = match prop {
        "border-top-width" | "border-top-style" => 1,
        "border-right-width" | "border-right-style" => 2,
        "border-bottom-width" | "border-bottom-style" => 4,
        "border-left-width" | "border-left-style" => 8,
        "border-block-width" if style.writing_mode == WritingMode::HorizontalTb => 5,
        "border-block-width" => 10,
        _ => 15,
    };
    if prop.ends_with("-style") {
        let mut values = [BorderStyle::None; 4];
        let mut n = 0;
        for token in val.split_whitespace() {
            if n == 4 || (n > 0 && mask != 15) {
                return;
            }
            values[n] = match token.to_ascii_lowercase().as_str() {
                "initial" | "unset" => BorderStyle::None,
                v => {
                    let Some(style) = BorderStyle::parse(v) else {
                        return;
                    };
                    style
                }
            };
            n += 1;
        }
        if n == 0 {
            return;
        }
        if n == 1 {
            values[1] = values[0];
        }
        if n < 3 {
            values[2] = values[0];
        }
        if n < 4 {
            values[3] = values[1];
        }
        for (i, value) in values.into_iter().enumerate() {
            if mask & (1 << i) != 0 {
                style.border_styles[i] = value;
            }
        }
    } else if mask == 15 {
        let Some(widths) = parse_edges_shorthand(val, style.font_size) else {
            return;
        };
        let tokens = tokenize_paren_aware(val);
        for (i, count) in style.border_ch.iter_mut().enumerate() {
            let index = if i == 3 && tokens.len() == 3 {
                1
            } else {
                i % tokens.len()
            };
            *count = ch_count(&tokens[index]).unwrap_or(0.);
        }
        style.specified_border_widths = widths;
    } else {
        let Some(px) = border_width(val.trim(), style.font_size) else {
            return;
        };
        let e = &mut style.specified_border_widths;
        for (i, width) in [&mut e.top, &mut e.right, &mut e.bottom, &mut e.left]
            .into_iter()
            .enumerate()
        {
            if mask & (1 << i) != 0 {
                style.border_ch[i] = ch_count(val.trim()).unwrap_or(0.);
                *width = px;
            }
        }
    }
    update_border_widths(style, mask);
}

fn update_border_widths(style: &mut ComputedStyle, mask: u8) {
    let e = &mut style.border;
    let specified = style.specified_border_widths;
    for (i, (edge, width)) in [
        (&mut e.top, specified.top),
        (&mut e.right, specified.right),
        (&mut e.bottom, specified.bottom),
        (&mut e.left, specified.left),
    ]
    .into_iter()
    .enumerate()
    {
        if mask & (1 << i) != 0 {
            *edge = if style.border_styles[i].visible() {
                width
            } else {
                0.
            };
        }
    }
}

fn stroke_keyword(value: &str) -> Option<&'static str> {
    BorderStyle::parse(value).map(BorderStyle::keyword)
}

struct Stroke {
    pub width: f32,
    line_style: &'static str,
    color: Option<Rgba>,
}

fn parse_stroke(
    val: &str,
    font_size: f32,
    current_color: (u8, u8, u8),
    inherited_color: (u8, u8, u8),
) -> Option<Stroke> {
    let mut width = None;
    let mut line_style = None;
    let mut color = None;
    for token in tokenize_paren_aware(val) {
        let lower = token.to_ascii_lowercase();
        if let Some(keyword) = stroke_keyword(&lower) {
            if line_style.replace(keyword).is_some() {
                return None;
            }
            continue;
        }
        if let Some(px) = border_width(&token, font_size) {
            if width.replace(px).is_some() {
                return None;
            }
            continue;
        }
        let c = parse_border_color(&token, current_color, inherited_color)?;
        if color.replace(c).is_some() {
            return None;
        }
    }
    if width.is_none() && line_style.is_none() && color.is_none() {
        return None;
    }
    Some(Stroke {
        width: width.unwrap_or(3.),
        line_style: line_style.unwrap_or("none"),
        color,
    })
}

pub(crate) fn apply_outline(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    prop: &str,
    val: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
) {
    let lower = val.trim().to_ascii_lowercase();
    let value = lower.as_str();
    match prop {
        "outline" => {
            let (width, line, color) = match value {
                "initial" | "unset" => (3., "none", None),
                "inherit" => (
                    parent.outline_width,
                    parent.outline_style,
                    parent.outline_color,
                ),
                _ => {
                    let Some(stroke) = parse_stroke(value, style.font_size, current, inherited)
                    else {
                        return;
                    };
                    (stroke.width, stroke.line_style, stroke.color)
                }
            };
            style.outline_width = width;
            style.outline_style = line;
            style.outline_color = color;
        }
        "outline-width" => {
            style.outline_width = match value {
                "initial" | "unset" => 3.,
                "inherit" => parent.outline_width,
                _ => {
                    let Some(width) = border_width(value, style.font_size) else {
                        return;
                    };
                    width
                }
            }
        }
        "outline-style" => {
            style.outline_style = match value {
                "initial" | "unset" => "none",
                "inherit" => parent.outline_style,
                "auto" => "auto",
                _ => {
                    let Some(keyword) = stroke_keyword(value) else {
                        return;
                    };
                    keyword
                }
            }
        }
        "outline-color" => {
            style.outline_color = match value {
                "initial" | "unset" | "currentcolor" => None,
                "inherit" => parent.outline_color,
                _ => {
                    let Some(c) = parse_border_color(value, current, inherited) else {
                        return;
                    };
                    Some(c)
                }
            }
        }
        _ => return,
    }
    let (r, g, b) = current;
    style.outline = (style.outline_width > 0. && !matches!(style.outline_style, "none" | "hidden"))
        .then_some((
            style.outline_width,
            style.outline_color.unwrap_or(Rgba { r, g, b, a: 255 }),
        ));
}

/// Apply a border shorthand only after validating all its components.
pub(crate) fn apply_border_shorthand(
    style: &mut ComputedStyle,
    val: &str,
    side: EdgeSide,
    current_color: (u8, u8, u8),
    inherited_color: (u8, u8, u8),
) {
    let Some(Stroke {
        width: specified,
        line_style,
        color,
    }) = parse_stroke(val, style.font_size, current_color, inherited_color)
    else {
        return;
    };
    let visible = !matches!(line_style, "none" | "hidden");
    let (r, g, b) = current_color;
    let current = color.is_none()
        || val
            .split_ascii_whitespace()
            .any(|v| v.eq_ignore_ascii_case("currentcolor"));
    let color = color.unwrap_or(Rgba { r, g, b, a: 255 });
    // Omitted style resets to none, even over an existing UA border. A visible
    // style without an explicit width gets the initial width (medium).
    let mask = match side {
        EdgeSide::All => 15,
        EdgeSide::Top => 1,
        EdgeSide::Right => 2,
        EdgeSide::Bottom => 4,
        EdgeSide::Left => 8,
    };
    let ch = val
        .split_ascii_whitespace()
        .find_map(ch_count)
        .unwrap_or(0.);
    let kind = BorderStyle::parse(line_style).unwrap_or_default();
    for (i, edge) in style.border_styles.iter_mut().enumerate() {
        if mask & (1 << i) != 0 {
            style.border_ch[i] = ch;
            *edge = kind;
        }
    }

    match side {
        EdgeSide::Top => style.specified_border_widths.top = specified,
        EdgeSide::Right => style.specified_border_widths.right = specified,
        EdgeSide::Bottom => style.specified_border_widths.bottom = specified,
        EdgeSide::Left => style.specified_border_widths.left = specified,
        EdgeSide::All => style.specified_border_widths = Edges::all(specified),
    }
    let w = if visible { specified } else { 0.0 };
    match side {
        EdgeSide::Top => style.border.top = w,
        EdgeSide::Right => style.border.right = w,
        EdgeSide::Bottom => style.border.bottom = w,
        EdgeSide::Left => style.border.left = w,
        EdgeSide::All => style.border = Edges::all(w),
    }
    // A shorthand resets omitted longhands, including an earlier explicit color.
    set_border_color(style, side, color);
    if current {
        style.border_current |= mask;
    }
}

/// The common sRGB tint form mixes a color with transparent. Premultiplication
/// leaves the RGB channels intact and scales only coverage.
pub(crate) fn parse_border_color(
    token: &str,
    current: (u8, u8, u8),
    inherited: (u8, u8, u8),
) -> Option<Rgba> {
    if let Some(c) = parse_rgba_ctx(token, current, inherited) {
        return Some(c);
    }
    let lower = token.trim().to_ascii_lowercase();
    let args = split_top_commas(lower.strip_prefix("color-mix(")?.strip_suffix(')')?);
    let [space, tint, clear] = args.as_slice() else {
        return None;
    };
    if space != "in srgb" || clear != "transparent" {
        return None;
    }
    let (color, pct) = tint.rsplit_once(' ')?;
    let amount = pct.strip_suffix('%')?.parse::<f32>().ok()?;
    if !(0.0..=100.0).contains(&amount) {
        return None;
    }
    let mut c = parse_rgba_ctx(color, current, inherited)?;
    c.a = (c.a as f32 * amount / 100.).round() as u8;
    Some(c)
}

pub(crate) fn set_border_color(style: &mut ComputedStyle, side: EdgeSide, c: Rgba) {
    let i = match side {
        EdgeSide::All => {
            style.border_current = 0;
            style.border_color = (c.r, c.g, c.b);
            style.border_colors = (c.a != 255).then_some([c; 4]);
            return;
        }
        EdgeSide::Top => 0,
        EdgeSide::Right => 1,
        EdgeSide::Bottom => 2,
        EdgeSide::Left => 3,
    };
    style.border_current &= !(1 << i);
    let (r, g, b) = style.border_color;
    style
        .border_colors
        .get_or_insert([Rgba { r, g, b, a: 255 }; 4])[i] = c;
}

/// Resolve CSS Fonts relative weights against the computed parent, before face matching.
pub(crate) fn parse_font_weight(val: &str, parent: f32) -> Option<f32> {
    let lower = val.trim().to_ascii_lowercase();
    Some(match lower.as_str() {
        "normal" => 400.,
        "bold" => 700.,
        "bolder" if parent < 350. => 400.,
        "bolder" if parent < 550. => 700.,
        "bolder" => parent.max(900.),
        "lighter" if parent < 550. => parent.min(100.),
        "lighter" if parent < 750. => 400.,
        "lighter" => 700.,
        v if has_math_func(v) => eval_math(v, None, None, 0.)?.clamp(1., 1000.),
        v => v
            .parse::<f32>()
            .ok()
            .filter(|n| (1.0..=1000.).contains(n))?,
    })
}

/// Absolute keyword steps at the default medium size of 16 CSS pixels.
const FONT_SIZES: [(&str, f32); 8] = [
    ("xx-small", 9.),
    ("x-small", 10.),
    ("small", 13.),
    ("medium", 16.),
    ("large", 18.),
    ("x-large", 24.),
    ("xx-large", 32.),
    ("xxx-large", 48.),
];

pub(crate) fn absolute_font_size(v: &str) -> Option<f32> {
    FONT_SIZES
        .iter()
        .find_map(|&(name, px)| (v == name).then_some(px))
}

/// Relative keywords move one step on the keyword scale when the parent
/// was sized by that scale. Other sizes keep the continuous multiplier.
pub(crate) fn resolve_font_size(v: &str, parent: &ComputedStyle) -> Option<(f32, bool)> {
    if parent.font_size_keyword && matches!(v, "smaller" | "larger") {
        for pair in FONT_SIZES.windows(2) {
            let (from, to) = if v == "larger" { (0, 1) } else { (1, 0) };
            if pair[from].1 == parent.font_size {
                return Some((pair[to].1, true));
            }
        }
    }
    Some((
        parse_font_size(v, parent.font_size)?,
        absolute_font_size(v).is_some(),
    ))
}

/// Parse a `font-size`: an `<absolute-size>` keyword, `Npx`, `Npt` (×4/3), or `Nem` (relative to
/// `parent_px`). Bare numbers are treated as px.
pub(crate) fn parse_font_size(val: &str, parent_px: f32) -> Option<f32> {
    let v = val.trim().to_ascii_lowercase();
    // Relative keywords resolve against the parent font size (CSS uses ~1.2× steps).
    match v.as_str() {
        "smaller" => return Some(parent_px / 1.2).filter(|n| *n >= 0.0),
        "larger" => return Some(parent_px * 1.2).filter(|n| *n >= 0.0),
        _ => {}
    }
    if let Some(px) = absolute_font_size(&v) {
        return Some(px);
    }
    if has_math_func(&v) {
        // `em` in a font-size resolves against the parent font size.
        return font_length(&v, parent_px);
    }
    let (number, unit) = math::numeric(&v)?;
    if !number.is_finite() || number < 0. {
        return None;
    }
    let px = match unit {
        "" | "px" => number as f32,
        "%" => number as f32 / 100. * parent_px,
        "em" => number as f32 * parent_px,
        "rem" => number as f32 * crate::cascade::root_em(),
        _ if math::unit(unit) => math::Metrics::current(parent_px).length(&v, None)?,
        _ => return None,
    };
    px.is_finite().then_some(px)
}

/// Explicit inheritance copies the computed width, including when the
/// parent's style suppresses painting. currentColor remains a keyword.
pub(crate) fn inherit_border(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    prop: &str,
) -> bool {
    let Some(rest) = prop.strip_prefix("border") else {
        return false;
    };
    let (mask, part) = ["-top", "-right", "-bottom", "-left"]
        .iter()
        .enumerate()
        .find_map(|(i, side)| rest.strip_prefix(side).map(|tail| (1u8 << i, tail)))
        .unwrap_or((15, rest));
    if !matches!(part, "" | "-width" | "-style" | "-color") {
        return false;
    }
    let p = parent.specified_border_widths;
    let widths = [p.top, p.right, p.bottom, p.left];
    let e = &mut style.specified_border_widths;
    for (i, edge) in [&mut e.top, &mut e.right, &mut e.bottom, &mut e.left]
        .into_iter()
        .enumerate()
    {
        if mask & (1 << i) == 0 {
            continue;
        }
        if part.is_empty() || part == "-width" {
            *edge = widths[i];
        }
        if part.is_empty() || part == "-style" {
            style.border_styles[i] = parent.border_styles[i];
        }
    }
    if part.is_empty() || part == "-color" {
        let (r, g, b) = parent.border_color;
        let colors = parent
            .border_colors
            .unwrap_or([Rgba { r, g, b, a: 255 }; 4]);
        for (i, side) in [
            EdgeSide::Top,
            EdgeSide::Right,
            EdgeSide::Bottom,
            EdgeSide::Left,
        ]
        .into_iter()
        .enumerate()
        {
            if mask & (1 << i) != 0 {
                set_border_color(style, side, colors[i]);
            }
        }
        style.border_current |= parent.border_current & mask;
    }
    update_border_widths(style, mask);
    true
}

pub(crate) fn resolve_border_colors(style: &mut ComputedStyle) {
    if style.border_current == 15 {
        style.border_color = style.color;
        style.border_colors = None;
    } else if let Some(colors) = &mut style.border_colors {
        let (r, g, b) = style.color;
        for (i, c) in colors.iter_mut().enumerate() {
            if style.border_current & (1 << i) != 0 {
                *c = Rgba { r, g, b, a: 255 };
            }
        }
    }
}

#[test]
fn inherited_border_components_preserve_lengths_and_current_color() {
    let doc = html::parse("<div><p></p></div>");
    let sheet=css::parse("div{border-width: 1em 3px; color:red; border-right-color:blue}p{border:inherit; font-size:8px; border-style:solid;color:green}");
    let map = crate::cascade(&doc, &[sheet]);
    let s = map.values().find(|s| s.font_size == 8.).unwrap();
    assert_eq!(s.border.top, 16.);
    assert_eq!(s.border.right, 3.);
    assert_eq!(s.get_property("border-top-color"), "rgb(0, 128, 0)");
    assert_eq!(s.get_property("border-right-color"), "rgb(0, 0, 255)");
}
