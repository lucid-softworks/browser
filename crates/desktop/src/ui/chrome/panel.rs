//! Find, reopen and organize tabs without changing the page viewport.
use super::{Browser, Chrome, Panel, Section, BODY, FIND, FOLDER, HISTORY};
use rune::{col, el, icon, row, text, text_input, tok::type_, El, ScrollSpec, Tx};

#[derive(Clone)]
enum Action {
    Switch(u64),
    Reopen(u64),
    Move(Section),
}

impl Action {
    fn apply(&self, state: &mut Browser, tx: &mut Tx) {
        match self {
            Self::Switch(id) => {
                if let Some(index) = state.tabs.iter().position(|tab| tab.id == *id) {
                    state.activate(index);
                    state.reveal_tab(tx);
                    tx.focus("page", false);
                }
            }
            Self::Reopen(id) => state.reopen(*id, tx),
            Self::Move(section) => state.organize(section.clone(), tx),
        }
    }
}

impl Chrome {
    fn menu(&self, state: &Browser) -> El {
        let item = |key: &'static str, label: &'static str, action: fn(&mut Browser, &mut Tx)| {
            row()
                .key(key)
                .role("button")
                .label(label)
                .focusable(true)
                .w_full()
                .h(38.0)
                .radius(8.0)
                .px(10.0)
                .center_y()
                .hover(self.hover)
                .child(text(label).font(type_::BODY).color(self.ink))
                .on_press_tx(move |s: &mut Browser, tx| {
                    s.workspace.panel = None;
                    action(s, tx);
                })
        };
        let immersive_label = match (state.immersive.is_some(), cfg!(target_os = "macos")) {
            (false, false) => "Immersive mode    Ctrl+Shift+F",
            (true, false) => "Exit immersive mode    Ctrl+Shift+F",
            (false, true) => "Immersive mode    ⌘⇧F",
            (true, true) => "Exit immersive mode    ⌘⇧F",
        };
        col()
            .key("browser-menu")
            .role("dialog")
            .label("Browser options")
            .modal(true, |s: &mut Browser| s.workspace.panel = None)
            .anchored_fit("menu", rune::Side::Bottom, rune::Align::End, 6.0)
            .w(280.0)
            .padding(6.0)
            .radius(12.0)
            .fill(self.surface)
            .border(1.0, self.hover)
            .child(item(
                "immersive-toggle",
                immersive_label,
                Browser::toggle_immersive,
            ))
            .child(item(
                "fullscreen-toggle",
                "Toggle fullscreen    F11",
                |_, tx| tx.toggle_full_screen(),
            ))
            .child(item("organize-menu", "Organize current tab", |s, tx| {
                s.show_panel(Panel::Organize, tx)
            }))
            .child(item("recent-menu", "Recently closed", |s, tx| {
                s.show_panel(Panel::Closed, tx)
            }))
            .child(item(
                "theme-menu",
                if state.environment.get().1 {
                    "Use light theme"
                } else {
                    "Use dark theme"
                },
                |s, _| s.workspace.dark = Some(!s.environment.get().1),
            ))
            .child(item("system-theme", "Use system theme", |s, _| {
                s.workspace.dark = None
            }))
            .child(item("console-toggle", "Developer tools    F12", |s, _| {
                s.console_open = !s.console_open
            }))
    }

