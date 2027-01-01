//! Navigation and vertical tabs for the desktop shell.
use rune::{
    col, el, icon, oklch, row, text, text_input,
    tok::{type_, TextStyle},
    Color, El, Icon, ScrollSpec, Tx,
};

use super::{shortcuts, Browser, Command, Panel, Section};

const fn glyph(name: &'static str, body: &'static str) -> Icon {
    Icon {
        name,
        view: 24.0,
        body,
    }
}

static SIDEBAR: Icon = glyph(
    "Sidebar",
    r#"<rect x="3" y="4" width="18" height="16" rx="3" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M10 4v16" stroke="currentColor" stroke-width="1.8"/>"#,
);
static BACK: Icon = glyph(
    "Back",
    r#"<path d="M20 12H4m7-7-7 7 7 7" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
static FORWARD: Icon = glyph(
    "Forward",
    r#"<path d="M4 12h16m-7-7 7 7-7 7" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
static RELOAD: Icon = glyph(
    "Reload",
    r#"<path d="M20 10a8 8 0 1 0 -1 6M20 4v6h-6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
static PLUS: Icon = glyph(
    "New tab",
    r#"<path d="M5 12h14M12 5v14" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
);
static CLOSE: Icon = glyph(
    "Close tab",
    r#"<path d="M6 6l12 12M18 6 6 18" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
);
static GLOBE: Icon = glyph(
    "Web",
    r#"<g stroke="currentColor" stroke-width="1.7" fill="none"><circle cx="12" cy="12" r="9"/><ellipse cx="12" cy="12" rx="4" ry="9"/><path d="M3 12h18"/></g>"#,
);

static MORE: Icon = glyph(
    "More options",
    r#"<path d="M4 12h.1M12 12h.1M20 12h.1" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="4"/>"#,
);
static COPY: Icon = glyph(
    "Copy page address",
    r#"<path d="M9 8h11v13H9ZM5 16H3V3H15V5" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7"/>"#,
);
static TUNE: Icon = glyph(
    "Site address",
    r#"<path d="M3 7H6M10 7H21M3 17H14M18 17H21M6 7a2 2 0 1 0 4 0a2 2 0 1 0-4 0M14 17a2 2 0 1 0 4 0a2 2 0 1 0-4 0" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7"/>"#,
);
static WORKSPACE: Icon = glyph(
    "Workspace",
    r#"<path d="M3 7h18v13H3ZM8 7V4h8v3M3 12h18M12 11v3" fill="none" stroke="currentColor" stroke-linejoin="round" stroke-width="1.8"/>"#,
);
static FIND: Icon = glyph(
    "Find tabs",
    r#"<path d="M17 10a7 7 0 1 1-14 0a7 7 0 1 1 14 0M15 15l6 6" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
);
static FOLDER: Icon = glyph(
    "Organize current tab",
    r#"<path d="M2 6h8l2 3h10v11H2Z" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
);
static HISTORY: Icon = glyph(
    "Recently closed",
    r#"<path d="M3 11a9 9 0 1 1 2 7M3 5v6h6M12 7v5l4 2" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
);
static PIN: Icon = glyph(
    "Pin tab",
    r#"<path d="M12 2L15 9L22 9L17 14L18 21L12 17L6 21L7 14L2 9L9 9Z" fill="none" stroke="currentColor" stroke-linejoin="round" stroke-width="1.7"/>"#,
);
static UNPIN: Icon = glyph(
    "Unpin tab",
    r#"<path d="M12 2L15 9L22 9L17 14L18 21L12 17L6 21L7 14L2 9L9 9Z" fill="currentColor" stroke="currentColor" stroke-linejoin="round" stroke-width="1.7"/>"#,
);

pub(super) const TOOLBAR_HEIGHT: f32 = 64.0;
const BODY: TextStyle = TextStyle::new(14.0, 400.0).tracking(0.25);

static DOWN: Icon = glyph(
    "Collapse group",
    r#"<path d="M6 9l6 6 6-6" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
);
static RIGHT: Icon = glyph(
    "Expand group",
    r#"<path d="M9 6l6 6-6 6" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
);

pub(super) struct Chrome {
    selected: Color,
    pub(super) ink: Color,
    pub(super) middle: Color,
    muted: Color,
    accent: Color,
    surface: Color,
    hover: Color,
    pub(super) top: Color,
    pub(super) bottom: Color,
}

impl Chrome {
    pub(super) fn new(dark: bool) -> Self {
        let tone = |light, night| rune::color::hex(if dark { night } else { light }).unwrap();
        let ink = tone("#353449", "#e9e7f5");
        Self {
            ink,
            selected: tone("#ffffff", "#51466f"),
            muted: tone("#655f7b", "#b8b5ce"),
            accent: tone("#7960cd", "#bea3ff"),
            surface: tone("#fafaff", "#1c1c2b"),
            hover: ink.alpha(if dark { 0.07 } else { 0.09 }),
            top: tone("#e0e5fc", "#292d45"),
            middle: tone("#eae7fb", "#242337"),
            bottom: tone("#f2e2ef", "#342638"),
        }
    }

    fn control(
        &self,
        key: impl Into<String>,
        glyph: &'static Icon,
        enabled: bool,
        action: impl Fn(&mut Browser, &mut Tx) + 'static,
    ) -> El {
        el().key(key)
            .role("button")
            .label(glyph.name)
            .help(glyph.name)
            .focusable(enabled)
            .disabled(!enabled)
            .w(32.0)
            .h(32.0)
            .radius(7.0)
            .center()
            .hover(if enabled {
                self.hover
            } else {
                Color::TRANSPARENT
            })
            .child(icon(glyph, 18.0).color(if enabled {
                self.ink
            } else {
                self.ink.alpha(0.37)
            }))
            .on_press_tx(action)
    }

    pub(super) fn toolbar(&self, state: &Browser, insets: rune::ChromeInsets) -> El {
        let snapshot = state.tab().map(|t| &t.snapshot);
        let address = text_input(&state.address, BODY)
            .align(if state.address.focused {
                rune::Align::Start
            } else {
                rune::Align::Center
            })
            .key("address")
            .role("textbox")
            .label("Address")
            .single_line()
            .placeholder("Enter a URL", self.muted)
            .grow(1.0)
            .min_w(0.0)
            .color(self.ink)
            .no_focus_ring()
            .on_edit(|s: &mut Browser| &mut s.address)
            .on_input_key(shortcuts)
            .on_submit(|s: &mut Browser, tx| s.navigate(tx));
        let identity = if snapshot.is_some_and(|s| s.verified_ipfs) {
            text("Verified IPFS").key("ipfs").font(type_::LABEL).color(self.accent)
                .help("The document matches its IPFS identifier. External resources may come from other sites.")
        } else if let Some(gateway) = snapshot.and_then(|s| s.gateway.as_ref()) {
            let detail = format!(
                "Browser trusts {} to serve this site. Content is not independently verified.",
                gateway.provider
            );
            text("Gateway")
                .key("gateway")
                .font(type_::LABEL)
                .color(self.accent)
                .label(detail.clone())
                .help(detail)
        } else {
            icon(&TUNE, 18.0).color(self.ink)
        };
        let toggle = if state.sidebar_visible() {
            "Hide tabs"
        } else {
            "Show tabs"
        };
        let pinned = state
            .tab()
            .is_some_and(|tab| tab.section == Section::Pinned);
        let star = self
            .control(
                "pin-tab",
                if pinned { &UNPIN } else { &PIN },
                true,
                move |s, tx| {
                    s.organize(
                        if pinned {
                            Section::Loose
                        } else {
                            Section::Pinned
                        },
                        tx,
                    );
                },
            )
            .fill(if pinned {
                self.selected
            } else {
                Color::TRANSPARENT
            });
        let mut bar = row()
            .key("navigation")
            .w_full()
            .h(TOOLBAR_HEIGHT)
            .window_drag()
            .pl((insets.leading - 4.0).max(0.0))
            .pr(insets.trailing)
            .gap(1.0)
            .center_y()
            .child(
                self.control("sidebar-toggle", &SIDEBAR, true, Browser::toggle_sidebar)
                    .label(toggle)
                    .help(toggle)
                    .expanded(state.sidebar_visible()),
            )
            .child(self.control(
                "back",
                &BACK,
                snapshot.is_some_and(|s| s.can_back),
                |s, _| s.send(Command::Back),
            ))
            .child(self.control(
                "forward",
                &FORWARD,
                snapshot.is_some_and(|s| s.can_forward),
                |s, _| s.send(Command::Forward),
            ))
            .child(self.control("reload", &RELOAD, true, |s, _| s.send(Command::Reload)))
            .child(el().w(8.0))
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .h(39.0)
                    .radius(11.0)
                    .border(1.0, self.ink.alpha(0.08))
                    .pl(12.0)
                    .pr(6.0)
                    .gap(9.0)
                    .center_y()
                    .fill(self.surface)
                    .focus_within_ring(2.0, 1.0, self.accent)
                    .child(identity)
                    .child(address)
                    .child(star),
            );
        if !state.sidebar_visible() {
            bar = bar.child(self.control("new-tab", &PLUS, true, Browser::new_tab));
        }
        bar.child(el().w(8.0))
            .child(self.control("tab-search", &FIND, true, |s, tx| {
                s.show_panel(Panel::Find, tx)
            }))
            .child(
                self.control(
                    "copy-address",
                    &COPY,
                    state
                        .tab()
                        .is_some_and(|tab| !tab.display_url(&tab.snapshot).is_empty()),
                    |s, tx| {
                        if let Some(tab) = s.tab() {
                            tx.copy(tab.snapshot.url.clone());
                        }
                    },
                ),
            )
            .child(self.control("menu", &MORE, true, |s, tx| s.show_panel(Panel::Menu, tx)))
    }

    fn badge(&self, title: &str, url: &str, favicon: Option<&rune::Pixels>) -> El {
        if let Some(icon) = favicon {
            return el().w(18.0).h(18.0).pixels_fit(icon, rune::SurfaceFit::Fit);
        }
        if let Some(letter) = title
            .chars()
            .next()
            .filter(|c| c.is_ascii_alphanumeric() && !matches!(url, "" | "about:blank"))
        {
            let hue = (letter.to_ascii_uppercase() as u32 * 137 % 360) as f32;
            el().w(18.0)
                .h(18.0)
                .center()
                .radius(5.0)
                .fill(oklch(0.5, 0.13, hue))
                .child(
                    text(letter.to_ascii_uppercase().to_string())
                        .font(type_::LABEL)
                        .color(Color::WHITE),
                )
        } else {
            icon(&GLOBE, 18.0).color(self.accent)
        }
    }

    fn tab_row(&self, tab: &super::Tab, active: bool) -> El {
        let id = tab.id;
        let title = tab.title();
        let badge = self.badge(title, &tab.snapshot.url, tab.favicon.as_ref());
        let activate = row()
            .key(format!("activate-{id}"))
            .role("tab")
            .label(title)
            .focus_selected(active)
            .focusable(true)
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .center_y()
            .gap(11.0)
            .pl(if matches!(tab.section, Section::Group(_)) {
                19.0
            } else {
                8.0
            })
            .radius(8.0)
            .child(badge)
            .child(
                text(title)
                    .font(if active {
                        TextStyle::new(14.0, 600.0)
                    } else {
                        BODY
                    })
                    .color(self.ink)
                    .min_w(0.0)
                    .grow(1.0)
                    .truncate()
                    .help_when_truncated(title),
            )
            .on_press(move |s: &mut Browser| {
                if let Some(i) = s.tabs.iter().position(|t| t.id == id) {
                    s.activate(i);
                }
            });
        row()
            .key(format!("tab-{id}"))
            .h(43.0)
            .min_h(43.0)
            .hover_group()
            .w_full()
            .center_y()
            .pr(5.0)
            .radius(9.0)
            .fill(if active {
                self.selected
            } else {
                Color::TRANSPARENT
            })
            .border(
                1.0,
                if active {
                    self.accent.alpha(0.12)
                } else {
                    Color::TRANSPARENT
                },
            )
            .hover(if active { self.selected } else { self.hover })
            .child(el().w(3.0).h(23.0).radius(2.0).fill(if active {
                self.accent
            } else {
                Color::TRANSPARENT
            }))
            .child(activate)
            .child(
                self.control(format!("close-{id}"), &CLOSE, true, move |s, tx| {
                    s.close_tab(id);
                    s.reveal_tab(tx);
                })
                .w(24.0)
                .h(24.0)
                .group_opacity(if active { 1.0 } else { 0.0 }, 1.0)
                .label(format!("Close {title}")),
            )
    }

    pub(super) fn sidebar(&self, state: &Browser) -> El {
        let mut tabs = col()
            .key("tabs")
            .role("tablist")
            .label("Tabs")
            .grow(1.0)
            .min_h(0.0)
            .gap(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        for (group_index, group) in state
            .tabs
            .chunk_by(|a, b| a.section == b.section)
            .enumerate()
        {
            match &group[0].section {
                Section::Pinned => {
                    tabs = tabs.child(
                        row().center_y().min_h(31.0).px(11.0).child(
                            text("PINNED")
                                .font(TextStyle::new(11.0, 650.0).tracking(1.2))
                                .color(self.muted),
                        ),
                    )
                }
                Section::Group(name) => {
                    if group_index == 1 && state.tabs[0].section == Section::Pinned {
                        tabs = tabs.child(
                            el().min_h(20.0)
                                .px(7.0)
                                .center()
                                .child(el().h(1.0).w_full().fill(self.hover)),
                        );
                    }
                    let folded = state.workspace.folded.contains(name);
                    let group_name = name.clone();
                    tabs = tabs.child(
                        row()
                            .key(format!("group-{group_index}"))
                            .role("button")
                            .label(name.as_str())
                            .expanded(!folded)
                            .focusable(true)
                            .center_y()
                            .gap(11.0)
                            .px(11.0)
                            .min_h(43.0)
                            .radius(8.0)
                            .hover(self.hover)
                            .child(
                                icon(if folded { &RIGHT } else { &DOWN }, 14.0).color(self.muted),
                            )
                            .child(icon(&FOLDER, 18.0).color(self.muted))
                            .child(
                                text(name.as_str())
                                    .font(BODY)
                                    .color(self.ink)
                                    .min_w(0.0)
                                    .grow(1.0)
                                    .truncate(),
                            )
                            .child(
                                text(group.len().to_string())
                                    .font(type_::LABEL)
                                    .color(self.muted),
                            )
                            .on_press(move |s: &mut Browser| {
                                if !s.workspace.folded.remove(&group_name) {
                                    s.workspace.folded.insert(group_name.clone());
                                }
                            }),
                    );
                    if folded {
                        continue;
                    }
                }
                Section::Loose if group_index == 1 && state.tabs[0].section == Section::Pinned => {
                    tabs = tabs.child(el().min_h(1.0).fill(self.hover))
                }
                Section::Loose => {}
            }
            for tab in group {
                let active = state.tab().is_some_and(|current| current.id == tab.id);
                tabs = tabs.child(self.tab_row(tab, active));
            }
        }
        let shortcut = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let action = |key: &'static str,
                      glyph: &'static Icon,
                      hint: String,
                      run: fn(&mut Browser, &mut Tx)| {
            row()
                .key(key)
                .role("button")
                .label(glyph.name)
                .focusable(true)
                .w_full()
                .h(43.0)
                .radius(9.0)
                .px(11.0)
                .gap(11.0)
                .center_y()
                .hover(self.hover)
                .on_press_tx(run)
                .child(icon(glyph, 18.0).color(self.ink))
                .child(text(glyph.name).font(BODY).color(self.ink).grow(1.0))
                .child(text(hint).font(type_::LABEL).color(self.muted))
        };
        col()
            .w(state.sidebar_width())
            .h_full()
            .gap(0.0)
            .child(
                row()
                    .key("organize")
                    .role("button")
                    .label("Organize current tab")
                    .help("Organize current tab")
                    .focusable(true)
                    .hover(self.hover)
                    .radius(9.0)
                    .on_press_tx(|s: &mut Browser, tx| s.show_panel(Panel::Organize, tx))
                    .h(45.0)
                    .center_y()
                    .px(11.0)
                    .gap(11.0)
                    .child(
                        el().w(27.0)
                            .h(27.0)
                            .radius(8.0)
                            .fill(oklch(0.55, 0.14, 294.0))
                            .center()
                            .child(icon(&WORKSPACE, 17.0).color(Color::WHITE)),
                    )
                    .child(
                        text("Studio")
                            .font(TextStyle::new(15.0, 650.0))
                            .color(self.ink)
                            .grow(1.0),
                    )
                    .child(icon(&DOWN, 17.0).color(self.muted)),
            )
            .child(
                el().h(18.0)
                    .px(7.0)
                    .center()
                    .child(el().h(1.0).w_full().fill(self.hover)),
            )
            .child(action(
                "new-tab",
                &PLUS,
                format!("{shortcut}T"),
                Browser::new_tab,
            ))
            .child(action(
                "find-tabs",
                &FIND,
                format!("{shortcut}K"),
                |s, tx| s.show_panel(Panel::Find, tx),
            ))
            .child(tabs)
            .child(
                row()
                    .center_y()
                    .child(
                        action("recent", &HISTORY, String::new(), |s, tx| {
                            s.show_panel(Panel::Closed, tx)
                        })
                        .min_w(0.0)
                        .grow(1.0),
                    )
                    .child(
                        self.control("theme", &TUNE, true, |s, _| {
                            s.workspace.dark = Some(!s.environment.get().1)
                        })
                        .help("Switch light and dark appearance")
                        .label("Change theme"),
                    ),
            )
    }
}
mod panel;
mod start;
