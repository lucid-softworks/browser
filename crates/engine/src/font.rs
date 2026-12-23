//! Font matching, metrics and rasterization. Keep both font libraries behind
//! the same GlyphRasterizer boundary so layout and painting agree on advances.

mod arabic;
mod variable;
use variable::OutlineFont;

use paint::{GlyphBitmap, GlyphRasterizer};

/// Candidate single-file TTFs for the DEFAULT (proportional sans-serif) UA font, tried in order, per
/// OS. The web overwhelmingly uses proportional sans/serif text, so the default must be proportional
/// — a monospace default makes every page (e.g. wikipedia.org) render fixed-width. Prefer modern
/// fonts with a proper UNICODE cmap: legacy fonts (e.g. macOS Monaco/Geneva) carry a Mac-Roman cmap
/// where byte 0xB7 is `∑`, so `·` (U+00B7) and most non-ASCII glyphs map to the WRONG glyph.
/// (A future upgrade is `font-kit` for true system font enumeration + per-`font-family` serif/
/// monospace selection; this fixed list is dependency-free.)
#[cfg(target_os = "macos")]
const FONT_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial.ttf", // proportional sans (reliable single-file TTF)
    "/System/Library/Fonts/SFNS.ttf",               // San Francisco (proportional), if parseable
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/System/Library/Fonts/Geneva.ttf",
    "/System/Library/Fonts/SFNSMono.ttf", // monospace — only if no proportional face is available
];

#[cfg(target_os = "linux")]
const FONT_CANDIDATES: &[&str] = &[
    // Debian/Ubuntu layout, then Fedora/Arch (/usr/share/fonts/{TTF,...}).
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
];

#[cfg(target_os = "windows")]
const FONT_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\consola.ttf", // Consolas (monospace)
    r"C:\Windows\Fonts\lucon.ttf",   // Lucida Console
    r"C:\Windows\Fonts\segoeui.ttf", // Segoe UI
    r"C:\Windows\Fonts\arial.ttf",
    r"C:\Windows\Fonts\arialuni.ttf", // Arial Unicode MS (broad coverage, if installed)
    r"C:\Windows\Fonts\tahoma.ttf",
];

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const FONT_CANDIDATES: &[&str] = &[];

/// Broad-coverage fonts consulted, in order, for glyphs the primary font lacks (CJK, Cyrillic,
/// Greek, Arabic, Hebrew, symbols, …). Without this, non-Latin text on e.g. wikipedia.org renders
/// as blanks/`.notdef`, since the primary monospace/Latin face has no glyphs for those scripts.
/// `.ttc` collections load face 0, which is the regular weight for these families.
#[cfg(target_os = "macos")]
const FALLBACK_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf", // huge coverage (Latin/Greek/Cyrillic/CJK/Arabic/Hebrew…)
    "/System/Library/Fonts/PingFang.ttc",                   // CJK (Simplified/Traditional Chinese)
    "/System/Library/Fonts/Hiragino Sans GB.ttc",           // CJK fallback
    "/System/Library/Fonts/Apple Symbols.ttf",              // math/misc symbols
    "/System/Library/Fonts/Supplemental/Arial.ttf",
];

#[cfg(target_os = "linux")]
const FALLBACK_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
];

#[cfg(target_os = "windows")]
const FALLBACK_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\arialuni.ttf", // Arial Unicode MS (broad), if installed
    r"C:\Windows\Fonts\msyh.ttc",     // Microsoft YaHei (CJK)
    r"C:\Windows\Fonts\msgothic.ttc", // MS Gothic (CJK)
    r"C:\Windows\Fonts\seguisym.ttf", // Segoe UI Symbol
    r"C:\Windows\Fonts\arial.ttf",
];

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const FALLBACK_CANDIDATES: &[&str] = &[];

