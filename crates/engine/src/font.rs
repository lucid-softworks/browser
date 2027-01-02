//! Font matching, metrics and rasterization. Keep both font libraries behind
//! the same GlyphRasterizer boundary so layout and painting agree on advances.

mod bundled;
pub(crate) mod emoji;
mod hinted;
mod local;
mod metrics;
pub(crate) mod script;
mod shaping;
mod variable;
use variable::OutlineFont;

use paint::{GlyphBitmap, GlyphRasterizer};

/// Candidate single-file TTFs for the DEFAULT (proportional sans-serif) UA font, tried in order, per
/// OS. The web overwhelmingly uses proportional sans/serif text, so the default must be proportional
/// — a monospace default makes every page (e.g. wikipedia.org) render fixed-width. Prefer modern
/// fonts with a proper UNICODE cmap: legacy fonts (e.g. macOS Monaco/Geneva) carry a Mac-Roman cmap
/// where byte 0xB7 is `∑`, so `·` (U+00B7) and most non-ASCII glyphs map to the WRONG glyph.
/// Named families use the separate installed font index in `local`.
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

fn is_monospace_family(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("monospace") || name.eq_ignore_ascii_case("ui-monospace")
}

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
        "monospace, sans-serif",
        "Not Installed, Monospace, serif",
    ] {
        assert!(fixed_width(Some(family)), "{family}");
    }
    // Other text keeps the proportional default, and a web font listed first still wins.
    for family in [
        None,
        Some("sans-serif"),
        Some("sans-serif, monospace"),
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

/// The shared, lazily-loaded fallback font chain (read once for the whole process). Web-font
/// faces and the system font both consult it for glyphs they lack. Broad faces hold tens of
/// thousands of glyphs, so outlines are decoded per glyph rather than when the chain loads.
fn fallback_fonts() -> &'static [Face] {
    use std::sync::OnceLock;
    static FONTS: OnceLock<Vec<Face>> = OnceLock::new();
    FONTS.get_or_init(|| {
        fallback_paths()
            .into_iter()
            .filter_map(|path| std::fs::read(path).ok())
            .filter_map(Face::on_demand)
            .collect()
    })
}

struct Face {
    sfnt_len: usize,
    base: std::sync::OnceLock<Option<std::sync::Arc<fontdue::Font>>>,
    variable: Option<std::sync::Arc<OutlineFont>>,
    outline: Option<std::sync::Arc<OutlineFont>>,
}

impl Face {
    fn load(bytes: Vec<u8>) -> Option<Self> {
        let base =
            fontdue::Font::from_bytes(bytes.as_slice(), fontdue::FontSettings::default()).ok()?;
        let sfnt_len = bytes.len();
        let outline = OutlineFont::new(bytes).map(std::sync::Arc::new);
        Some(Self {
            sfnt_len,
            outline: outline.clone(),
            base: Some(std::sync::Arc::new(base)).into(),
            variable: outline.filter(|font| font.has_weight_axis()),
        })
    }

    /// Keep the SFNT and read its tables when a glyph is needed.
    fn on_demand(bytes: Vec<u8>) -> Option<Self> {
        let sfnt_len = bytes.len();
        let outline = std::sync::Arc::new(OutlineFont::new(bytes)?);
        Some(Self {
            sfnt_len,
            base: std::sync::OnceLock::new(),
            variable: outline.has_weight_axis().then(|| outline.clone()),
            outline: Some(outline),
        })
    }

    /// The fully parsed face. An on-demand face parses every glyph here, so prefer its outline.
    fn base(&self) -> Option<&std::sync::Arc<fontdue::Font>> {
        self.base
            .get_or_init(|| {
                let bytes = self.outline.as_ref()?.bytes();
                fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
                    .ok()
                    .map(std::sync::Arc::new)
            })
            .as_ref()
    }

    /// The outline of a face whose glyphs have not all been parsed.
    fn unparsed(&self) -> Option<&OutlineFont> {
        self.outline
            .as_deref()
            .filter(|_| self.base.get().is_none())
    }

    /// The unhinted ink box of a glyph. `None` if the face has no such glyph.
    fn glyph_bounds(&self, id: u16, px: f32) -> Option<fontdue::OutlineBounds> {
        if let Some(font) = self.unparsed() {
            return font.glyph_bounds(id, px);
        }
        let font = self.base()?;
        (id < font.glyph_count()).then(|| font.metrics_indexed(id, px).bounds)
    }

    fn advance(&self, id: u16, px: f32) -> f32 {
        match self.unparsed() {
            Some(font) => font.advance(id, px, 400., &Default::default()),
            None => self
                .base()
                .map_or(0., |font| font.metrics_indexed(id, px).advance_width),
        }
    }

    fn scaled_outline(&self, ch: char) -> Option<(&OutlineFont, u16)> {
        let id = self.lookup_glyph_index(ch);
        if id == 0 {
            return OutlineFont::cjk(ch);
        }
        Some((self.variable.as_deref()?, id))
    }

    fn lookup_glyph_index(&self, ch: char) -> u16 {
        match self.unparsed() {
            Some(font) => font.glyph_index(ch),
            None => self.base().map_or(0, |font| font.lookup_glyph_index(ch)),
        }
    }
}

