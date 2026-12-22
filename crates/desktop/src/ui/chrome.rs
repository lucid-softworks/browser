//! Navigation and vertical tabs for the desktop shell.
use rune::{
    col, el, icon, oklch, row, text, text_input,
    tok::{self, type_},
    Color, El, Icon, ScrollSpec, Tx,
};

use super::{shortcuts, Browser, Command};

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
static CONSOLE: Icon = glyph(
    "Console",
    r#"<path d="M4 6l6 6-6 6m8 0h8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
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

pub(super) struct Chrome {
    ink: Color,
    muted: Color,
    accent: Color,
    pub(super) surface: Color,
    hover: Color,
    pub(super) top: Color,
    pub(super) bottom: Color,
}

impl Chrome {
    pub(super) fn new(dark: bool) -> Self {
        let theme = tok::theme(dark);
        let (top, bottom, surface, accent) = if dark {
            (
                oklch(0.25, 0.035, 265.0),
                oklch(0.21, 0.03, 315.0),
                oklch(0.34, 0.037, 275.0),
                oklch(0.81, 0.10, 265.0),
            )
        } else {
            (
                oklch(0.94, 0.035, 260.0),
                oklch(0.95, 0.027, 340.0),
                Color::WHITE,
                oklch(0.46, 0.16, 265.0),
            )
        };
        Self {
            ink: theme.text,
            muted: theme.text.mix(top, if dark { 0.42 } else { 0.14 }),
            accent,
            surface,
            hover: theme.text.alpha(0.09),
            top,
            bottom,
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

    pub(super) fn extension_panel(&self, popup: El, side: bool) -> El {
        let title = if side { "Side panel" } else { "Extension" };
        let header = row()
            .h(34.)
            .w_full()
            .pl(12.)
            .pr(5.)
            .center_y()
            .child(text(title).font(type_::LABEL).color(self.muted).grow(1.))
            .child(
                self.control("close-popup", &CLOSE, true, |s, tx| {
                    s.send(Command::ClosePopup);
                    tx.focus("page", false);
                })
                .w(24.)
                .h(24.)
                .label(format!("Close {}", title.to_lowercase())),
            );
        let panel = col()
            .key("popup-panel")
            .w(320.)
            .clip_rounded(11.)
            .fill(self.surface)
            .child(header)
            .child(popup);
        if side {
            panel
        } else {
            panel
                .pin(None, Some(0.), Some(10.), None)
                .shadow(5., 18., Color::BLACK.alpha(0.24))
        }
    }

    pub(super) fn toolbar(&self, state: &Browser) -> El {
        let snapshot = state.tab().map(|t| &t.snapshot);
        let address = text_input(&state.address, type_::BODY)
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
        let toggle = if state.sidebar_open {
            "Hide tabs"
        } else {
            "Show tabs"
        };
        let mut bar = row()
            .key("navigation")
            .w_full()
            .h(52.0)
            .px(10.0)
            .gap(4.0)
            .center_y()
            .child(
                self.control("sidebar-toggle", &SIDEBAR, true, |s, tx| {
                    s.sidebar_open = !s.sidebar_open;
                    if s.sidebar_open {
                        s.reveal_tab(tx);
                    }
                })
                .label(toggle)
                .help(toggle)
                .expanded(state.sidebar_open),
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
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .h(36.0)
                    .radius(11.0)
                    .pl(12.0)
                    .pr(2.0)
                    .gap(9.0)
                    .center_y()
                    .fill(self.surface)
                    .focus_within_ring(2.0, 1.0, self.accent)
                    .child(icon(&GLOBE, 16.0).color(self.muted))
                    .child(address)
                    .child(
                        self.control("go", &FORWARD, true, |s, tx| s.navigate(tx))
                            .label("Go")
                            .help("Go"),
                    ),
            );
        if !state.sidebar_open {
            bar = bar.child(self.control("new-tab", &PLUS, true, Browser::new_tab));
        }
        bar.child(
            self.control("console-toggle", &CONSOLE, true, |s, _| {
                s.console_open = !s.console_open;
                s.send(Command::Console(s.console_open));
            })
            .expanded(state.console_open)
            .fill(if state.console_open {
                self.surface
            } else {
                Color::TRANSPARENT
            }),
        )
    }

    pub(super) fn sidebar(&self, state: &Browser, dark: bool) -> El {
        let mut tabs = col()
            .key("tabs")
            .role("tablist")
            .label("Tabs")
            .grow(1.0)
            .min_h(0.0)
            .gap(3.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        for (index, tab) in state.tabs.iter().enumerate() {
            let id = tab.id;
            let active = index == state.active;
            if let Some(group) = tab.group {
                if index == 0 || state.tabs[index - 1].group != Some(group) {
                    tabs = tabs.child(state.group_button(group, dark));
                }
                if !active
                    && state
                        .groups
                        .get(&group)
                        .is_some_and(|g| g["collapsed"] == true)
                {
                    continue;
                }
            }
            let title = match tab.snapshot.title.as_str() {
                "" if !matches!(tab.snapshot.url.as_str(), "" | "about:blank") => &tab.snapshot.url,
                "" => "New tab",
                title => title,
            };
            let badge = if let Some(letter) = tab
                .snapshot
                .title
                .chars()
                .next()
                .filter(|c| c.is_ascii_alphanumeric() && tab.snapshot.url != "about:blank")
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
            };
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
                .gap(9.0)
                .pl(10.0)
                .radius(8.0)
                .child(badge)
                .child(
                    text(title)
                        .font(type_::LABEL)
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
            tabs = tabs.child(
                row()
                    .key(format!("tab-{id}"))
                    .h(36.0)
                    .min_h(36.0)
                    .w_full()
                    .center_y()
                    .pr(5.0)
                    .radius(9.0)
                    .fill(if active {
                        self.surface
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(
                        1.0,
                        if active {
                            self.accent.alpha(0.28)
                        } else {
                            Color::TRANSPARENT
                        },
                    )
                    .hover(if active { self.surface } else { self.hover })
                    .child(activate)
                    .child(
                        self.control(format!("close-{id}"), &CLOSE, true, move |s, tx| {
                            s.close_tab(id);
                            s.reveal_tab(tx);
                        })
                        .w(24.0)
                        .h(24.0)
                        .label(format!("Close {title}")),
                    ),
            );
        }
        col()
            .w(206.0)
            .h_full()
            .gap(6.0)
            .child(
                row()
                    .h(30.0)
                    .px(10.0)
                    .center_y()
                    .gap(7.0)
                    .child(text("Tabs").font(type_::LABEL).color(self.muted))
                    .child(el().grow(1.0).h(1.0).fill(self.hover))
                    .child(
                        el().min_w(22.0)
                            .px(5.0)
                            .h(18.0)
                            .radius(9.0)
                            .fill(self.hover)
                            .center()
                            .child(
                                text(state.tabs.len().to_string())
                                    .font(type_::LABEL)
                                    .color(self.muted),
                            ),
                    ),
            )
            .child(
                row()
                    .key("new-tab")
                    .role("button")
                    .label("New tab")
                    .focusable(true)
                    .w_full()
                    .h(34.0)
                    .radius(9.0)
                    .px(10.0)
                    .gap(9.0)
                    .center_y()
                    .hover(self.hover)
                    .on_press_tx(Browser::new_tab)
                    .child(icon(&PLUS, 18.0).color(self.accent))
                    .child(text("New tab").font(type_::BODY).color(self.ink)),
            )
            .child(tabs)
    }
}
