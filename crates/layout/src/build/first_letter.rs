//! Split the first typographic letter before inline layout measures the runs.
use super::*;
use icu_properties::{props::GeneralCategory, CodePointMapData};

fn punctuation(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(c),
        OpenPunctuation
            | ClosePunctuation
            | InitialPunctuation
            | FinalPunctuation
            | OtherPunctuation
    )
}

// An inline boundary may separate punctuation and the letter it surrounds.
#[derive(Default)]
enum Selection {
    #[default]
    LeadingSpace,
    LeadingPunctuation,
    TrailingPunctuation,
    Done,
}

impl Selection {
    fn range(&mut self, text: &str) -> Option<std::ops::Range<usize>> {
        let mut start = None;
        let mut end = text.len();
        for (i, unit) in grapheme_indices(text) {
            let c = unit.chars().next().unwrap();
            *self = match (&*self, c) {
                (Self::LeadingSpace, c) if c.is_whitespace() => continue,
                (_, c) if c.is_whitespace() => Self::Done,
                (Self::TrailingPunctuation, c) if !punctuation(c) => Self::Done,
                (Self::TrailingPunctuation, _) => Self::TrailingPunctuation,
                (_, c) if punctuation(c) => Self::LeadingPunctuation,
                _ => Self::TrailingPunctuation,
            };
            if matches!(self, Self::Done) {
                end = i;
                break;
            }
            start.get_or_insert(i);
        }
        start.map(|i| i..end)
    }

    fn visit(&mut self, boxes: &mut Vec<LayoutBox>, letter: &style::ComputedStyle) {
        let mut index = 0;
        while index < boxes.len() && !matches!(self, Self::Done) {
            let bx = &mut boxes[index];
            match &bx.content {
                BoxContent::Marker(_) => {}
                BoxContent::Inline => grow_stack(|| self.visit(&mut bx.children, letter)),
                BoxContent::Text(text) => {
                    if let Some(range) = self.range(text) {
                        let mut runs = Vec::with_capacity(3);
                        if range.start != 0 {
                            runs.push(LayoutBox::new(
                                BoxContent::Text(text[..range.start].into()),
                                bx.style.clone(),
                                bx.node,
                            ));
                        }
                        let selected =
                            apply_text_transform(&text[range.clone()], letter.text_transform);
                        runs.push(LayoutBox::new(
                            BoxContent::Text(selected),
                            paint_style_of(letter),
                            bx.node,
                        ));
                        if range.end != text.len() {
                            runs.push(LayoutBox::new(
                                BoxContent::Text(text[range.end..].into()),
                                bx.style.clone(),
                                bx.node,
                            ));
                        }
                        let count = runs.len();
                        boxes.splice(index..=index, runs);
                        index += count;
                        continue;
                    }
                }
                _ => *self = Self::Done,
            }
            index += 1;
        }
    }
}

pub(super) fn apply(boxes: &mut Vec<LayoutBox>, letter: &style::ComputedStyle) {
    Selection::default().visit(boxes, letter);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> LayoutBox {
        LayoutBox::new(
            BoxContent::Text(value.into()),
            PaintStyle::default(),
            Some(dom::NodeId(7)),
        )
    }

    #[test]
    fn first_letter_preserves_following_text_and_graphemes() {
        for (input, selected, rest) in [
            (")T)est", ")T)", "est"),
            ("]T]est", "]T]", "est"),
            ("“(A\u{301})!”bc", "“(A\u{301})!”", "bc"),
            ("É—té", "É", "—té"),
            ("a_b", "a", "_b"),
        ] {
            let mut boxes = vec![text(input)];
            let letter = style::ComputedStyle {
                font_size: 36.,
                color: (0, 128, 0),
                ..Default::default()
            };
            apply(&mut boxes, &letter);
            assert_eq!(boxes.len(), 2);
            assert_eq!(boxes[0].content, BoxContent::Text(selected.into()));
            assert_eq!(boxes[0].style.color, letter.color);
            assert_eq!(boxes[1].content, BoxContent::Text(rest.into()));
            assert_eq!(boxes[1].style.color, PaintStyle::default().color);
            assert_eq!(boxes[0].node, boxes[1].node);
        }
    }

    #[test]
    fn first_letter_tracks_punctuation_across_inline_boundaries() {
        let mut inline = LayoutBox::new(BoxContent::Inline, PaintStyle::default(), None);
        inline.children.push(text("T"));
        let mut boxes = vec![text("  («"), inline, text("»)est")];
        let letter = style::ComputedStyle {
            font_size: 36.,
            ..Default::default()
        };
        apply(&mut boxes, &letter);
        assert_eq!(boxes.len(), 5);
        assert_eq!(boxes[0].style.font_size, PaintStyle::default().font_size);
        assert_eq!(boxes[1].style.font_size, 36.);
        assert_eq!(boxes[2].children[0].style.font_size, 36.);
        assert_eq!(boxes[3].style.font_size, 36.);
        assert_eq!(boxes[4].content, BoxContent::Text("est".into()));
        assert_eq!(boxes[4].style.font_size, PaintStyle::default().font_size);
    }
}