#[test]
fn gpos_pairs_kern_measured_and_painted_text() {
    use layout::TextMeasurer;
    // Inter has GPOS kerning and no `kern` table.
    let font =
        SystemFont::from_bytes(include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec())
            .unwrap();
    let pair = font.kerning('A', 'V', 32.);
    assert!((-6. ..-1.).contains(&pair), "{pair}");
    assert_eq!(font.kerning('A', 'V', 16.), pair / 2.);
    assert_eq!(font.kerning('H', 'H', 32.), 0.);
    let faces = std::collections::HashMap::from([("inter".to_string(), font.clone())]);
    let measurer = crate::traversal::FontMeasurer {
        font: &font,
        faces: &faces,
    };
    let advances = font.advance('A', 32.) + font.advance('V', 32.);
    for family in [None, Some("Inter")] {
        let width = measurer.text_width("AV", 32., 400., family);
        assert!((width - advances - pair).abs() < 0.01, "{family:?} {width}");
        let fonts = Fonts {
            system: &font,
            faces: &faces,
        };
        assert_eq!(fonts.pick(family, 400.).kerning('A', 'V', 32.), pair);
    }
}

#[test]
fn kerned_characters_share_their_boundary() {
    use crate::traversal::{caret_positions, char_index_in_run, TextRun};
    let font =
        SystemFont::from_bytes(include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec())
            .unwrap();
    let faces = std::collections::HashMap::new();
    let fonts = Fonts {
        system: &font,
        faces: &faces,
    };
    let edges = |kerning| {
        let font = fonts.pick(None, 400.).with_kerning(kerning);
        caret_positions(&font, "AV", 32., 0., 0.)
    };
    let (a, v) = (font.advance('A', 32.), font.advance('V', 32.));
    let pair = font.kerning('A', 'V', 32.);
    // `[0, 1)` ends and `[1, 2)` starts at the single middle position.
    let kerned = edges(true);
    assert_eq!(kerned.len(), 3);
    assert!(pair < 0. && (kerned[1] - (a + pair)).abs() < 0.01);
    let measurer = crate::traversal::FontMeasurer {
        font: &font,
        faces: &faces,
    };
    let width = layout::TextMeasurer::text_width(&measurer, "AV", 32., 400., None);
    assert!((kerned[2] - width).abs() < 0.01);
    assert_eq!(edges(false), [0., a, a + v]);

    // Hit testing turns from A to V in the middle of each character as highlighted.
    for kerning in [true, false] {
        let run = TextRun {
            rect: layout::Rect {
                x: 10.,
                ..Default::default()
            },
            text: "AV".into(),
            font_size: 32.,
            letter_spacing: 0.,
            word_spacing: 0.,
            kerning,
            font_family: None,
            font_weight: 400.,
            node: None,
        };
        let edges = edges(kerning);
        for (i, edge) in edges.windows(2).enumerate() {
            let middle = 10. + (edge[0] + edge[1]) / 2.;
            assert_eq!(char_index_in_run(&run, &fonts, middle - 0.1), i);
            assert_eq!(char_index_in_run(&run, &fonts, middle + 0.1), i + 1);
        }
    }
}

#[test]
fn on_demand_faces_match_fully_parsed_faces() {
    let bundled = include_bytes!("../assets/noto-scripts/NotoSansGeorgian-Regular.ttf").to_vec();
    let system = fallback_paths()
        .into_iter()
        .filter(|_| std::env::var_os("CHECK_SYSTEM_FONTS").is_some())
        .filter_map(|path| std::fs::read(path).ok());
    for bytes in std::iter::once(bundled).chain(system) {
        let font = |face| SystemFont {
            font: std::sync::Arc::new(face),
            ranges: vec![],
            subsets: vec![],
            weight_range: (400, 400),
            variants: vec![],
        };
        let parsed = font(Face::load(bytes.clone()).unwrap());
        let lazy = font(Face::on_demand(bytes).unwrap());
        let all = ('\0'..=char::MAX).filter(|&ch| {
            let id = parsed.font.lookup_glyph_index(ch);
            assert_eq!(lazy.font.lookup_glyph_index(ch), id, "{ch:?}");
            id != 0
        });
        for (i, ch) in all.enumerate() {
            assert_eq!(lazy.advance(ch, 15.), parsed.advance(ch, 15.), "{ch:?}");
            if i % 37 == 0 || ch.is_whitespace() {
                let ink = |font: &SystemFont| {
                    font.rasterize(ch, 15.)
                        .map(|g| (g.left, g.top, g.width, g.advance, g.coverage))
                };
                assert_eq!(ink(&lazy), ink(&parsed), "{ch:?}");
            }
        }
        assert!(lazy.font.unparsed().is_some());
        // Canvas text metrics also come from the outline.
        let a = parsed.text_metrics("\u{10d0}\u{10d1}", 32., 400.).unwrap();
        let b = lazy.text_metrics("\u{10d0}\u{10d1}", 32., 400.).unwrap();
        assert_eq!(a.width, b.width);
        assert_eq!(a.ink.is_some(), b.ink.is_some());
        if let (Some(a), Some(b)) = (a.ink, b.ink) {
            let near = |a: f32, b: f32| (a - b).abs() < 1.;
            assert!(near(a.x, b.x) && near(a.y, b.y), "{a:?} {b:?}");
            assert!(near(a.width, b.width) && near(a.height, b.height));
        }
    }
}

#[derive(Clone)]
pub struct SystemFont {
    font: std::sync::Arc<Face>,
    ranges: Vec<(u32, u32)>,
    subsets: Vec<Self>,
    weight_range: (u16, u16),
    variants: Vec<Self>,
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

// A generic family selects the platform font. If no family matches,
// layout uses the fallback em strut even though that same platform font
// supplies the ink. Keep these two metric choices distinct.
#[derive(Clone, Copy)]
enum Family<'a> {
    Face(&'a SystemFont),
    System,
    FixedPitch,
    Unmatched,
}

impl<'a> Family<'a> {
    fn face(self) -> Option<&'a SystemFont> {
        match self {
            Self::Face(face) => Some(face),
            _ => None,
        }
    }
}

