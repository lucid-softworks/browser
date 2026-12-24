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
/// (A future upgrade is `font-kit` for true system font enumeration + per-`font-family` serif
/// selection; this fixed list is dependency-free.)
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
    // Proportional faces first: Debian/Ubuntu layout, then Fedora/Arch (/usr/share/fonts/{TTF,...}).
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    // Monospace — only if no proportional face is available.
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
];

#[cfg(target_os = "windows")]
const FONT_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\segoeui.ttf", // Segoe UI
    r"C:\Windows\Fonts\arial.ttf",
    r"C:\Windows\Fonts\arialuni.ttf", // Arial Unicode MS (broad coverage, if installed)
    r"C:\Windows\Fonts\tahoma.ttf",
    r"C:\Windows\Fonts\consola.ttf", // Consolas (monospace) — only if no proportional face is available
    r"C:\Windows\Fonts\lucon.ttf",   // Lucida Console
];

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const FONT_CANDIDATES: &[&str] = &[];

/// The same for the generic family `monospace`, which `<code>` and `<pre>` use by default. The
/// default font is proportional, so it can't stand in for it.
#[cfg(target_os = "macos")]
const MONOSPACE_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Supplemental/Courier New.ttf",
    "/System/Library/Fonts/SFNSMono.ttf",
];

#[cfg(target_os = "linux")]
const MONOSPACE_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
];

#[cfg(target_os = "windows")]
const MONOSPACE_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\consola.ttf", // Consolas
    r"C:\Windows\Fonts\cour.ttf",    // Courier New
    r"C:\Windows\Fonts\lucon.ttf",   // Lucida Console
];

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const MONOSPACE_CANDIDATES: &[&str] = &[];

/// The system's monospace face, read when a page first asks for one.
fn monospace_font() -> Option<&'static SystemFont> {
    use std::sync::OnceLock;
    static FONT: OnceLock<Option<SystemFont>> = OnceLock::new();
    FONT.get_or_init(|| SystemFont::load_first(MONOSPACE_CANDIDATES))
        .as_ref()
}

#[test]
fn default_font_prefers_proportional_faces() {
    // The first readable candidate becomes every page's default font, so a monospace face listed
    // before a proportional one renders ordinary pages fixed-width.
    let is_monospace = |path: &&&str| {
        let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let file = file.to_ascii_lowercase();
        file.contains("mono") || file.starts_with("consola") || file.starts_with("lucon")
    };
    let late = FONT_CANDIDATES
        .iter()
        .skip_while(|path| !is_monospace(path))
        .find(|path| !is_monospace(path));
    assert!(
        late.is_none(),
        "proportional {late:?} is listed after a monospace face"
    );
}

#[test]
fn monospace_has_a_face_of_its_own() {
    let (Some(system), Some(mono)) = (SystemFont::load(), monospace_font()) else {
        return;
    };
    if system.advance('i', 16.) == system.advance('W', 16.) {
        return; // Only monospace fonts are installed here.
    }
    let web = std::collections::HashMap::from([("brand".to_string(), system.clone())]);
    let fonts = Fonts {
        system: &system,
        faces: &web,
    };
    // Layout and painting have to agree: the measured run, then the font it is painted with.
    let measurer = crate::traversal::FontMeasurer {
        font: &system,
        faces: &web,
    };
    let fixed_width = |family| {
        use layout::TextMeasurer;
        let measured = |text| measurer.text_width(text, 16., 400., family);
        let run = fonts.pick(family, 400.);
        let painted = run.advance('i', 16.) == run.advance('W', 16.);
        assert_eq!(measured("iiii") == measured("WWWW"), painted, "{family:?}");
        painted
    };
    assert!(mono.advance('i', 16.) == mono.advance('W', 16.));
    for family in [
        "monospace",
        "ui-monospace",
        "Not Installed, Monospace, serif",
    ] {
        assert!(fixed_width(Some(family)), "{family}");
    }
    // Other text keeps the proportional default, and a web font listed first still wins.
    for family in [
        None,
        Some("sans-serif"),
        Some("\"monospace\""),
        Some("Brand, monospace"),
    ] {
        assert!(!fixed_width(family), "{family:?}");
    }
}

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
    "truetype/noto/NotoSans-Regular.ttf",
    "noto/NotoSans-Regular.ttf",
    "opentype/noto/NotoSansCJK-Regular.ttc",
    "truetype/noto/NotoSansCJK-Regular.ttc",
    "opentype/noto-cjk/NotoSansCJK-VF.otf.ttc",
    "noto-cjk/NotoSansCJK-Regular.ttc",
    "NotoSansCJK-Regular.ttc",
    "NotoSansCJK-VF.otf.ttc",
    "truetype/dejavu/DejaVuSans.ttf",
    "TTF/DejaVuSans.ttf",
];

#[cfg(target_os = "linux")]
fn fallback_paths() -> Vec<std::path::PathBuf> {
    use std::{env, path::PathBuf};
    let home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
    let dirs = env::var_os("XDG_DATA_DIRS").unwrap_or_default();
    linux_fallback_paths(home.into_iter().chain(env::split_paths(&dirs)).chain([
        PathBuf::from("/usr/local/share"),
        PathBuf::from("/usr/share"),
    ]))
}