    pub(in crate::ui) fn panel(&self, state: &Browser, panel: Panel) -> El {
        let (label, glyph) = match panel {
            Panel::Menu => return self.menu(state),
            Panel::Find => ("Find tabs", &FIND),
            Panel::Closed => ("Recently closed", &HISTORY),
            Panel::Organize => ("Organize current tab", &FOLDER),
        };
        let input = &state.workspace.input;
        let query = input.text.trim();
        let mut list = col().min_h(0.0).grow(1.0).scroll(ScrollSpec {
            stick_bottom: false,
        });
        let mut first = None;
        let mut last_heading = "";
        let mut height: f32 = 64.0;
        let mut add = |key: String,
                       title: &str,
                       detail: &str,
                       url: &str,
                       favicon: Option<&rune::Pixels>,
                       action: Action| {
            let heading = match action {
                Action::Switch(_) => "Open tabs",
                Action::Reopen(_) => "Recently closed",
                Action::Move(_) => "Organize current tab",
            };
            if last_heading != heading {
                last_heading = heading;
                height += 35.0;
                list.push_child(
                    row()
                        .min_h(35.0)
                        .px(10.0)
                        .pt(8.0)
                        .center_y()
                        .child(text(heading).font(type_::LABEL).color(self.muted)),
                );
            }
            height += 43.0;
            let selected = first.is_none();
            if selected {
                first = Some(action.clone());
            }
            let item = row()
                .key(key)
                .role("button")
                .label(format!("{heading}, {title}, {detail}"))
                .help(url)
                .focusable(true)
                .h(43.0)
                .min_h(43.0)
                .w_full()
                .center_y()
                .gap(8.0)
                .px(10.0)
                .radius(8.0)
                .hover(self.hover)
                .child(if url.is_empty() {
                    icon(&FOLDER, 18.0).color(self.muted)
                } else {
                    self.badge(title, url, favicon)
                })
                .child(
                    text(title)
                        .font(BODY)
                        .color(self.ink)
                        .min_w(0.0)
                        .grow(1.0)
                        .truncate()
                        .help_when_truncated(title),
                )
                .child(
                    text(detail)
                        .font(type_::LABEL)
                        .color(self.muted)
                        .truncate()
                        .max_w(185.0)
                        .help_when_truncated(detail),
                )
                .on_press_tx(move |s: &mut Browser, tx| action.apply(s, tx));
            list.push_child(if selected {
                item.fill(self.selected)
            } else {
                item
            });
        };
        if panel == Panel::Organize {
            if !query.is_empty() {
                add(
                    "assign-group".into(),
                    query,
                    "Move to group",
                    "",
                    None,
                    Action::Move(Section::Group(query.into())),
                );
            }
            if state.tab().is_some_and(|tab| tab.section != Section::Loose) {
                add(
                    "ungroup".into(),
                    "Move out of section",
                    "Tabs",
                    "",
                    None,
                    Action::Move(Section::Loose),
                );
            }
            for (index, group) in state
                .tabs
                .chunk_by(|a, b| a.section == b.section)
                .enumerate()
            {
                if let Section::Group(name) = &group[0].section {
                    if name != query {
                        add(
                            format!("group-choice-{index}"),
                            name,
                            "Move to group",
                            "",
                            None,
                            Action::Move(group[0].section.clone()),
                        );
                    }
                }
            }
        } else {
            let query = query.to_lowercase();
            let matches = |title: &str, url: &str| {
                query.is_empty()
                    || title.to_lowercase().contains(&query)
                    || url.to_lowercase().contains(&query)
            };
            if panel == Panel::Find {
                for tab in &state.tabs {
                    if matches(tab.title(), &tab.snapshot.url) {
                        add(
                            format!("switch-{}", tab.id),
                            tab.title(),
                            match &tab.section {
                                Section::Group(name) => name,
                                Section::Pinned => "Pinned",
                                Section::Loose => "Studio",
                            },
                            &tab.snapshot.url,
                            tab.favicon.as_ref(),
                            Action::Switch(tab.id),
                        );
                    }
                }
            }
            for tab in &state.workspace.closed {
                if matches(&tab.title, &tab.url) {
                    let age = match tab.at.elapsed().as_secs() / 60 {
                        0 => "Just now".into(),
                        mins @ 1..60 => format!("{mins} min ago"),
                        mins @ 60..1440 => format!("{} h ago", mins / 60),
                        mins => format!("{} d ago", mins / 1440),
                    };
                    add(
                        format!("reopen-{}", tab.id),
                        &tab.title,
                        &age,
                        &tab.url,
                        tab.favicon.as_ref(),
                        Action::Reopen(tab.id),
                    );
                }
            }
        }
        if first.is_none() {
            height += 54.0;
            list = list.child(
                text(if panel == Panel::Organize {
                    "Type a name and press Enter to create a group."
                } else if panel == Panel::Closed && query.is_empty() {
                    "No recently closed pages"
                } else {
                    "No matching tabs"
                })
                .font(type_::BODY)
                .color(self.muted),
            );
        }
        let editor = text_input(input, BODY)
            .key("workspace-input")
            .role("textbox")
            .label(label)
            .single_line()
            .placeholder(
                if panel == Panel::Organize {
                    "Enter a group name"
                } else {
                    if panel == Panel::Closed {
                        "Search recently closed tabs"
                    } else {
                        "Search titles and URLs"
                    }
                },
                self.muted,
            )
            .min_w(0.0)
            .grow(1.0)
            .color(self.ink)
            .on_edit(|s: &mut Browser| &mut s.workspace.input)
            .on_submit(move |s: &mut Browser, tx| {
                if let Some(action) = &first {
                    action.apply(s, tx)
                }
            });
        let dialog = col()
            .key("workspace-panel")
            .role("dialog")
            .label(label)
            .modal(true, |s: &mut Browser| s.workspace.panel = None)
            .w(440.0)
            .h(height.min(306.0))
            .padding(10.0)
            .fill(if state.environment.get().1 {
                self.middle
            } else {
                self.surface
            })
            .radius(16.0)
            .shadow(18.0, 30.0, rune::Color::BLACK.alpha(0.25))
            .border(1.0, self.ink.alpha(0.15))
            .child(
                row()
                    .h(43.0)
                    .px(9.0)
                    .center_y()
                    .gap(10.0)
                    .child(icon(glyph, 18.0).color(self.ink))
                    .child(editor)
                    .child(
                        el().key("dismiss-panel")
                            .role("button")
                            .focusable(true)
                            .label("Close")
                            .h(32.0)
                            .px(6.0)
                            .center()
                            .radius(7.0)
                            .hover(self.hover)
                            .child(text("Close ×").font(type_::LABEL).color(self.muted))
                            .on_press(|s: &mut Browser| s.workspace.panel = None),
                    ),
            )
            .child(el().h(1.0).w_full().fill(self.hover))
            .child(list);
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .items_center()
            .backdrop_blur(3.0)
            .fill(rune::Color::BLACK.alpha(0.35))
            .child(el().grow(1.0).max_h(120.0))
            .child(dialog)
    }
}