impl<'a> Fonts<'a> {
    pub(crate) fn family_face(&self, family: Option<&str>) -> Option<&'a SystemFont> {
        self.family(family).face().map(|f| f.for_weight(400.))
    }

    fn family(&self, family: Option<&str>) -> Family<'a> {
        let Some(family) = family else {
            return Family::Unmatched;
        };
        for fam in family.split(',').map(str::trim) {
            if is_monospace_family(fam) {
                return monospace_font().map_or(Family::FixedPitch, Family::Face);
            }
            if style::is_reserved_font_family_word(fam) {
                return Family::System;
            }
            let name = fam.trim_matches(['"', '\'']).to_ascii_lowercase();
            if let Some(face) = self.faces.get(&name).or_else(|| local::lookup(&name)) {
                return Family::Face(face);
            }
        }
        Family::Unmatched
    }

    pub(crate) fn x_height(
        &self,
        family: Option<&str>,
        weight: f32,
        fallback: &SystemFont,
        px: f32,
    ) -> f32 {
        let font = self
            .family(family)
            .face()
            .map_or(fallback, |face| face.for_weight(weight));
        let height = font.font_for('x').base().map_or(0., |font| {
            let bounds = font.metrics('x', px).bounds;
            bounds.ymin + bounds.height
        });
        if height > 0. {
            height
        } else {
            px * 0.5
        }
    }

    /// Pick the loaded font for a computed `font-family` list: the first comma-separated family that
    /// names a web font, an installed family, or a supported generic.
    pub(crate) fn pick(&self, family: Option<&str>, weight: f32) -> RunFont<'a> {
        let selected = self.family(family);
        let face = selected.face();
        let mut run = self.run_font(selected, weight);
        // A unicode-range restricted face can supply only part of a run.
        // Search the remaining named families before platform fallback.
        if let Some(primary) = face.filter(|f| !f.ranges.is_empty() || !f.subsets.is_empty()) {
            for name in family.unwrap_or_default().split(',').map(str::trim) {
                if style::is_reserved_font_family_word(name) {
                    break;
                }
                if let Some(other) = self
                    .family(Some(name))
                    .face()
                    .filter(|f| !std::ptr::eq(*f, primary))
                {
                    run.alternates.push(other.for_weight(weight));
                }
            }
        }
        run
    }

    fn run_font(&self, selected: Family<'a>, weight: f32) -> RunFont<'a> {
        let web = selected.face().map(|f| f.for_weight(weight));
        let synthesize = matches!(selected, Family::FixedPitch);
        // Some minimal systems supply only a proportional face. Honor the
        // generic monospace request there too, using the zero advance (1ch).
        let fixed_pitch =
            synthesize && self.system.advance('i', 16.) != self.system.advance('W', 16.);
        RunFont {
            matched_family: !matches!(selected, Family::Unmatched),
            widen_bold: weight > 600.
                && web.is_none()
                && !synthesize
                && self.system.advance('i', 16.) != self.system.advance('W', 16.),
            fixed_pitch,
            kerning: true,
            combined: false,
            alternates: Vec::new(),
            fallback: web.map_or(self.system, |face| face as &dyn GlyphRasterizer),
            web,
            coords: Default::default(),
            weight,
        }
    }
}

impl SystemFont {
    pub(crate) fn install_js_font(&self) {
        if let Some(font) = self.font.base() {
            js::set_parsed_font(font.clone());
        }
    }

    /// Position of the alphabetic baseline within an em-sized line.
    /// Share positive or negative extra leading equally between both edges.
    pub(crate) fn em_baseline(&self, px: f32) -> f32 {
        self.font
            .base()
            .and_then(|font| font.horizontal_line_metrics(px))
            // Some faces encode the depth below the baseline as a
            // positive magnitude instead of a negative coordinate.
            .map(|m| (px + m.ascent - m.descent.abs()) * 0.5)
            .filter(|v| v.is_finite())
            .unwrap_or(px * 0.8)
    }

    pub(crate) fn normal_descent(&self, px: f32) -> f32 {
        self.font
            .base()
            .and_then(|font| font.horizontal_line_metrics(px))
            .map(|metrics| (metrics.descent.abs() + metrics.line_gap * 0.5).ceil())
            .filter(|d| d.is_finite() && *d >= 0.)
            .unwrap_or(px * 0.2)
    }

