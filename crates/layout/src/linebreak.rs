//! Break opportunities *inside* a text run (hyphens and a UAX #14 subset for CJK).
//!
//! Inline layout treats the text between breaking spaces as one atomic unit, so a line can only
//! ever be broken where the author wrote a space. That is fine for Latin prose but wrong for
//! scripts that don't use spaces: a Japanese or Chinese paragraph is a single unbreakable "word",
//! so it never wraps, overflows its container, and lays out one line tall instead of many.
//!
//! This module answers "may a line break between these two characters?". The rules implemented are
//! the ones that matter for real text, from UAX #14:
//!
//! * a break is allowed between two ideographic characters (LB18/LB999),
//! * never *before* a closing bracket, sentence-ending mark, or non-starter such as a small kana
//!   or a prolonged sound mark (LB13/LB16/LB19) — those may not begin a line,
//! * never *after* an opening bracket (LB14) — it may not end a line.
//!
//! `word-break` selects between three answers: `normal` gives the ideograph-to-ideograph
//! opportunities above, `break-all` adds one between every pair including Latin, and `keep-all`
//! removes the letter-to-letter ones so a run still wraps at hyphens. The pair prohibitions apply to
//! all three — no value of `word-break` may strand a full stop at the start of a line.
//!
//! Normal permits Hangul syllable breaks; keep-all suppresses them.
/// Han, kana, Hangul and CJK punctuation.
fn is_ideographic(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0xAC00..=0xD7AF | 0xA960..=0xA97F | 0xD7B0..=0xD7FF
        | 0x2E80..=0x2EFF    // CJK radicals supplement
        | 0x3000..=0x303F  // CJK symbols and punctuation
        | 0x3040..=0x309F  // hiragana
        | 0x30A0..=0x30FF  // katakana
        | 0x31F0..=0x31FF  // katakana phonetic extensions
        | 0x3400..=0x4DBF  // CJK unified ideographs extension A
        | 0x4E00..=0x9FFF  // CJK unified ideographs
        | 0xF900..=0xFAFF  // CJK compatibility ideographs
        | 0xFF00..=0xFFEF  // halfwidth and fullwidth forms
        | 0x20000..=0x2FA1F // extensions B onwards
    )
}

/// Classes that may not *begin* a line: closing brackets (CL/CP), sentence-ending and separating
/// marks (EX/IS), and non-starters (NS) such as small kana and the prolonged sound mark.
fn forbidden_at_line_start(c: char) -> bool {
    matches!(
        c,
        // Closing brackets, CJK and fullwidth.
        '）' | '〕' | '］' | '｝' | '〉' | '》' | '」' | '』' | '】' | '〗' | '〙' | '〛'
        | '｠' | '〞' | '’' | '”'
        // Sentence-ending and separating marks.
        | '、' | '。' | '，' | '．' | '：' | '；' | '！' | '？' | '‼' | '⁇' | '⁈' | '⁉'
        | '・' | '･' | '｡' | '､'
        // Non-starters: prolonged sound mark, iteration marks, small kana.
        | 'ー' | 'ｰ' | 'ゝ' | 'ゞ' | '々' | '〻' | '〳' | '〴' | '〵'
        | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ゕ' | 'ゖ'
        | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ'
        | 'ﾞ' | 'ﾟ'
    )
}

/// Opening brackets (OP), which may not *end* a line.
fn forbidden_at_line_end(c: char) -> bool {
    matches!(
        c,
        '（' | '〔'
            | '［'
            | '｛'
            | '〈'
            | '《'
            | '「'
            | '『'
            | '【'
            | '〖'
            | '〘'
            | '〚'
            | '｟'
            | '〝'
            | '‘'
            | '“'
    )
}

