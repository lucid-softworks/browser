//! Typographic unit boundary adapter for eventual native implementation.
use unicode_segmentation::UnicodeSegmentation;
pub fn grapheme_indices(text: &str) -> impl DoubleEndedIterator<Item = (usize, &str)> {
    text.grapheme_indices(true)
}