    pub(crate) fn normal_line_height(&self, px: f32) -> f32 {
        // Use the face's ascent, descent and line gap. Keep the previous fallback
        // for fonts without usable horizontal metrics.
        self.font
            .base()
            .and_then(|font| font.horizontal_line_metrics(px))
            // Align the alphabetic baseline and the bottom of the font
            // independently, as in text_baseline during painting.
            .map(|metrics| {
                metrics.ascent.round() + metrics.descent.abs().round() + metrics.line_gap.round()
            })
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
                    weight_range: (400, 400),
                    variants: vec![],
                    font: std::sync::Arc::new(font),
                });
            }
        }
        None
    }

    /// Decode WOFF or WOFF2 before parsing the SFNT. Invalid sources
    /// return None so the caller can try the next candidate.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let bytes = if bytes.starts_with(b"wOF2") {
            crate::woff2::decode(&bytes)?
        } else if bytes.starts_with(b"wOFF") {
            crate::woff::decode(&bytes)?
        } else {
            bytes
        };
        Face::load(bytes).map(|font| Self {
            ranges: vec![],
            subsets: vec![],
            weight_range: (400, 400),
            variants: vec![],
            font: std::sync::Arc::new(font),
        })
    }

    pub(crate) fn variant(&self, range: (u16, u16)) -> Option<&Self> {
        std::iter::once(self)
            .chain(&self.variants)
            .find(|face| face.weight_range == range)
    }

    pub(crate) fn insert_variant(&mut self, face: Self) {
        if self.weight_range == face.weight_range {
            self.add_subset(face);
        } else if let Some(v) = self
            .variants
            .iter_mut()
            .find(|v| v.weight_range == face.weight_range)
        {
            v.add_subset(face);
        } else {
            self.variants.push(face);
        }
    }

    pub(crate) fn with_weight(mut self, range: (u16, u16)) -> Self {
        self.weight_range = range;
        self
    }

    fn for_weight(&self, weight: f32) -> &Self {
        // CSS Fonts: 400..500 searches up to 500, then down, then above
        // 500. Outside that interval prefer the side away from normal.
        let w = weight.round().clamp(1., 1000.) as u16;
        std::iter::once(self)
            .chain(&self.variants)
            .min_by_key(|f| {
                let (lo, hi) = f.weight_range;
                let candidate = w.clamp(lo, hi);
                let rank = if w < 400 {
                    u8::from(candidate > w)
                } else if w > 500 {
                    u8::from(candidate < w)
                } else if candidate > 500 {
                    2
                } else {
                    u8::from(candidate < w)
                };
                (rank, w.abs_diff(candidate))
            })
            .unwrap()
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
    pub(crate) fn has_vertical_form(&self, ch: char) -> bool {
        use swash::text::Codepoint;
        let face = self.font_for(ch);
        let Some(source) = face.outline.as_deref() else {
            return false;
        };
        let id = face.lookup_glyph_index(ch);
        let mut ctx = swash::shape::ShapeContext::new();
        let mut shaper = ctx
            .builder(source.font_ref())
            .script(ch.script())
            .features([("vert", 1u16), ("vrt2", 1u16)])
            .build();
        shaper.add_str(ch.encode_utf8(&mut [0; 4]));
        let mut substituted = false;
        shaper.shape_with(|cluster| substituted |= cluster.glyphs.iter().any(|g| g.id != id));
        substituted
    }

    // A missing no-break space uses the primary face's space glyph.
    // Keep the original code point through line breaking.
    fn space_fallback(&self, ch: char) -> char {
        if ch == '\u{a0}' && self.matching_face(ch).is_none() && self.matching_face(' ').is_some() {
            ' '
        } else {
            ch
        }
    }

    fn font_for(&self, ch: char) -> &Face {
        if let Some(face) = self.matching_face(ch) {
            return &face.font;
        }
        for f in fallback_fonts() {
            if f.lookup_glyph_index(ch) != 0 {
                return f;
            }
        }
        bundled::lookup(ch).unwrap_or(&self.font)
    }
}

/// Grid-fit solid rectangular outlines (e.g. block elements and rules).
/// Fractional bearings otherwise leave a seam when adjoining glyphs
/// tile a line. Preserve the advance and all non-rectangular outlines.
fn grid_fit_rectangle(width: usize, coverage: &mut [u8]) {
    if width < 2 || coverage.len() < width * 3 {
        return;
    }
    let mut rows = coverage.chunks_exact(width);
    let top = rows.next().unwrap();
    let bottom = rows.next_back().unwrap();
    if top.iter().all(|&a| a == top[0])
        && bottom.iter().all(|&a| a == bottom[0])
        && rows.all(|row| row.iter().all(|&a| a == 255))
    {
        for alpha in coverage {
            *alpha = if *alpha >= 128 { 255 } else { 0 };
        }
    }
}

/// Hint an almost flush side bearing to the pen. Quantize the outline
/// edge to eighths of a pixel before deciding whether it extends into the
/// previous cell. Keep true overhangs, including italic strokes, intact.
fn fit_left_bearing(xmin: f32, left: i32, width: usize, coverage: &mut [u8]) {
    if left == -1 && width > 1 && (xmin * 8.).round() == 0. {
        for row in coverage.chunks_exact_mut(width) {
            row[1] = row[1].saturating_add(row[0]);
            row[0] = 0;
        }
    }
}

#[test]
fn side_bearing_hint_preserves_overhangs_and_thin_strokes() {
    let mut edge = [8, 100, 255, 0, 0, 255];
    fit_left_bearing(-0.03125, -1, 3, &mut edge);
    assert_eq!(edge, [0, 108, 255, 0, 0, 255]);
    let mut overhang = [80, 220, 0];
    fit_left_bearing(-0.3125, -1, 3, &mut overhang);
    assert_eq!(overhang, [80, 220, 0]);
}

#[test]
fn rectangular_ink_snaps_to_device_rows_without_changing_curves() {
    let mut rectangle = [204, 204, 255, 255, 51, 51];
    grid_fit_rectangle(2, &mut rectangle);
    assert_eq!(rectangle, [255, 255, 255, 255, 0, 0]);
    let mut diagonal = [204, 121, 255, 255, 51, 51];
    let original = diagonal;
    grid_fit_rectangle(2, &mut diagonal);
    assert_eq!(diagonal, original);
}

impl SystemFont {
    /// Pair kerning at a weight, which selects the instance of a variable face.
    fn kerning_at(&self, left: char, right: char, px: f32, weight: f32) -> f32 {
        let face = self.font_for(left);
        if !std::ptr::eq(face, self.font_for(right)) {
            return 0.;
        }
        // Modern fonts position pairs in GPOS and leave out the older `kern` table. The shaper
        // reads both, and does not need every glyph of an on-demand face.
        if let Some(font) = face.outline.as_deref() {
            return font.pair_kerning(left, right, px, weight);
        }
        face.base()
            .and_then(|font| font.horizontal_kern(left, right, px))
            .unwrap_or(0.)
    }
}

impl GlyphRasterizer for SystemFont {
    fn line_extents(&self, px: f32) -> Option<(f32, f32)> {
        let m = self.font.base()?.horizontal_line_metrics(px)?;
        (m.ascent > 0. && m.descent <= 0.).then_some((m.ascent, -m.descent))
    }