/// Whether a line may break between `prev` and `next` under `mode`.
///
/// The pair prohibitions are checked first because they hold regardless of `word-break`: even
/// `break-all` must not strand a closing bracket or a full stop at the start of a line.
pub(crate) fn can_break_between(
    before: Option<char>,
    prev: char,
    next: char,
    mode: style::WordBreak,
) -> bool {
    if matches!(prev, '\u{a0}' | '\u{202f}' | '\u{2060}' | '\u{feff}')
        || matches!(next, '\u{a0}' | '\u{202f}' | '\u{2060}' | '\u{feff}')
        || forbidden_at_line_start(next)
        || forbidden_at_line_end(prev)
    {
        return false;
    }
    // Keep a leading minus with its number, but allow a version or
    // range after a word-internal hyphen. U+2011 stays nonbreaking.
    if matches!(prev, '-' | '‐')
        && (next.is_alphabetic()
            || next == '-'
            || (next.is_numeric() && before.is_some_and(char::is_alphanumeric)))
    {
        return true;
    }
    // U+3000 IDEOGRAPHIC SPACE is a space, not a typographic letter unit, despite sitting in the CJK
    // punctuation block. `keep-all` only suppresses opportunities *between letters*, so the one after
    // U+3000 survives it — and it is the sole thing that lets `keep-all` text wrap at all.
    if prev == '\u{3000}' {
        return true;
    }
    match mode {
        style::WordBreak::KeepAll => false,
        style::WordBreak::BreakAll => true,
        style::WordBreak::Normal => is_ideographic(prev) && is_ideographic(next),
    }
}

/// Cheap pre-check so the common all-Latin run does no segmentation work at all.
fn has_break_candidate(s: &str, mode: style::WordBreak) -> bool {
    s.chars().any(|c| {
        matches!(c, '-' | '‐' | '\u{3000}')
            || (mode == style::WordBreak::Normal && is_ideographic(c))
    })
}

/// Split a run into the largest pieces that must stay together on one line.
///
/// Returns one segment when there is no interior break opportunity, so callers can treat the
/// result uniformly. Only the first segment inherits the run's preceding space; the rest follow
/// with no inter-segment space, since an ideographic break inserts nothing.
pub(crate) fn segments(run: &str, mode: style::WordBreak) -> Vec<&str> {
    // Skip the scan when the run provably has no interior opportunity, so the overwhelmingly common
    // all-Latin `normal` run costs one cheap pass and no allocation beyond the single-element vec.
    let may_have_break = match mode {
        style::WordBreak::BreakAll => true,
        _ => has_break_candidate(run, mode),
    };
    if !may_have_break {
        return vec![run];
    }
    split_at_opportunities(run, |before, prev, next| {
        can_break_between(before, prev, next, mode)
    })
}

/// The first space stays with its preceding word. Each subsequent preserved
/// space may occupy a line of its own, even at the end of the run.
pub(crate) fn break_spaces(run: &str, mode: style::WordBreak) -> Vec<&str> {
    split_at_opportunities(run, |before, prev, next| {
        matches!(prev, ' ' | '\t')
            || (!matches!(next, ' ' | '\t') && can_break_between(before, prev, next, mode))
    })
}

