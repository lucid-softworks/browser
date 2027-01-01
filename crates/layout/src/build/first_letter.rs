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

    fn visit(
        &mut self,
        boxes: &mut Vec<LayoutBox>,
        letter: &style::ComputedStyle,
        parent: &style::ComputedStyle,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    ) {
        let mut index = 0;
        while index < boxes.len() && !matches!(self, Self::Done) {
            let bx = &mut boxes[index];
            if is_out_of_flow(bx, styles) || float_of(bx, styles) != style::Float::None {
                index += 1;
                continue;
            }
            match &bx.content {
                BoxContent::Marker(_) => {}
                BoxContent::Inline | BoxContent::Anonymous | BoxContent::Block
                    if style_of(bx, styles).is_none_or(|s| {
                        matches!(s.display, style::Display::Block | style::Display::Inline)
                    }) =>
                {
                    grow_stack(|| self.visit(&mut bx.children, letter, parent, styles));
                    // Punctuation cannot extend across a block boundary.
                    if !matches!(bx.content, BoxContent::Inline) {
                        *self = Self::Done;
                    }
                }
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
                        // Inherit the actual inline run's foreground, including
                        // generated content, when the pseudo only changes metrics.
                        let mut paint = paint_style_of(letter);
                        if letter.color == parent.color && letter.color_alpha == parent.color_alpha
                        {
                            paint.color = bx.style.color;
                            paint.color_alpha = bx.style.color_alpha;
                        }
                        runs.push(LayoutBox::new(BoxContent::Text(selected), paint, bx.node));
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

pub(super) fn apply(
    boxes: &mut Vec<LayoutBox>,
    letter: &style::ComputedStyle,
    parent: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    Selection::default().visit(boxes, letter, parent, styles);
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
            apply(
                &mut boxes,
                &letter,
                &style::ComputedStyle::default(),
                &HashMap::new(),
            );
            assert_eq!(boxes.len(), 2);
            assert_eq!(boxes[0].content, BoxContent::Text(selected.into()));
            assert_eq!(boxes[0].style.color, letter.color);
            assert_eq!(boxes[1].content, BoxContent::Text(rest.into()));
            assert_eq!(boxes[1].style.color, PaintStyle::default().color);
            assert_eq!(boxes[0].node, boxes[1].node);
        }
    }

    #[test]
    fn first_letter_skips_absolute_content_and_finds_the_first_in_flow_block() {
        let mut absolute = LayoutBox::new(
            BoxContent::Block,
            PaintStyle::default(),
            Some(dom::NodeId(9)),
        );
        absolute.children.push(text("skip"));
        let mut block = LayoutBox::new(BoxContent::Block, PaintStyle::default(), None);
        let mut run = text("Text");
        run.style.color = (0, 128, 0);
        block.children.push(run);
        let mut boxes = vec![absolute, block];
        let styles = HashMap::from([(
            dom::NodeId(9),
            style::ComputedStyle {
                position: style::Position::Absolute,
                ..Default::default()
            },
        )]);
        let letter = style::ComputedStyle {
            font_size: 36.,
            ..Default::default()
        };
        apply(
            &mut boxes,
            &letter,
            &style::ComputedStyle::default(),
            &styles,
        );
        assert_eq!(
            boxes[0].children[0].content,
            BoxContent::Text("skip".into())
        );
        let selected = &boxes[1].children[0];
        assert_eq!(selected.content, BoxContent::Text("T".into()));
        assert_eq!(selected.style.color, (0, 128, 0));
        assert_eq!(selected.style.font_size, 36.);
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
        apply(
            &mut boxes,
            &letter,
            &style::ComputedStyle::default(),
            &HashMap::new(),
        );
        assert_eq!(boxes.len(), 5);
        assert_eq!(boxes[0].style.font_size, PaintStyle::default().font_size);
        assert_eq!(boxes[1].style.font_size, 36.);
        assert_eq!(boxes[2].children[0].style.font_size, 36.);
        assert_eq!(boxes[3].style.font_size, 36.);
        assert_eq!(boxes[4].content, BoxContent::Text("est".into()));
        assert_eq!(boxes[4].style.font_size, PaintStyle::default().font_size);
    }
}
