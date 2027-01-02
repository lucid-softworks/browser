//! Synchronous, in-Session layout for geometry reads after a script DOM mutation.
//!
//! The engine lays out on its own thread and is BLOCKED while page JS runs, so an element a script
//! just created/mutated has no engine-pushed rect until the next render — `getBoundingClientRect`,
//! `getClientRects`, `offset*`, and `elementsFromPoint` would all read 0. That breaks anything that
//! measures freshly-mutated DOM, notably `test_driver.bless` (it appends a button and clicks it in
//! the same task — the click is "intercepted" because the button has no box).
//!
//! We already run the CSS cascade in-Session for `getComputedStyle` (same blocked-engine reason);
//! this does the same for LAYOUT. When the DOM version has advanced past the rects we last computed,
//! a geometry read recomputes the box tree here (cascade → `layout::layout_document`) using the same
//! system fonts the engine paints with, and refreshes `layout_rects`. When nothing changed since the
//! engine's last push, the engine's (authoritative) rects are served unchanged — no regression.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::HostState;

// Mirror the engine's font candidate lists so in-Session measurement matches the painter's metrics.
#[cfg(target_os = "macos")]
const FONT_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/System/Library/Fonts/SFNS.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/System/Library/Fonts/Geneva.ttf",
    "/System/Library/Fonts/SFNSMono.ttf",
];
#[cfg(target_os = "linux")]
const FONT_CANDIDATES: &[&str] = &[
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
    r"C:\Windows\Fonts\consola.ttf",
    r"C:\Windows\Fonts\lucon.ttf",
    r"C:\Windows\Fonts\segoeui.ttf",
    r"C:\Windows\Fonts\arial.ttf",
    r"C:\Windows\Fonts\arialuni.ttf",
    r"C:\Windows\Fonts\tahoma.ttf",
];
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const FONT_CANDIDATES: &[&str] = &[];

#[cfg(target_os = "macos")]
const FALLBACK_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/Apple Symbols.ttf",
];
#[cfg(target_os = "linux")]
const FALLBACK_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
];
#[cfg(target_os = "windows")]
const FALLBACK_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\arialuni.ttf",
    r"C:\Windows\Fonts\msyh.ttc",
    r"C:\Windows\Fonts\seguisym.ttf",
];
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const FALLBACK_CANDIDATES: &[&str] = &[];

/// A `TextMeasurer` over the system font + a broad-coverage fallback chain. Mirrors the engine's
/// `FontMeasurer` (advance-sum + ~1px/glyph faux-bold, 1.3× line height) so geometry agrees.
struct Measurer<'a> {
    primary: Option<Arc<fontdue::Font>>,
    fonts: &'a FontCache,
}

/// Single-line editors have anonymous value text, so its inline overflow
/// is absent from the DOM descendant rectangles used by CSSOM View.
pub(crate) fn editor_advance(cs: &style::ComputedStyle, text: &str) -> f32 {
    let fallback = Measurer {
        primary: crate::host_context::font(),
        fonts: font_cache(),
    };
    let page = crate::host_context::page_measurer();
    let font = page
        .as_deref()
        .map_or(&fallback as &dyn layout::TextMeasurer, |m| m);
    font.text_width(
        text,
        cs.font_size,
        cs.font_weight,
        cs.font_family.as_deref(),
    ) + cs.letter_spacing * text.chars().count() as f32
}

struct FontSlot {
    path: &'static str,
    font: OnceLock<Option<fontdue::Font>>,
}

/// Immutable font data is shared between JS workers. Resolve it only when a glyph needs it:
/// parsing macOS's large CJK fallback fonts for every layout used to consume the JS deadline
/// even for empty documents and ASCII text rendered with an already supplied host font.
struct FontCache {
    primary_candidates: &'static [&'static str],
    primary: OnceLock<Option<Arc<fontdue::Font>>>,
    fallback: Vec<FontSlot>,
}

impl FontCache {
    fn new(primary_candidates: &'static [&'static str], fallback: &'static [&'static str]) -> Self {
        Self {
            primary_candidates,
            primary: OnceLock::new(),
            fallback: fallback
                .iter()
                .map(|path| FontSlot {
                    path,
                    font: OnceLock::new(),
                })
                .collect(),
        }
    }

    fn primary(&self) -> Option<&fontdue::Font> {
        self.primary
            .get_or_init(|| {
                self.primary_candidates
                    .iter()
                    .find_map(|path| load_font(path))
                    .map(Arc::new)
            })
            .as_deref()
    }
}