fn split_at_opportunities(
    run: &str,
    can_break: impl Fn(Option<char>, char, char) -> bool,
) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut before = None;
    let mut prev: Option<char> = None;
    for (i, cluster) in crate::text_units::grapheme_indices(run) {
        let c = cluster.chars().next().expect("nonempty grapheme");
        if let Some(p) = prev {
            if can_break(before, p, c) {
                out.push(&run[start..i]);
                start = i;
            }
        }
        before = prev;
        prev = Some(c);
    }
    out.push(&run[start..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `word-break: normal`, the default every test used before the property was honoured.
    fn seg(run: &str) -> Vec<&str> {
        segments(run, style::WordBreak::Normal)
    }

    #[test]
    fn hyphenated_words_wrap_without_splitting_negative_numbers() {
        assert_eq!(seg("Data-Dumper-1.0"), ["Data-", "Dumper-", "1.0"]);
        assert_eq!(seg("-123"), ["-123"]);
        assert_eq!(seg("non‑breaking"), ["non‑breaking"]);
        assert_eq!(segments("a‐b", style::WordBreak::KeepAll), ["a‐", "b"]);
    }

    #[test]
    fn unhyphenated_latin_runs_stay_together() {
        assert_eq!(seg("hello"), vec!["hello"]);
        assert_eq!(seg(""), vec![""]);
    }

    #[test]
    fn ideographs_break_between_every_character() {
        // Without this a CJK paragraph is one atomic word and never wraps.
        assert_eq!(seg("漢字"), vec!["漢", "字"]);
        assert_eq!(seg("テスト"), vec!["テ", "ス", "ト"]);
    }

    #[test]
    fn closing_marks_do_not_start_a_line() {
        // A break before 」 or 。 would leave the mark stranded at the start of the next line.
        assert_eq!(seg("「漢字」"), vec!["「漢", "字」"]);
        assert_eq!(seg("漢。"), vec!["漢。"]);
        assert_eq!(seg("あっ"), vec!["あっ"]);
    }

    #[test]
    fn opening_brackets_do_not_end_a_line() {
        assert_eq!(seg("字（漢"), vec!["字", "（漢"]);
    }

    #[test]
    fn hangul_normal_and_keep_all() {
        // Normal permits syllable boundaries.
        assert_eq!(seg("한국어"), vec!["한", "국", "어"]);
        assert_eq!(
            segments("한국漢字", style::WordBreak::KeepAll),
            vec!["한국漢字"]
        );
    }

    #[test]
    fn mixed_latin_and_ideographs_keeps_latin_intact() {
        assert_eq!(seg("ab漢字"), vec!["ab漢", "字"]);
    }

    #[test]
    fn keep_all_makes_a_cjk_run_atomic() {
        // The whole point of `keep-all`: the run gets no interior opportunities, so it wraps only at
        // spaces. Without this the default breaking would split it and the declaration would be a
        // no-op.
        assert_eq!(segments("漢字", style::WordBreak::KeepAll), vec!["漢字"]);
        assert_eq!(
            segments("テスト", style::WordBreak::KeepAll),
            vec!["テスト"]
        );
    }

    #[test]
    fn keep_all_still_breaks_after_ideographic_space() {
        // WPT `word-break-keep-all-005`: U+3000 is a space, so `keep-all` must not suppress the
        // opportunity after it — otherwise the run cannot wrap anywhere and overflows instead.
        assert_eq!(
            segments("字字\u{3000}字字", style::WordBreak::KeepAll),
            vec!["字字\u{3000}", "字字"]
        );
    }

    #[test]
    fn graphemes_and_nonbreaking_controls() {
        assert_eq!(seg("か\u{3099}き"), vec!["か\u{3099}", "き"]);
        for text in ["a\u{a0}b", "a\u{2060}b", "a\u{202f}b"] {
            assert_eq!(segments(text, style::WordBreak::BreakAll), vec![text]);
        }
        assert_eq!(
            segments("e\u{301}x", style::WordBreak::BreakAll),
            vec!["e\u{301}", "x"]
        );
        assert_eq!(segments("👩‍👩‍👧‍👦x", style::WordBreak::BreakAll), vec!["👩‍👩‍👧‍👦", "x"]);
    }

    #[test]
    fn break_all_segments_latin_too() {
        assert_eq!(
            segments("hello", style::WordBreak::BreakAll),
            vec!["h", "e", "l", "l", "o"]
        );
    }

    #[test]
    fn break_all_still_honours_pair_prohibitions() {
        // Breaking "anywhere" must not strand a closing mark at the start of a line.
        assert_eq!(
            segments("漢。", style::WordBreak::BreakAll),
            vec!["漢。"],
            "。 must not be pushed to the next line",
        );
        assert_eq!(
            segments("a（b", style::WordBreak::BreakAll),
            vec!["a", "（b"],
            "（ must not be left at the end of a line",
        );
    }
}