/// The shared, lazily-loaded fallback font chain (parsed once for the whole process). Web-font
/// faces and the system font both consult it for glyphs they lack.
fn fallback_fonts() -> &'static [Face] {
    use std::sync::OnceLock;
    static FONTS: OnceLock<Vec<Face>> = OnceLock::new();
    FONTS.get_or_init(|| {
        FALLBACK_CANDIDATES
            .iter()
            .filter_map(|path| std::fs::read(path).ok())
            .filter_map(Face::load)
            .collect()
    })
}

struct Face {
    base: fontdue::Font,
    variable: Option<std::sync::Arc<OutlineFont>>,
    arabic: Option<std::sync::Arc<OutlineFont>>,
}

impl Face {
    fn load(bytes: Vec<u8>) -> Option<Self> {
        let base =
            fontdue::Font::from_bytes(bytes.as_slice(), fontdue::FontSettings::default()).ok()?;
        let outline = OutlineFont::new(bytes).map(std::sync::Arc::new);
        Some(Self {
            arabic: outline.as_ref().filter(|_| base.has_glyph('ا')).cloned(),
            base,
            variable: outline.filter(|font| font.has_weight_axis()),
        })
    }
    fn lookup_glyph_index(&self, ch: char) -> u16 {
        self.base.lookup_glyph_index(ch)
    }
}

#[derive(Clone)]
pub struct SystemFont {
    font: std::sync::Arc<Face>,
    ranges: Vec<(u32, u32)>,
    subsets: Vec<Self>,
}

/// The set of fonts available while measuring/painting a page: the system fallback face plus any
/// loaded `@font-face` web fonts (keyed by lowercased family name). [`pick`](Fonts::pick) resolves a
/// computed `font-family` list to the face to draw a run with — the same selection layout uses to
/// MEASURE text, so the painter draws with the very font the run was sized for (without this, a run
/// in a web font is measured in that font but painted in the system font: wrong glyphs).
#[derive(Clone, Copy)]
pub(crate) struct Fonts<'a> {
    pub(crate) system: &'a dyn GlyphRasterizer,
    pub(crate) faces: &'a std::collections::HashMap<String, SystemFont>,
}

impl<'a> Fonts<'a> {
    /// Pick the loaded font for a computed `font-family` list: the first comma-separated family that
    /// names a loaded `@font-face` web font, else the system font.
    pub(crate) fn pick(&self, family: Option<&str>, weight: f32) -> RunFont<'a> {
        if let Some(list) = family {
            for fam in list.split(',') {
                let name = fam.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
                if let Some(face) = self.faces.get(&name) {
                    return RunFont {
                        fallback: face,
                        web: Some(face),
                        coords: Default::default(),
                        weight,
                    };
                }
            }
        }
        RunFont {
            fallback: self.system,
            web: None,
            coords: Default::default(),
            weight,
        }
    }
}

impl SystemFont {
    /// Load the first available system font. Returns `None` if none could be read/parsed.
    pub fn load() -> Option<Self> {
        for path in FONT_CANDIDATES {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            if let Some(font) = Face::load(bytes) {
                return Some(Self {
                    ranges: vec![],
                    subsets: vec![],
                    font: std::sync::Arc::new(font),
                });
            }
        }
        None
    }

