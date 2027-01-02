//! Resolve embedding levels across inline style and pseudo-element boundaries.
//! Line breaking still sees logical words. L2 reordering runs on each finished
//! line and preserves the style and source node of every fragment.
use crate::{InlineItem, TextMeasurer};
use icu_properties::{props::BidiMirroringGlyph, CodePointMapData};
use style::{ComputedStyle, Direction};
use unicode_bidi::{bidi_class, BidiClass, BidiInfo, Level};
use unicode_segmentation::UnicodeSegmentation;

/// Custom overflow strings form an isolated bidi run. Their direction
/// comes from the paragraph, independently of the adjacent clipped text.
pub(crate) fn isolated_marker(text: &str, direction: Direction) -> String {
    let level = if direction == Direction::Rtl {
        Level::rtl()
    } else {
        Level::ltr()
    };
    let info = BidiInfo::new(text, Some(level));
    info.paragraphs
        .iter()
        .map(|p| info.reorder_line(p, p.range.clone()))
        .collect()
}

#[derive(Default)]
pub(crate) struct Boundaries(Vec<(usize, &'static str)>);

impl Boundaries {
    pub(crate) fn open(&mut self, index: usize, style: Option<&ComputedStyle>) -> &'static str {
        let Some(cs) = style else { return "" };
        let rtl = cs.direction == Direction::Rtl;
        let (open, close) = match cs.extra_properties.get("unicode-bidi").map(String::as_str) {
            Some("bidi-override") => (if rtl { "\u{202e}" } else { "\u{202d}" }, "\u{202c}"),
            Some("embed") => (if rtl { "\u{202b}" } else { "\u{202a}" }, "\u{202c}"),
            Some("isolate") => (if rtl { "\u{2067}" } else { "\u{2066}" }, "\u{2069}"),
            Some("plaintext") => ("\u{2068}", "\u{2069}"),
            Some("isolate-override") => (
                if rtl {
                    "\u{2068}\u{202e}"
                } else {
                    "\u{2068}\u{202d}"
                },
                "\u{202c}\u{2069}",
            ),
            _ => return "",
        };
        self.0.push((index, open));
        close
    }

    pub(crate) fn close(&mut self, index: usize, close: &'static str) {
        if !close.is_empty() {
            self.0.push((index, close));
        }
    }
}

fn control(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// An uninterrupted left-to-right run keeps its visual edges in an RTL paragraph.
pub(crate) fn unbroken_ltr(items: &[InlineItem]) -> bool {
    items.iter().all(|item| {
        let InlineItem::Word { text, .. } = item else {
            return false;
        };
        let mut strong = false;
        for c in text.chars() {
            match bidi_class(c) {
                BidiClass::L => strong = true,
                BidiClass::R | BidiClass::AL | BidiClass::AN => return false,
                _ if control(c) => return false,
                _ => {}
            }
        }
        strong
    })
}

pub(crate) fn rtl_override(cs: Option<&ComputedStyle>) -> bool {
    cs.is_some_and(|s| {
        s.direction == Direction::Rtl
            && matches!(
                s.extra_properties.get("unicode-bidi").map(String::as_str),
                Some("bidi-override" | "isolate-override")
            )
    })
}

/// Nonprinting controls have no glyph or letter-spacing advance. The kerning
/// of an overridden word is determined by its visual order, as in line layout.
pub(crate) fn measurement_text(text: &str, rtl_override: bool) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if rtl_override {
        Cow::Owned(
            text.graphemes(true)
                .rev()
                .flat_map(str::chars)
                .filter(|&c| !control(c))
                .collect(),
        )
    } else if !text.is_ascii() && text.chars().any(control) {
        Cow::Owned(text.chars().filter(|&c| !control(c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

struct Resolved {
    paragraph_direction: Option<Direction>,
    level: Level,
    space: Option<Level>,
    // Isolate initiators and PDI participate in reordering without drawing.
    boundary: Option<(Level, bool)>,
}

pub(crate) struct Paragraph {
    levels: std::vec::IntoIter<Resolved>,
    rtl_override: bool,
}

impl Paragraph {
    pub(crate) fn resolve(
        items: &mut [InlineItem],
        boundaries: &Boundaries,
        direction: Direction,
        block: Option<&ComputedStyle>,
    ) -> Option<Self> {
        let rtl = direction == Direction::Rtl;
        let mode = block
            .and_then(|s| s.extra_properties.get("unicode-bidi"))
            .map(String::as_str);
        let override_text = matches!(mode, Some("bidi-override" | "isolate-override"));
        let needs_bidi = |item: &InlineItem| {
            let InlineItem::Word { text, .. } = item else {
                return false;
            };
            !text.is_ascii()
                && text.chars().any(|c| {
                    control(c)
                        || matches!(bidi_class(c), BidiClass::R | BidiClass::AL | BidiClass::AN)
                })
        };
        if !rtl && !override_text && boundaries.0.is_empty() && !items.iter().any(needs_bidi) {
            return None;
        }
        let mut text = String::new();
        if override_text {
            text.push(if rtl { '\u{202e}' } else { '\u{202d}' });
        }
        let mut boundaries = boundaries.0.iter().peekable();
        let mut offsets = Vec::new();
        let mut space = None;
        let mut trailing_space = false;
        let mut boundary = None;
        for (idx, item) in items.iter_mut().enumerate() {
            // CSS collapses whitespace before bidi resolution. A retained
            // separator belongs to the first source character, so place it
            // on the correct side of any embedding or isolate controls.
            let separated = matches!(
                item,
                InlineItem::Word {
                    leads_space: true,
                    ..
                }
            );
            if separated && trailing_space && space.is_none() {
                space = Some(text.len());
                text.push(' ');
            }
            while let Some((_, chars)) = boundaries.next_if(|(at, _)| *at == idx) {
                if chars.starts_with(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}']) {
                    boundary = Some(text.len());
                }
                text.push_str(chars);
            }
            if separated && !trailing_space && space.is_none() {
                space = Some(text.len());
                text.push(' ');
            }
            trailing_space = matches!(
                item,
                InlineItem::Word {
                    ends_space: true,
                    ..
                }
            );
            match item {
                InlineItem::Word {
                    text: word,
                    leads_space,
                    style,
                    ..
                } => {
                    *leads_space = space.is_some();
                    let upright = style.text_orientation == Some(style::TextOrientation::Upright);
                    word.retain(|c| {
                        if matches!(c, '\u{2066}'..='\u{2069}') {
                            boundary = Some(text.len());
                        }
                        if !control(c) {
                            offsets.push((text.len(), space.take(), boundary.take()));
                        }
                        // Only the bidi resolution buffer uses the forced
                        // strong L class. The source glyphs remain unchanged.
                        text.push(if upright && !control(c) { 'A' } else { c });
                        !control(c)
                    });
                }
                InlineItem::Atomic(_) => {
                    offsets.push((text.len(), space.take(), boundary.take()));
                    text.push('\u{fffc}');
                }
                InlineItem::Break { paragraph, .. } => {
                    text.push(if *paragraph { '\n' } else { '\u{2028}' });
                    space = None;
                }
            }
        }
        for (_, chars) in boundaries {
            text.push_str(chars);
        }
        let base = match mode {
            Some("plaintext") => None,
            _ if rtl => Some(Level::rtl()),
            _ => Some(Level::ltr()),
        };
        let info = BidiInfo::new(&text, base);
        let mut paragraphs = info.paragraphs.iter().peekable();
        let levels = offsets
            .into_iter()
            .map(|(at, space, boundary)| Resolved {
                paragraph_direction: if base.is_none() {
                    while paragraphs.next_if(|p| p.range.end <= at).is_some() {}
                    paragraphs.peek().map(|p| {
                        if p.level.is_rtl() {
                            Direction::Rtl
                        } else {
                            Direction::Ltr
                        }
                    })
                } else {
                    None
                },
                level: info.levels[at],
                space: space.map(|s| info.levels[s]),
                boundary: boundary.map(|s| (info.levels[s], space.is_some_and(|at| at < s))),
            })
            .collect::<Vec<_>>();
        Some(Self {
            levels: levels.into_iter(),
            rtl_override: rtl && override_text,
        })
    }

    /// Soft wraps retain the base direction selected by the first strong
    /// character of their paragraph, including lines with only neutral text.
    pub(crate) fn line_direction(&self) -> Option<Direction> {
        self.levels.as_slice().first()?.paragraph_direction
    }

    pub(crate) fn reorder(
        &mut self,
        items: &mut Vec<(InlineItem, f32)>,
        measurer: &dyn TextMeasurer,
        vertical: bool,
    ) -> f32 {
        let mirror = CodePointMapData::<BidiMirroringGlyph>::new();
        let mut pieces = Vec::new();
        let mut levels = Vec::new();
        let mut logical_x = 0.;
        for (item, off) in items.drain(..) {
            let width = item.line_metrics(measurer, self.rtl_override, vertical).0;
            let leading = if let InlineItem::Word { leading, .. } = &item {
                *leading
            } else {
                0.
            };
            let trailing = if let InlineItem::Word { trailing, .. } = &item {
                *trailing
            } else {
                0.
            };
            let gap = off - leading - logical_x;
            logical_x = off + width + trailing;
            if matches!(&item, InlineItem::Word { text, .. } if text.is_empty()) {
                logical_x -= gap;
                continue;
            }
            let Resolved {
                paragraph_direction: _,
                level,
                space,
                boundary,
            } = self.levels.next().unwrap_or(Resolved {
                paragraph_direction: None,
                level: Level::ltr(),
                space: None,
                boundary: None,
            });
            if let Some((boundary, false)) = boundary {
                pieces.push((None, 0.));
                levels.push(boundary);
            }
            if gap > 0.001 {
                pieces.push((None, gap));
                levels.push(space.unwrap_or(level));
            }
            if let Some((boundary, true)) = boundary {
                pieces.push((None, 0.));
                levels.push(boundary);
            }
            if let InlineItem::Word {
                text, style, node, ..
            } = item
            {
                let mut start = 0;
                let mut current = level;
                let mut push = |word: &str, level: Level, first: bool, last: bool| {
                    // The complex-script shaper positions Arabic clusters from the
                    // right edge itself and needs the original joining context.
                    let text = if level.is_rtl()
                        && !word.chars().any(|c| bidi_class(c) == BidiClass::AL)
                    {
                        word.graphemes(true)
                            .rev()
                            .flat_map(str::chars)
                            .map(|c| mirror.get(c).mirroring_glyph.unwrap_or(c))
                            .collect()
                    } else {
                        word.to_owned()
                    };
                    let fragment = InlineItem::Word {
                        text,
                        style: style.clone(),
                        node,
                        leads_space: false,
                        ends_space: false,
                        leading: if first { leading } else { 0. },
                        trailing: if last { trailing } else { 0. },
                    };
                    let advance = fragment.metrics(measurer).0;
                    pieces.push((Some(fragment), advance));
                    levels.push(level);
                };
                for (at, _) in text.char_indices().skip(1) {
                    let Some(next) = self.levels.next() else {
                        continue;
                    };
                    if next.level != current || next.boundary.is_some() {
                        push(&text[start..at], current, start == 0, false);
                        current = next.level;
                        start = at;
                    }
                }
                push(&text[start..], current, start == 0, true);
            } else {
                pieces.push((Some(item), width));
                levels.push(level);
            }
        }
        let order = BidiInfo::reorder_visual(&levels);
        // A reordering can split one decorated inline into disjoint runs.
        // Its margins, padding and borders surround the visual extremes.
        let mut edges = std::collections::HashMap::new();
        for &i in &order {
            if let Some(InlineItem::Word {
                node: Some(node),
                leading,
                trailing,
                ..
            }) = &mut pieces[i].0
            {
                let (left, right, _, last) = edges.entry(*node).or_insert((0., 0., i, i));
                *left += std::mem::take(leading);
                *right += std::mem::take(trailing);
                *last = i;
            }
        }
        for (_, (left, right, first, last)) in edges {
            if let Some(InlineItem::Word { leading, .. }) = &mut pieces[first].0 {
                *leading = left;
            }
            if let Some(InlineItem::Word { trailing, .. }) = &mut pieces[last].0 {
                *trailing = right;
            }
        }
        let mut x = 0.;
        let mut separated = false;
        for i in order {
            let (item, width) = &mut pieces[i];
            if let Some(mut item) = item.take() {
                let mut end = 0.;
                if let InlineItem::Word {
                    leading,
                    trailing,
                    leads_space,
                    ..
                } = &mut item
                {
                    *leads_space = separated;
                    x += *leading;
                    end = *trailing;
                }
                items.push((item, x));
                separated = false;
                x += end;
            } else if *width > 0. {
                // Two spaces separated by a directional run in logical order
                // may become adjacent after reordering. Only logical spaces collapse.
                if separated {
                    if let Some((InlineItem::Word { text, .. }, _)) = items.last_mut() {
                        text.push(' ');
                    }
                }
                separated = true;
            }
            x += *width;
        }
        x
    }
}
