//! Last-resort glyph coverage independent of the host's font installation.
use super::Face;
use std::sync::OnceLock;
use swash::text::{Codepoint, Script};

// Keep a separate cache per script. Most pages need only a few of these faces.
macro_rules! script_faces {
    ($($script:ident => ($file:literal, $sample:literal)),+ $(,)?) => {
        pub(super) fn lookup(ch: char) -> Option<&'static Face> {
            let face = match ch.script() {
                $(Script::$script => {
                    static FACE: OnceLock<Face> = OnceLock::new();
                    FACE.get_or_init(|| {
                        Face::load(include_bytes!(concat!("../../assets/", $file, "-Regular.ttf")).to_vec())
                            .expect(concat!("bundled ", $file))
                    })
                },)+
                _ => return None,
            };
            (face.lookup_glyph_index(ch) != 0).then_some(face)
        }

        #[test]
        fn bundled_faces_cover_their_scripts_without_system_fonts() {
            $(assert!(lookup($sample).is_some(), "{}", $file);)+
            assert!(lookup('A').is_none());
        }
    }
}

script_faces! {
    Myanmar => ("noto-myanmar/NotoSansMyanmar", 'ၽ'),
    Armenian => ("noto-scripts/NotoSansArmenian", 'Ա'),
    Hebrew => ("noto-scripts/NotoSansHebrew", 'א'),
    Arabic => ("noto-scripts/NotoSansArabic", 'ع'),
    Syriac => ("noto-scripts/NotoSansSyriac", 'ܐ'),
    Thaana => ("noto-scripts/NotoSansThaana", 'ހ'),
    Nko => ("noto-scripts/NotoSansNKo", 'ߏ'),
    Devanagari => ("noto-scripts/NotoSansDevanagari", 'ह'),
    Bengali => ("noto-scripts/NotoSansBengali", 'ব'),
    Gurmukhi => ("noto-scripts/NotoSansGurmukhi", 'ਪ'),
    Gujarati => ("noto-scripts/NotoSansGujarati", 'ગ'),
    Oriya => ("noto-scripts/NotoSansOriya", 'ଓ'),
    Tamil => ("noto-scripts/NotoSansTamil", 'த'),
    Telugu => ("noto-scripts/NotoSansTelugu", 'త'),
    Kannada => ("noto-scripts/NotoSansKannada", 'ಕ'),
    Malayalam => ("noto-scripts/NotoSansMalayalam", 'മ'),
    Sinhala => ("noto-scripts/NotoSansSinhala", 'ස'),
    Thai => ("noto-scripts/NotoSansThai", 'ท'),
    Lao => ("noto-scripts/NotoSansLao", 'ລ'),
    Tibetan => ("noto-scripts/NotoSerifTibetan", 'བ'),
    Georgian => ("noto-scripts/NotoSansGeorgian", 'გ'),
    Ethiopic => ("noto-scripts/NotoSansEthiopic", 'አ'),
    Cherokee => ("noto-scripts/NotoSansCherokee", 'Ꭹ'),
    CanadianAboriginal => ("noto-scripts/NotoSansCanadianAboriginal", 'ᐃ'),
    Khmer => ("noto-scripts/NotoSansKhmer", 'ខ'),
    TaiLe => ("noto-scripts/NotoSansTaiLe", 'ᥑ'),
    OlChiki => ("noto-scripts/NotoSansOlChiki", 'ᱟ'),
    Glagolitic => ("noto-scripts/NotoSansGlagolitic", 'Ⰲ'),
    Tifinagh => ("noto-scripts/NotoSansTifinagh", 'ⴰ'),
    SylotiNagri => ("noto-scripts/NotoSansSylotiNagri", 'ꠍ'),
    MeeteiMayek => ("noto-scripts/NotoSansMeeteiMayek", 'ꯃ'),
    Gothic => ("noto-scripts/NotoSansGothic", '𐌲'),
}