    fn kerning(&self, left: char, right: char, px: f32) -> f32 {
        self.kerning_at(left, right, px, 400.)
    }

    fn shape_run(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        spacing: f32,
        paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
    ) -> Option<f32> {
        shaping::shape(self, text, px, weight, spacing, None, paint)
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
        self.rasterize_offset(ch, px, 0.)
    }

    fn rasterize_bold_offset(&self, ch: char, px: f32, dx: f32) -> Option<GlyphBitmap> {
        let ch = self.space_fallback(ch);
        let face = self.font_for(ch);
        let outline = face.outline.as_deref()?;
        let id = face.lookup_glyph_index(ch);
        let advance = face.advance(id, px);
        hinted::rasterize(outline, id, px, advance, dx, true)
    }

    fn rasterize_offset(&self, ch: char, px: f32, dx: f32) -> Option<GlyphBitmap> {
        let ch = self.space_fallback(ch);
        let face = self.font_for(ch);
        // Variable CFF2 collections can have valid cmap entries but no static outlines.
        if let Some((font, id)) = face.scaled_outline(ch) {
            return font.rasterize(id, px, 400., &Default::default());
        }
        if let Some(outline) = face.outline.as_deref() {
            let id = face.lookup_glyph_index(ch);
            let advance = face.advance(id, px);
            if let Some(bitmap) = hinted::rasterize(outline, id, px, advance, dx, false) {
                return Some(bitmap);
            }
            // Spaces have no ink. Do not parse a whole on-demand face to find that out.
            if face.unparsed().is_some()
                && outline
                    .rasterize(id, px, 400., &Default::default())
                    .is_none()
            {
                return None;
            }
        }
        let (m, mut coverage) = face.base()?.rasterize(ch, px);
        if m.width == 0 || m.height == 0 {
            return None;
        }
        grid_fit_rectangle(m.width, &mut coverage);
        fit_left_bearing(m.bounds.xmin, m.xmin, m.width, &mut coverage);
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
        let ch = self.space_fallback(ch);
        let face = self.font_for(ch);
        if let Some((font, id)) = face.scaled_outline(ch) {
            return font.advance(id, px, 400., &Default::default());
        }
        face.advance(face.lookup_glyph_index(ch), px)
    }
}

/// A run borrows its font family. Weight never mutates shared font state.
pub(crate) struct RunFont<'a> {
    matched_family: bool,
    widen_bold: bool,
    fixed_pitch: bool,
    kerning: bool,
    combined: bool,
    alternates: Vec<&'a SystemFont>,
    fallback: &'a dyn GlyphRasterizer,
    web: Option<&'a SystemFont>,
    coords: variable::Coordinates,
    weight: f32,
}

impl RunFont<'_> {
    // Synthetic cells use integer bitmap bearings. Snap the pitch once
    // so repeated glyphs occupy the same columns in every cell. Retain
    // fractional advances at tiny sizes where rounding would erase them.
    fn synthetic_cell_width(&self, px: f32) -> f32 {
        let width = self.fallback.advance('0', px);
        if width < 1. {
            width
        } else {
            width.round()
        }
    }

    pub(crate) fn with_combination(mut self, combined: bool) -> Self {
        self.combined = combined;
        self
    }

    pub(crate) fn with_kerning(mut self, enabled: bool) -> Self {
        self.kerning = enabled;
        self
    }
    pub(crate) fn web_font(&self) -> Option<&SystemFont> {
        self.web
    }
    pub(crate) fn synthetic_bold(&self) -> bool {
        // The system fallback has a single regular face. Keep semibold at
        // its natural weight, synthesizing only above 600. Web font face
        // selection and its authored weight ranges remain independent.
        (if self.web.is_none() {
            self.weight > 600.
        } else {
            self.weight >= 600.
        }) && !self
            .web
            .is_some_and(|f| f.font.variable.is_some() || f.weight_range.0 >= 600)
    }

    // For proportional system fallback, reserve the synthetic stroke in
    // the advance. Preserve authored font metrics, fixed cells, spaces
    // and zero-width combining marks.
    fn bold_advance(&self, ch: char, advance: f32) -> f32 {
        if self.widen_bold && advance > 0. && !ch.is_whitespace() {
            advance + 1.
        } else {
            advance
        }
    }

    fn alternate(&self, ch: char) -> Option<&SystemFont> {
        if self.alternates.is_empty() || self.web?.matching_face(ch).is_some() {
            return None;
        }
        self.alternates.iter().find_map(|f| f.matching_face(ch))
    }

    /// Normal line-height includes the primary font strut and the
    /// extents of every additional face actually used by this run.
    pub(crate) fn normal_extents(&self, text: &str, px: f32) -> Option<(f32, f32)> {
        let extents = |face: &SystemFont| {
            let height = face.normal_line_height(px);
            let above = face.em_baseline(px) + (height - px) * 0.5;
            (above, height - above)
        };
        let primary = self.web?;
        let mut result = extents(primary);
        if !self.alternates.is_empty() || !primary.subsets.is_empty() {
            for ch in text.chars() {
                if let Some(face) = primary.matching_face(ch).or_else(|| self.alternate(ch)) {
                    let (above, below) = extents(face);
                    result.0 = result.0.max(above);
                    result.1 = result.1.max(below);
                }
            }
        }
        Some(result)
    }

    fn variable_glyph(&self, ch: char) -> Option<(&OutlineFont, u16)> {
        let face = self.alternate(ch).or(self.web)?.font_for(ch);
        face.scaled_outline(ch)
    }
}