fn load_font(path: &str) -> Option<fontdue::Font> {
    let bytes = std::fs::read(path).ok()?;
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
}

impl Measurer<'_> {
    fn advance(&self, ch: char, px: f32) -> f32 {
        let Some(primary) = self.primary.as_deref().or_else(|| self.fonts.primary()) else {
            // No usable system font: approximate so layout is still non-degenerate.
            return px * 0.5;
        };
        if primary.lookup_glyph_index(ch) != 0 {
            return primary.metrics(ch, px).advance_width;
        }
        for slot in &self.fonts.fallback {
            let Some(fb) = slot.font.get_or_init(|| load_font(slot.path)) else {
                continue;
            };
            if fb.lookup_glyph_index(ch) != 0 {
                return fb.metrics(ch, px).advance_width;
            }
        }
        primary.metrics(ch, px).advance_width
    }
}

impl layout::TextMeasurer for Measurer<'_> {
    fn text_width(&self, text: &str, px: f32, weight: f32, _family: Option<&str>) -> f32 {
        let mut w: f32 = text.chars().map(|c| self.advance(c, px)).sum();
        if weight >= 600. {
            w += text.chars().count() as f32;
        }
        w
    }
    fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
        px * 1.3
    }
}

fn font_cache() -> &'static FontCache {
    static FONTS: OnceLock<FontCache> = OnceLock::new();
    FONTS.get_or_init(|| FontCache::new(FONT_CANDIDATES, FALLBACK_CANDIDATES))
}

pub(crate) fn measure(
    state: &HostState,
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    vw: f64,
    vh: f64,
    branch: Option<dom::NodeId>,
) -> layout::LayoutBox {
    let intrinsics: HashMap<dom::NodeId, (f32, f32)> = state
        .image_natural
        .borrow()
        .iter()
        .map(|(&k, &v)| (dom::NodeId(k), v))
        .collect();
    // Read the active engine's font for each layout instead of retaining another engine's
    // override in thread-local state. A supplied font bypasses system-primary discovery.
    let measurer = Measurer {
        primary: crate::host_context::font(),
        fonts: font_cache(),
    };
    let page = crate::host_context::page_measurer();
    let font = page
        .as_deref()
        .map_or(&measurer as &dyn layout::TextMeasurer, |m| m);
    let images = layout::ImageMetrics {
        generated: &state.generated_sizes.borrow(),
        sizes: &intrinsics,
        vector_sizes: &state.vector_sizes.borrow(),
    };
    if let Some(block) = branch {
        layout::measure_block_branch(doc, styles, (vw as f32, vh as f32), font, images, block)
    } else {
        layout::layout_document_with_images(doc, styles, vw as f32, vh as f32, font, images, None)
    }
}

/// A script resizing flex items may read each height before resizing the next.
/// Keep the entire flex formatting context (including unmodified siblings).
/// Only omit branches outside a fixed-width block in normal block flow.
fn flex_measurement_root(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    id: dom::NodeId,
) -> Option<dom::NodeId> {
    let path = style::cascade_ancestors(doc, sheets, id)?;
    let item = path.get(&id)?;
    let mut node = doc.get(id).parent?;
    if item.width.is_none() || path.get(&node)?.display != style::Display::Flex {
        return None;
    }
    while node != doc.root() {
        let cs = path.get(&node)?;
        let parent = doc.get(node).parent?;
        if cs.display == style::Display::Block
            && cs.width.is_some()
            && cs.width_pct.is_none()
            && cs.height_pct.is_none()
            && cs.min_height.is_none()
            && cs.max_height.is_none()
            && cs.writing_mode == style::WritingMode::HorizontalTb
            && cs.min_width.is_none()
            && cs.max_width.is_none()
            && cs.padding_pct.left == 0.
            && cs.padding_pct.right == 0.
            && cs.float == style::Float::None
            && matches!(
                cs.position,
                style::Position::Static | style::Position::Relative
            )
            && path.get(&parent)?.display == style::Display::Block
        {
            // Siblings can move this block, but must not influence its size.
            let mut ancestor = parent;
            while ancestor != doc.root() {
                let outer = path.get(&ancestor)?;
                if outer.display != style::Display::Block
                    && !(outer.display == style::Display::Flex
                        && outer.flex_direction == style::FlexDirection::Column
                        && outer.height.is_none()
                        && outer.height_pct.is_none())
                    || outer.display_none
                    || outer.transform.is_some()
                    || outer.column_count.is_some()
                    || outer.writing_mode != style::WritingMode::HorizontalTb
                {
                    return None;
                }
                ancestor = doc.get(ancestor).parent?;
            }
            return Some(node);
        }
        node = parent;
    }
    None
}