    /// Load a font from in-memory `@font-face` `src` bytes. Bare TrueType/OpenType is parsed
    /// directly; a WOFF2 (`wOF2`) wrapper is first decoded to SFNT (see [`crate::woff2`]) — a
    /// MALFORMED WOFF2 fails to decode and yields `None`, so the caller falls back to the next
    /// source (matching the WOFF2 conformance reftests). Legacy `woff` (1.0) is not decoded.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let bytes = if bytes.starts_with(b"wOF2") {
            crate::woff2::decode(&bytes)?
        } else {
            bytes
        };
        Face::load(bytes).map(|font| Self {
            ranges: vec![],
            subsets: vec![],
            font: std::sync::Arc::new(font),
        })
    }

    pub(crate) fn has_subset(&self, ranges: &[(u32, u32)]) -> bool {
        self.ranges == ranges || self.subsets.iter().any(|face| face.ranges == ranges)
    }

    pub(crate) fn with_ranges(mut self, ranges: Vec<(u32, u32)>) -> Self {
        self.ranges = ranges;
        self
    }

    pub(crate) fn add_subset(&mut self, other: Self) {
        self.subsets.push(other);
    }

    fn matching_face(&self, ch: char) -> Option<&Self> {
        // Later overlapping ranges take precedence, provided the face actually has the glyph.
        self.subsets
            .iter()
            .rev()
            .chain(std::iter::once(self))
            .find(|face| {
                (face.ranges.is_empty()
                    || face
                        .ranges
                        .iter()
                        .any(|&(a, b)| (a..=b).contains(&(ch as u32))))
                    && face.font.lookup_glyph_index(ch) != 0
            })
    }

    /// Pick the font to draw `ch` with: this face if it has the glyph, otherwise the first fallback
    /// font that does (so non-Latin text falls back to a broad-coverage face). Falls back to this
    /// face when nothing has the glyph (it then renders `.notdef`).
    fn font_for(&self, ch: char) -> &Face {
        if let Some(face) = self.matching_face(ch) {
            return &face.font;
        }
        for f in fallback_fonts() {
            if f.lookup_glyph_index(ch) != 0 {
                return f;
            }
        }
        &self.font
    }
}

impl GlyphRasterizer for SystemFont {
    fn shape_run(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        spacing: f32,
        paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
    ) -> Option<f32> {
        arabic::shape(self, text, px, weight, spacing, paint)
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
        let (m, coverage) = self.font_for(ch).base.rasterize(ch, px);
        if m.width == 0 || m.height == 0 {
            return None;
        }
        Some(GlyphBitmap {
            width: m.width,
            height: m.height,
            // fontdue gives offsets relative to the baseline / pen; convert to a top-left
            // origin: `top` is how far above the baseline the bitmap's first row sits.
            left: m.xmin,
            top: -(m.ymin + m.height as i32),
            advance: m.advance_width,
            coverage,
        })
    }

    fn advance(&self, ch: char, px: f32) -> f32 {
        self.font_for(ch).base.metrics(ch, px).advance_width
    }
}

/// A run borrows its font family. Weight never mutates shared font state.
pub(crate) struct RunFont<'a> {
    fallback: &'a dyn GlyphRasterizer,
    web: Option<&'a SystemFont>,
    coords: variable::Coordinates,
    weight: f32,
}

impl RunFont<'_> {
    pub(crate) fn synthetic_bold(&self) -> bool {
        self.weight >= 600. && !self.web.is_some_and(|f| f.font.variable.is_some())
    }

    fn variable_glyph(&self, ch: char) -> Option<(&OutlineFont, u16)> {
        let face = self.web?.font_for(ch);
        Some((face.variable.as_ref()?, face.lookup_glyph_index(ch)))
    }
}

impl GlyphRasterizer for RunFont<'_> {
    fn shape_run(
        &self,
        text: &str,
        px: f32,
        _weight: f32,
        spacing: f32,
        paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
    ) -> Option<f32> {
        self.fallback
            .shape_run(text, px, self.weight, spacing, paint)
    }

    fn advance(&self, ch: char, px: f32) -> f32 {
        if let Some((font, id)) = self.variable_glyph(ch) {
            return font.advance(id, px, self.weight, &self.coords);
        }
        self.fallback.advance(ch, px)
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
        if let Some((font, id)) = self.variable_glyph(ch) {
            return font.rasterize(id, px, self.weight, &self.coords);
        }
        self.fallback.rasterize(ch, px)
    }
}

#[test]
fn font_subsets_constrain_glyph_selection() {
    let Some(font) = SystemFont::load() else {
        return;
    };
    let mut family = font.clone().with_ranges(vec![(0x400, 0x4ff)]);
    assert!(family.matching_face('A').is_none());
    family.add_subset(font.with_ranges(vec![(0, 255)]));
    assert!(family.has_subset(&[(0, 255)]));
    assert!(std::ptr::eq(
        family.matching_face('A').unwrap(),
        &family.subsets[0]
    ));
}