/// Area-average source coverage into each narrower pixel cell.
fn compress_bitmap(mut glyph: GlyphBitmap, scale: f32) -> GlyphBitmap {
    let width = (glyph.width as f32 * scale).ceil() as usize;
    let mut coverage = vec![0; width * glyph.height];
    for y in 0..glyph.height {
        for x in 0..width {
            let start = x as f32 / scale;
            let end = (x + 1) as f32 / scale;
            let mut sum = 0.;
            for src in start as usize..(end.ceil() as usize).min(glyph.width) {
                let weight = end.min((src + 1) as f32) - start.max(src as f32);
                sum += weight * f32::from(glyph.coverage[y * glyph.width + src]);
            }
            coverage[y * width + x] = (sum * scale).round() as u8;
        }
    }
    glyph.width = width;
    glyph.left = (glyph.left as f32 * scale).round() as i32;
    glyph.advance *= scale;
    glyph.coverage = coverage;
    glyph
}

#[test]
fn text_combination_preserves_vertical_coverage_and_averages_columns() {
    let glyph = GlyphBitmap {
        left: -2,
        top: -3,
        width: 4,
        height: 2,
        advance: 4.,
        coverage: vec![0, 255, 0, 0, 255, 255, 255, 0],
    };
    let small = compress_bitmap(glyph, 0.5);
    assert_eq!(
        (small.left, small.top, small.width, small.height),
        (-1, -3, 2, 2)
    );
    assert_eq!(small.coverage, [128, 0, 255, 128]);
    assert_eq!(small.advance, 2.);
}

impl GlyphRasterizer for RunFont<'_> {
    fn line_extents(&self, px: f32) -> Option<(f32, f32)> {
        if self.matched_family {
            self.fallback.line_extents(px)
        } else {
            None
        }
    }

    fn kerning(&self, left: char, right: char, px: f32) -> f32 {
        if self.fixed_pitch || !self.kerning {
            return 0.;
        }
        let weight = self.weight;
        match (self.alternate(left), self.alternate(right)) {
            (Some(a), Some(b)) if std::ptr::eq(a, b) => a.kerning_at(left, right, px, weight),
            (None, None) => match self.web {
                Some(web) => web.kerning_at(left, right, px, weight),
                None => self.fallback.kerning(left, right, px),
            },
            _ => 0.,
        }
    }

    fn shape_run(
        &self,
        text: &str,
        px: f32,
        _weight: f32,
        spacing: f32,
        paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
    ) -> Option<f32> {
        if self.combined && px > 0. {
            let natural = text.chars().map(|ch| self.advance(ch, px)).sum::<f32>();
            if natural > px {
                if let Some(face) = self.web {
                    for tag in ["hwid", "twid", "qwid"] {
                        let width =
                            shaping::shape(face, text, px, self.weight, 0., Some(tag), None);
                        if let Some(width) = width.filter(|&w| w > 0. && w <= px + 0.01) {
                            let offset = (px - width) * 0.5;
                            if let Some(draw) = paint {
                                shaping::shape(
                                    face,
                                    text,
                                    px,
                                    self.weight,
                                    0.,
                                    Some(tag),
                                    Some(&mut |x, y, bitmap| draw(x + offset, y, bitmap)),
                                );
                            }
                            return Some(px);
                        }
                    }
                }
                // No narrower form fits. Scale only the horizontal axis,
                // retaining the original baseline and vertical ink extents.
                if let Some(draw) = paint {
                    let scale = px / natural;
                    let mut pen = 0.;
                    for ch in text.chars() {
                        if let Some(glyph) = self.rasterize(ch, px) {
                            // Snap neighboring cells to the same boundary so
                            // fractional compression cannot leave a seam.
                            let left = (pen * scale).round();
                            let right = ((pen + glyph.advance) * scale).round();
                            if right > left && glyph.advance > 0. {
                                let ratio = (right - left) / glyph.advance;
                                draw(left, 0., compress_bitmap(glyph, ratio));
                            }
                        }
                        pen += self.advance(ch, px);
                    }
                }
                return Some(px);
            }
        }
        if !self.alternates.is_empty() && !text.is_ascii() {
            if let Some(face) = text.chars().find_map(|ch| self.alternate(ch)) {
                if !text.chars().all(|ch| face.matching_face(ch).is_some()) {
                    return None;
                }
                return face.shape_run(text, px, self.weight, spacing, paint);
            }
        }
        self.fallback
            .shape_run(text, px, self.weight, spacing, paint)
    }

    fn advance(&self, ch: char, px: f32) -> f32 {
        if let Some((font, id)) = self.variable_glyph(ch) {
            return font.advance(id, px, self.weight, &self.coords);
        }
        if let Some(face) = self.alternate(ch) {
            return face.advance(ch, px);
        }
        let advance = self.fallback.advance(ch, px);
        if self.fixed_pitch && advance > 0. {
            self.synthetic_cell_width(px)
        } else {
            self.bold_advance(ch, advance)
        }
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
        self.rasterize_offset(ch, px, 0.)
    }

    fn rasterize_bold_offset(&self, ch: char, px: f32, dx: f32) -> Option<GlyphBitmap> {
        if self.fixed_pitch || self.variable_glyph(ch).is_some() {
            return None;
        }
        if let Some(face) = self.alternate(ch) {
            return face.rasterize_bold_offset(ch, px, dx);
        }
        let mut glyph = self.fallback.rasterize_bold_offset(ch, px, dx)?;
        glyph.advance = self.bold_advance(ch, glyph.advance);
        Some(glyph)
    }

    fn rasterize_offset(&self, ch: char, px: f32, dx: f32) -> Option<GlyphBitmap> {
        if let Some((font, id)) = self.variable_glyph(ch) {
            return font.rasterize(id, px, self.weight, &self.coords);
        }
        if let Some(face) = self.alternate(ch) {
            return face.rasterize_offset(ch, px, dx);
        }
        let mut glyph = self.fallback.rasterize_offset(ch, px, dx)?;
        if self.fixed_pitch && glyph.advance > 0. {
            let cell = self.synthetic_cell_width(px);
            glyph.left += ((cell - glyph.advance) / 2.).round() as i32;
            glyph.advance = cell;
        } else {
            glyph.advance = self.bold_advance(ch, glyph.advance);
        }
        Some(glyph)
    }
}