/// Measure eligible flex items and hidden probes without publishing partial
/// geometry as a document snapshot. All other reads use full layout.
pub(super) fn isolated_size(state: &HostState, id: dom::NodeId) -> Option<(f32, f32)> {
    crate::sync_style_context(state);
    if state.dom_version.get() == state.rects_dom_version.get() {
        return None;
    }
    let doc = state.doc.borrow();
    if doc.len() < 1024 {
        return None;
    }
    if matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.attrs.get("style").is_some_and(|s| s.contains("width")))
    {
        let sheets = state.author_sheets(&doc);
        if let Some(root) = flex_measurement_root(&doc, &sheets, id) {
            let styles = style::cascade_branch(&doc, &sheets, root)?;
            let (vw, vh, _) = crate::device_metrics();
            let tree = measure(state, &doc, &styles, vw, vh, Some(root));
            let rects = layout::client_rects(&tree, &doc, &styles, 1.);
            return rects.bounds.get(&id.0).map(|r| (r.width, r.height));
        }
    }
    let mut root = id;
    let mut remaining = doc.len();
    let body = loop {
        remaining = remaining.checked_sub(1)?;
        let parent = doc.get(root).parent?;
        if matches!(&doc.get(parent).data,dom::NodeData::Element(e) if e.tag=="body") {
            break parent;
        }
        root = parent;
    };
    if !matches!(&doc.get(root).data,dom::NodeData::Element(e) if e.attrs.get("style").is_some_and(|s|s.contains("visibility") || s.contains("absolute")))
    {
        return None;
    }
    let sheets = state.author_sheets(&doc);
    let styles = style::cascade_branch(&doc, &sheets, root)?;
    let cs = styles.get(&root)?;
    // An absolutely positioned probe with definite dimensions is out of
    // flow even when appended after the page content. Static probes must
    // precede siblings so earlier floats cannot affect their geometry.
    let absolute = cs.position == style::Position::Absolute;
    if cs.width.is_none()
        || cs.height.is_none()
        || (!absolute
            && (cs.visibility != style::Visibility::Hidden
                || doc.get(body).children.first() != Some(&root)))
    {
        return None;
    }
    // In flex/grid/table layout later siblings can affect the probe's size.
    for n in [root, body, doc.get(body).parent?] {
        let style = styles.get(&n)?;
        if style.display != style::Display::Block
            || (style.position != style::Position::Static && !(n == root && absolute))
            || style.float != style::Float::None
            || style.transform.is_some()
            || style.writing_mode != style::WritingMode::HorizontalTb
        {
            return None;
        }
    }
    if styles.get(&id)?.display_none {
        return Some((0., 0.));
    }
    let (vw, vh, _) = crate::device_metrics();
    let tree = measure(state, &doc, &styles, vw, vh, None);
    let rects = layout::client_rects(&tree, &doc, &styles, 1.);
    rects.bounds.get(&id.0).map(|r| (r.width, r.height))
}