#[cfg(target_os = "linux")]
fn linux_fallback_paths(
    roots: impl Iterator<Item = std::path::PathBuf>,
) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    for root in roots.filter(|p| p.is_absolute()) {
        for name in FALLBACK_CANDIDATES {
            let path = root.join("fonts").join(name);
            if let Ok(path) = path.canonicalize() {
                if path.is_file() && !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

#[cfg(not(target_os = "linux"))]
fn fallback_paths() -> Vec<std::path::PathBuf> {
    FALLBACK_CANDIDATES
        .iter()
        .map(std::path::PathBuf::from)
        .collect()
}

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
        fallback_paths()
            .into_iter()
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
    /// The first family of a computed `font-family` list that has a face of its own: a loaded
    /// `@font-face` web font, or the generic `monospace`. A quoted "monospace" is an ordinary name.
    pub(crate) fn family_face(&self, family: Option<&str>) -> Option<&'a SystemFont> {
        family?.split(',').find_map(|fam| {
            let name = fam.trim().to_ascii_lowercase();
            if matches!(name.as_str(), "monospace" | "ui-monospace") {
                return monospace_font();
            }
            self.faces.get(name.trim_matches(['"', '\'']))
        })
    }

    /// Pick the font for a computed `font-family` list: its [`family_face`](Fonts::family_face),
    /// else the system font.
    pub(crate) fn pick(&self, family: Option<&str>, weight: f32) -> RunFont<'a> {
        let face = self.family_face(family);
        RunFont {
            fallback: face.map_or(self.system, |face| face as &dyn GlyphRasterizer),
            face,
            coords: Default::default(),
            weight,
        }
    }
}

impl SystemFont {
    pub(crate) fn normal_line_height(&self, px: f32) -> f32 {
        // Use the face's ascent, descent and line gap. Keep the previous fallback
        // for fonts without usable horizontal metrics.
        self.font
            .base
            .horizontal_line_metrics(px)
            .map(|metrics| metrics.new_line_size)
            .filter(|height| height.is_finite() && *height > 0.)
            .map(|height| height.round().max(1.))
            .unwrap_or(px * 1.3)
    }

    /// Load the first available system font. Returns `None` if none could be read/parsed.
    pub fn load() -> Option<Self> {
        Self::load_first(FONT_CANDIDATES)
    }

    fn load_first(paths: &[&str]) -> Option<Self> {
        for path in paths {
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
    fn kerning(&self, left: char, right: char, px: f32) -> f32 {
        let face = self.font_for(left);
        if face.variable.is_some() || !std::ptr::eq(face, self.font_for(right)) {
            return 0.;
        }
        face.base.horizontal_kern(left, right, px).unwrap_or(0.)
    }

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
        let face = self.font_for(ch);
        // Variable CFF2 collections can have valid cmap entries but no static outlines.
        if let Some(font) = &face.variable {
            return font.rasterize(face.lookup_glyph_index(ch), px, 400., &Default::default());
        }
        let (m, coverage) = face.base.rasterize(ch, px);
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
        let face = self.font_for(ch);
        if let Some(font) = &face.variable {
            return font.advance(face.lookup_glyph_index(ch), px, 400., &Default::default());
        }
        face.base.metrics(ch, px).advance_width
    }
}

/// A run borrows its font family. Weight never mutates shared font state.
pub(crate) struct RunFont<'a> {
    fallback: &'a dyn GlyphRasterizer,
    face: Option<&'a SystemFont>,
    coords: variable::Coordinates,
    weight: f32,
}

impl RunFont<'_> {
    pub(crate) fn synthetic_bold(&self) -> bool {
        self.weight >= 600. && !self.face.is_some_and(|f| f.font.variable.is_some())
    }

    fn variable_glyph(&self, ch: char) -> Option<(&OutlineFont, u16)> {
        let face = self.face?.font_for(ch);
        Some((face.variable.as_ref()?, face.lookup_glyph_index(ch)))
    }
}

impl GlyphRasterizer for RunFont<'_> {
    fn kerning(&self, left: char, right: char, px: f32) -> f32 {
        self.fallback.kerning(left, right, px)
    }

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

#[cfg(target_os = "linux")]
#[test]
fn fallback_search_preserves_data_directory_order_and_deduplicates_files() {
    let root = std::env::temp_dir().join(format!("browser-fallback-{}", std::process::id()));
    let user = root.join("user");
    let system = root.join("system");
    let first = user.join("fonts/NotoSansCJK-Regular.ttc");
    let second = system.join("fonts/opentype/noto-cjk/NotoSansCJK-VF.otf.ttc");
    for file in [&first, &second] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, []).unwrap();
    }
    let paths = linux_fallback_paths([user.clone(), system, user].into_iter());
    assert_eq!(
        paths,
        [
            first.canonicalize().unwrap(),
            second.canonicalize().unwrap()
        ]
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn noto_cjk_collection_supplies_distinct_measurable_glyphs() {
    // Distribution fonts are optional. Exercise the real CFF2 collection when installed.
    let installed = std::env::var_os("XDG_DATA_DIRS").is_some_and(|dirs| {
        std::env::split_paths(&dirs).any(|dir| {
            dir.join("fonts/opentype/noto-cjk/NotoSansCJK-VF.otf.ttc")
                .is_file()
        })
    });
    if !installed {
        return;
    }
    let font =
        SystemFont::from_bytes(include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec())
            .unwrap();
    let first = font.rasterize('文', 20.).unwrap();
    let second = font.rasterize('档', 20.).unwrap();
    assert_ne!(first.coverage, second.coverage);
    assert!(first.coverage.iter().any(|&alpha| alpha > 0));
    assert_eq!(first.advance, font.advance('文', 20.));
    assert_eq!(first.advance, 20.);
}