#[test]
fn monospace_fallback_uses_the_same_cell_for_measurement_and_paint() {
    struct Proportional;
    impl GlyphRasterizer for Proportional {
        fn line_extents(&self, _: f32) -> Option<(f32, f32)> {
            Some((15., 4.))
        }
        fn kerning(&self, _: char, _: char, _: f32) -> f32 {
            -2.
        }
        fn advance(&self, c: char, _: f32) -> f32 {
            match c {
                'i' => 4.,
                'W' => 14.,
                '0' => 10.25,
                _ => 10.,
            }
        }
        fn rasterize(&self, c: char, px: f32) -> Option<GlyphBitmap> {
            Some(GlyphBitmap {
                width: 1,
                height: 1,
                left: 0,
                top: 0,
                advance: self.advance(c, px),
                coverage: vec![255],
            })
        }
    }
    let fonts = Fonts {
        system: &Proportional,
        faces: &Default::default(),
    };
    assert!(!fonts.pick(Some("sans-serif"), 600.).synthetic_bold());
    assert!(fonts.pick(Some("sans-serif"), 601.).synthetic_bold());
    assert_eq!(fonts.pick(Some("sans-serif"), 600.).advance('i', 16.), 4.);
    assert_eq!(fonts.pick(Some("sans-serif"), 601.).advance('i', 16.), 5.);
    assert_eq!(fonts.pick(None, 400.).line_extents(16.), None);
    assert_eq!(
        fonts
            .pick(Some("missing-face-for-test"), 400.)
            .line_extents(16.),
        None
    );
    let mono = fonts.run_font(Family::FixedPitch, 400.);
    let proportional = fonts.pick(Some("sans-serif, monospace"), 400.);
    assert_eq!(proportional.line_extents(16.), Some((15., 4.)));
    assert_eq!(proportional.advance('i', 16.), 4.);
    assert_eq!(proportional.kerning('A', 'V', 16.), -2.);
    assert_eq!(
        fonts
            .pick(None, 400.)
            .with_kerning(false)
            .kerning('A', 'V', 16.),
        0.
    );
    assert_eq!(proportional.rasterize('W', 16.).unwrap().advance, 14.);
    let fixed = fonts.pick(Some("Missing, monospace, sans-serif"), 400.);
    assert_eq!(fixed.advance('i', 16.), fixed.advance('W', 16.));
    for c in ['i', 'W', '…', ' '] {
        assert_eq!(mono.advance(c, 16.), 10.);
        assert_eq!(mono.rasterize(c, 16.).unwrap().advance, 10.);
    }
    assert_eq!(fonts.pick(None, 400.).advance('i', 16.), 4.);
    assert_eq!(fonts.pick(Some("sans-serif"), 400.).advance('W', 16.), 14.);
}

#[test]
fn static_weights_keep_independent_subsets_and_css_fallback_order() {
    let Some(font) = SystemFont::load() else {
        return;
    };
    let mut family = font.clone().with_weight((100, 100));
    for w in [300, 500, 700] {
        family.insert_variant(font.clone().with_weight((w, w)));
    }
    family.insert_variant(font.with_weight((700, 700)).with_ranges(vec![(32, 127)]));
    assert_eq!(family.for_weight(400.).weight_range, (500, 500));
    assert_eq!(family.for_weight(350.).weight_range, (300, 300));
    assert_eq!(family.for_weight(600.).weight_range, (700, 700));
    assert!(family.for_weight(700.).has_subset(&[(32, 127)]));
    assert!(!family.for_weight(300.).has_subset(&[(32, 127)]));
}