/// If the DOM has changed since the rects in `layout_rects` were computed, recompute the box tree
/// from the live document and refresh `layout_rects` (+ document height). Cheap no-op when clean.
pub(crate) fn ensure_layout_fresh(state: &HostState) {
    crate::sync_style_context(state);
    if state.dom_version.get() == state.rects_dom_version.get() {
        return;
    }
    let (vw, vh, _dpr) = crate::device_metrics();
    if vw <= 0.0 || vh <= 0.0 {
        return;
    }
    crate::style_query::with_cascade_map(state, |doc, styles| {
        // A small style patch can prove the existing geometry is current.
        if state.rects_dom_version.get() == state.dom_version.get() {
            return;
        }
        let mut root = measure(state, doc, styles, vw, vh, None);
        let scroll = state.viewport_scroll_y.get();
        let x = state.viewport_scroll_x.get();
        if scroll != 0. || x != 0. {
            let paths = layout::viewport_fixed_paths(&root, styles);
            layout::offset_fixed_boxes(&mut root, &paths, x, scroll);
            let mut sticky = layout::viewport_sticky_paths(&root, styles, vh as f32, 1.);
            layout::offset_sticky_boxes(&mut root, &mut sticky, styles, scroll);
        }
        *state.hit_regions.borrow_mut() = layout::HitRegions::from_layout(&root, 1.0);
        state.scroll_extents.borrow_mut().clear();
        let mut rects = state.layout_rects.borrow_mut();
        // Synchronous layout produces unscrolled geometry.
        state.applied_scroll.borrow_mut().clear();
        rects.clear();
        let mut margins = HashMap::new();
        let mut tracks = state.grid_tracks.borrow_mut();
        tracks.clear();
        let mut paddings = state.used_paddings.borrow_mut();
        paddings.clear();
        layout::collect_used_geometry(&root, &mut margins, &mut tracks, &mut paddings, 1.);
        *state.used_margins.borrow_mut() = margins
            .into_iter()
            .map(|(id, [t, r, b, l])| (id, (t, r, b, l)))
            .collect();
        let geometry = layout::client_rects(&root, doc, styles, 1.0);
        *state.flow_ends.borrow_mut() = geometry.flow_ends;
        *state.inline_fragments.borrow_mut() = geometry.fragments;
        rects.extend(
            geometry
                .bounds
                .into_iter()
                .map(|(id, r)| (id, (r.x, r.y, r.width, r.height))),
        );
        state
            .doc_width
            .set(layout::document_scroll_width(&root, styles));
        state
            .doc_height
            .set(layout::document_scroll_height(&root, styles));
    });
    state.rects_dom_version.set(state.dom_version.get());
}

#[cfg(test)]
mod tests {
    use super::*;
    use layout::TextMeasurer;

