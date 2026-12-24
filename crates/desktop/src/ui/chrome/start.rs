//! A local start page. Only a submitted search or an activated shortcut goes online.
use super::{glyph, shortcuts, Browser, Chrome};
use crate::ui::Tab;
use rune::{col, el, icon, oklch, row, text, text_input, El, Icon, TextStyle, Tx};

static COMPASS: Icon = glyph(
    "Compass",
    r#"<circle cx="12" cy="12" r="10.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M18 6 14 14 6 18 10 10Z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/><path d="M18 6 14 14 10 10Z" fill="currentColor"/>"#,
);
static SEARCH: Icon = glyph(
    "Search",
    r#"<g stroke="currentColor" fill="none" stroke-width="2"><circle cx="10" cy="10" r="7"/><path d="m15 15 6 6"/></g>"#,
);
static GO: Icon = glyph(
    "Search Google",
    r#"<path d="M4 12h16m-7-7 7 7-7 7" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

fn search_url(query: &str) -> Option<String> {
    use std::fmt::Write;
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let mut url = String::from("https://www.google.com/search?q=");
    for byte in query.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            url.push(byte as char);
        } else {
            write!(url, "%{byte:02X}").unwrap();
        }
    }
    Some(url)
}

fn submit(state: &mut Browser, tx: &mut Tx) {
    if let Some(url) = search_url(&state.tabs[state.active].search.text) {
        state.open(url, tx);
    }
}

impl Chrome {
    pub(in crate::ui) fn start_page(&self, tab: &Tab) -> El {
        let brand = row()
            .items_center()
            .gap(12.0)
            .child(icon(&COMPASS, 52.0).color(self.accent))
            .child(
                text("Browser")
                    .font(TextStyle::new(36.0, 700.0))
                    .color(self.ink),
            );
        let input = text_input(&tab.search, TextStyle::new(16.0, 400.0))
            .key("start-search")
            .role("textbox")
            .label("Search Google")
            .single_line()
            .placeholder("Search Google", self.muted)
            .grow(1.0)
            .min_w(0.0)
            .color(self.ink)
            .on_edit(|s: &mut Browser| &mut s.tabs[s.active].search)
            .on_input_key(shortcuts)
            .on_submit(submit);
        let search = row()
            .w_full()
            .max_w(540.0)
            .h(56.0)
            .items_center()
            .gap(12.0)
            .px(16.0)
            .radius(28.0)
            .fill(self.surface)
            .child(icon(&SEARCH, 20.0).color(self.muted))
            .child(input)
            .child(self.control("start-go", &GO, !tab.search.text.trim().is_empty(), submit));
        let mut links = row().gap(6.0);
        for (name, initial, url, hue) in [
            ("Google", "G", "https://www.google.com/", 255.0),
            ("Wikipedia", "W", "https://www.wikipedia.org/", 210.0),
            ("GitHub", "GH", "https://github.com/", 295.0),
            ("YouTube", "YT", "https://www.youtube.com/", 25.0),
        ] {
            let color = oklch(0.50, 0.15, hue);
            links = links.child(
                col()
                    .key(format!("shortcut-{name}"))
                    .role("button")
                    .label(name)
                    .help(url)
                    .focusable(true)
                    .w(76.0)
                    .h(84.0)
                    .center()
                    .gap(8.0)
                    .radius(14.0)
                    .hover(self.hover)
                    .child(
                        el().w(44.0)
                            .h(44.0)
                            .center()
                            .radius(15.0)
                            .fill(color)
                            .child(
                                text(initial)
                                    .font(TextStyle::new(17.0, 700.0))
                                    .color(rune::Color::WHITE),
                            ),
                    )
                    .child(text(name).font(TextStyle::new(13.0, 500.0)).color(self.ink))
                    .on_press_tx(move |s: &mut Browser, tx| s.open(url.into(), tx)),
            );
        }
        col()
            .key("page")
            .role("document")
            .label("New tab")
            .focusable(true)
            .min_h(0.0)
            .clip_rounded(11.0)
            .center()
            .gap(24.0)
            .px(12.0)
            .gradient(
                self.top.mix(self.surface, 0.55),
                self.bottom.mix(self.surface, 0.55),
            )
            .child(brand)
            .child(search)
            .child(links)
    }
}

#[test]
fn search_encodes_a_single_query_parameter() {
    assert_eq!(search_url("  "), None);
    assert_eq!(
        search_url("  café & C++#1 "),
        Some("https://www.google.com/search?q=caf%C3%A9%20%26%20C%2B%2B%231".into())
    );
}