#[test]
fn family_list_uses_the_next_named_face_outside_a_unicode_range() {
    let Some(system) = SystemFont::load() else {
        return;
    };
    let faces = std::collections::HashMap::from([
        (
            "first".to_string(),
            system.clone().with_ranges(vec![(65, 65)]),
        ),
        (
            "second".to_string(),
            system.clone().with_ranges(vec![(66, 66)]),
        ),
    ]);
    let fonts = Fonts {
        system: &system,
        faces: &faces,
    };
    let run = fonts.pick(Some("first, second, serif"), 400.);
    assert!(run.alternate('A').is_none());
    assert!(std::ptr::eq(run.alternate('B').unwrap(), &faces["second"]));
    assert!(run.alternate('C').is_none());
    assert_eq!(run.kerning('A', 'B', 16.), 0.);
    let (above, below) = run.normal_extents("AB", 16.).unwrap();
    assert_eq!(above + below, system.normal_line_height(16.));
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

/// Keep decoded faces local to this engine. Fetch and compare the actual body
/// every time so revalidation, changed resources and URL permissions still apply.
/// Store faces before attaching the page's unicode ranges and weight descriptors.
#[derive(Default)]
pub(crate) struct WebFontCache {
    // The initial layout and post-script layout share one set of failed requests.
    pub(crate) failed_urls: std::collections::HashSet<String>,
    entries: Vec<(Vec<u8>, SystemFont, u8)>,
}

// Decoders may finish out of order. Only the layout thread updates cache
// ages and decides which faces to retain, in stylesheet order.
pub(crate) struct PreparedFont {
    bytes: Vec<u8>,
    face: Option<SystemFont>,
}

impl WebFontCache {
    const BUDGET: usize = 4 * 1024 * 1024;

    pub(crate) fn prepare(&self, bytes: Vec<u8>) -> PreparedFont {
        if bytes.len() > Self::BUDGET {
            return PreparedFont {
                bytes: Vec::new(),
                face: SystemFont::from_bytes(bytes),
            };
        }
        let face = self
            .entries
            .iter()
            .find(|(body, _, _)| *body == bytes)
            .map(|(_, face, _)| face.clone())
            .or_else(|| SystemFont::from_bytes(bytes.clone()));
        PreparedFont { bytes, face }
    }

    pub(crate) fn begin_navigation(&mut self) {
        self.failed_urls.clear();
        // Keep faces across one intervening page for Back navigation.
        // Reclaim older faces first when the shared byte budget fills.
        self.entries.retain_mut(|(_, _, age)| {
            *age += 1;
            *age <= 2
        });
        self.entries.sort_by_key(|(_, _, age)| *age);
    }

    pub(crate) fn decode(&mut self, bytes: Vec<u8>) -> Option<SystemFont> {
        self.commit(self.prepare(bytes))
    }

    pub(crate) fn commit(&mut self, prepared: PreparedFont) -> Option<SystemFont> {
        let PreparedFont { bytes, face } = prepared;
        let face = face?;
        if bytes.is_empty() {
            return Some(face);
        }
        // Another URL in the same batch may have supplied identical bytes.
        // Share the previous 8 × 512 KiB input allowance across subsets.
        // Charge decoded data too, with a floor for per-face overhead. This
        // bounds retention, never the size or number of fonts a page can use.
        let cost = |len: usize, face: &SystemFont| (len + face.font.sfnt_len).max(32 * 1024);
        if let Some((_, face, age)) = self.entries.iter_mut().find(|(body, _, _)| *body == bytes) {
            *age = 0;
            return Some(face.clone());
        }
        let mut remaining = Self::BUDGET;
        for (body, cached, age) in &self.entries {
            if *age == 0 {
                remaining -= cost(body.len(), cached);
            }
        }
        let Some(mut spare) = remaining.checked_sub(cost(bytes.len(), &face)) else {
            return Some(face);
        };
        self.entries.retain(|(body, cached, age)| {
            if *age == 0 {
                return true;
            }
            if let Some(left) = spare.checked_sub(cost(body.len(), cached)) {
                spare = left;
                true
            } else {
                false
            }
        });
        self.entries.push((bytes, face.clone(), 0));
        Some(face)
    }
}

#[test]
fn concurrently_prepared_fonts_share_cache_entries_in_commit_order() {
    let bytes = include_bytes!("../../desktop/assets/Inter-Regular.ttf");
    let mut cache = WebFontCache::default();
    let first = cache.prepare(bytes.to_vec());
    let second = cache.prepare(bytes.to_vec());
    let a = cache.commit(second).unwrap();
    let b = cache.commit(first).unwrap();
    assert!(std::sync::Arc::ptr_eq(&a.font, &b.font));
    assert_eq!(cache.entries.len(), 1);
    cache.begin_navigation();
    let hit = cache.prepare(bytes.to_vec());
    assert_eq!(cache.entries[0].2, 1);
    assert!(std::sync::Arc::ptr_eq(
        &a.font,
        &cache.commit(hit).unwrap().font
    ));
    assert_eq!(cache.entries[0].2, 0);
}

#[test]
fn web_font_cache_accounts_for_decoded_data_and_reclaims_stale_faces() {
    let bytes = include_bytes!("../../desktop/assets/Inter-Regular.ttf");
    let mut cache = WebFontCache::default();
    let mut last = None;
    for i in 0..6 {
        let mut body = bytes.to_vec();
        body.push(i);
        last = Some(cache.decode(body).unwrap());
    }
    // Five copies of the 402 KiB SFNT and their inputs fit. The sixth
    // still decodes, but cannot evict a face used during this navigation.
    assert_eq!(cache.entries.len(), 5);
    let mut body = bytes.to_vec();
    body.push(5);
    cache.begin_navigation();
    let next = cache.decode(body.clone()).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&last.unwrap().font, &next.font));
    assert_eq!(cache.entries.len(), 5);
    assert!(std::sync::Arc::ptr_eq(
        &next.font,
        &cache.decode(body).unwrap().font
    ));
}

#[test]
fn web_font_reuse_requires_identical_bytes_and_recent_use() {
    let bytes = include_bytes!("../../desktop/assets/Inter-Regular.ttf");
    let mut cache = WebFontCache::default();
    let first = cache
        .decode(bytes.to_vec())
        .unwrap()
        .with_weight((700, 700));
    cache.begin_navigation();
    assert!(cache.decode(vec![0; bytes.len()]).is_none());
    let next = cache.decode(bytes.to_vec()).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first.font, &next.font));
    assert_eq!(next.weight_range, (400, 400));
    cache.begin_navigation();
    cache.begin_navigation();
    let back = cache.decode(bytes.to_vec()).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first.font, &back.font));
    for _ in 0..3 {
        cache.begin_navigation();
    }
    assert!(cache.entries.is_empty());
}

#[test]
fn bundled_cjk_covers_localized_navigation_without_system_fonts() {
    let mut previous = None;
    for ch in "日本語ホームページ简体中文首页한국어".chars() {
        let (font, id) = OutlineFont::cjk(ch).unwrap();
        let coords = Default::default();
        let glyph = font.rasterize(id, 20., 400., &coords).unwrap();
        assert!(glyph.coverage.iter().any(|&a| a > 0));
        assert_ne!(previous.as_ref(), Some(&glyph.coverage));
        assert_eq!(font.advance(id, 20., 400., &coords), glyph.advance);
        previous = Some(glyph.coverage);
    }
    assert!(OutlineFont::cjk('A').is_none());
    assert!(OutlineFont::cjk('🌈').is_none());
}