    #[test]
    fn appended_absolute_probe_matches_full_layout_and_leaves_geometry_dirty() {
        use crate::*;
        let doc = html::parse(&format!(
            r#"<html><body>{}<div style="position:absolute;top:0;left:-9999px;width:0;height:0"><div style="width:10px;padding:2px;border:1px solid"></div></div></body></html>"#,
            "<aside>before</aside>".repeat(1100)
        ));
        let id = (0..doc.len())
            .rev()
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data,dom::NodeData::Element(e) if e.tag=="div"))
            .unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        state.bump_dom_version();
        let size = isolated_size(&state, id).unwrap();
        assert_eq!(size.0, 16.);
        assert!(state.layout_rects.borrow().is_empty());
        ensure_layout_fresh(&state);
        let (_, _, w, h) = state.layout_rects.borrow()[&id.0];
        assert_eq!(size, (w, h));
    }

    #[test]
    fn isolated_offset_dimensions_match_full_layout_without_overwriting_geometry() {
        use crate::*;
        let mut engine = lumen::Engine::new();
        let ctx = engine.ctx();
        let doc = html::parse(&format!(
            r#"<html><body><div style="visibility:hidden;width:0;height:0"><div id="box" style="width:10px;padding:2px;border:1px solid"></div><table><tr><td style="display:none">x</td></tr></table></div><footer style="height:40px">after</footer>{}</body></html>"#,
            "<aside></aside>".repeat(1100)
        ));
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        install_host_state(ctx, state.clone());
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let read = |ctx: &mut Ctx, src: &str| eval_source(ctx, src, "<test>").value.unwrap();
        assert_eq!(
            read(
                ctx,
                r#"const box=document.getElementById("box"),cell=document.querySelector("td");[box.offsetWidth,cell.offsetHeight].join()"#
            ),
            "16,0"
        );
        assert_ne!(state.rects_dom_version.get(), state.dom_version.get());
        assert!(state.layout_rects.borrow().is_empty());
        assert_eq!(
            read(ctx, "box.style.boxSizing='border-box';box.offsetWidth"),
            "10"
        );
        assert_ne!(state.rects_dom_version.get(), state.dom_version.get());
        ensure_layout_fresh(&state);
        assert_eq!(
            read(ctx, "[box.offsetWidth,cell.offsetHeight].join()"),
            "10,0"
        );
        assert_eq!(
            read(ctx, "document.querySelector('footer').offsetHeight"),
            "40"
        );
        read(ctx, "document.body.style.display='flex'; box.offsetWidth");
        assert_eq!(state.rects_dom_version.get(), state.dom_version.get());
    }

    #[test]
    fn flex_item_reads_keep_siblings_and_leave_document_geometry_dirty() {
        use crate::*;
        let mut engine = lumen::Engine::new();
        let ctx = engine.ctx();
        let doc = html::parse(&format!(
            r#"<html><body><header style="height:20px"></header>
            <section style="width:320px"><div style="display:flex">
            <div id="item" style="width:120px;flex-shrink:0">one two three four five six seven</div>
            <div style="width:100px;height:48px"></div></div></section>
            <footer>after</footer>{}</body></html>"#,
            "<aside></aside>".repeat(1100)
        ));
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        install_host_state(ctx, state.clone());
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let read = |ctx: &mut Ctx, src: &str| eval_source(ctx, src, "<test>").value.unwrap();
        read(ctx, "const item=document.getElementById('item');item.id");
        let mut heights = vec![];
        for width in [200, 40] {
            let size = read(
                ctx,
                &format!("item.style.width='{width}px';item.offsetHeight"),
            );
            assert_ne!(state.rects_dom_version.get(), state.dom_version.get());
            ensure_layout_fresh(&state);
            assert_eq!(size, read(ctx, "item.offsetHeight"));
            heights.push(size.parse::<f64>().unwrap());
        }
        assert!(heights[0] >= 48. && heights[1] > heights[0]);
        assert_eq!(
            read(
                ctx,
                "document.querySelector('section').style.width='90%';item.offsetWidth"
            ),
            "40"
        );
        assert_eq!(state.rects_dom_version.get(), state.dom_version.get());
    }

    fn supplied_font() -> Arc<fontdue::Font> {
        static FONT: OnceLock<Arc<fontdue::Font>> = OnceLock::new();
        FONT.get_or_init(|| {
            Arc::new(
                fontdue::Font::from_bytes(
                    include_bytes!("../../desktop/assets/Inter-Regular.ttf") as &[u8],
                    fontdue::FontSettings::default(),
                )
                .unwrap(),
            )
        })
        .clone()
    }

    fn fresh_cache() -> FontCache {
        // Local caches keep these assertions independent of other tests and installed fonts.
        FontCache::new(&["unused primary font"], &["unused fallback font"])
    }

    #[test]
    fn empty_text_and_line_height_do_not_load_fonts() {
        let fonts = fresh_cache();
        let measurer = Measurer {
            primary: None,
            fonts: &fonts,
        };
        assert_eq!(measurer.text_width("", 16.0, 400., None), 0.0);
        assert_eq!(measurer.line_height(16.0, None), 16.0 * 1.3);
        assert!(fonts.primary.get().is_none());
        assert!(fonts.fallback[0].font.get().is_none());
    }

    #[test]
    fn supplied_ascii_font_bypasses_system_and_fallback_loading() {
        let fonts = fresh_cache();
        let font = supplied_font();
        assert_ne!(font.lookup_glyph_index('A'), 0);
        let expected = font.metrics('A', 16.0).advance_width;
        let measurer = Measurer {
            primary: Some(font),
            fonts: &fonts,
        };
        assert_eq!(measurer.text_width("A", 16.0, 400., None), expected);
        assert!(fonts.primary.get().is_none());
        assert!(fonts.fallback[0].font.get().is_none());
    }

    #[test]
    fn cached_primary_is_shared_between_workers_without_loading_fallbacks() {
        let fonts = fresh_cache();
        let font = supplied_font();
        let expected = font.metrics('A', 16.0).advance_width;
        assert!(fonts.primary.set(Some(font)).is_ok());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let fonts = &fonts;
                scope.spawn(move || {
                    let measurer = Measurer {
                        primary: None,
                        fonts,
                    };
                    assert_eq!(measurer.text_width("A", 16.0, 400., None), expected);
                });
            }
        });
        assert!(fonts.fallback[0].font.get().is_none());
    }
}
