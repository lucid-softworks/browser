//! Session-only tab organization. Closed entries keep destinations, never workers or page state.
use super::{Browser, Tab};
use rune::{TextEdit, Tx};
use std::collections::BTreeSet;

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Section {
    Pinned,
    Group(String),
    #[default]
    Loose,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Find,
    Closed,
    Organize,
    Menu,
}

pub(super) struct Closed {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub favicon: Option<rune::Pixels>,
    pub at: std::time::Instant,
    section: Section,
    index: usize,
}

#[derive(Default)]
pub(super) struct Workspace {
    pub closed: Vec<Closed>,
    pub folded: BTreeSet<String>,
    pub panel: Option<Panel>,
    pub input: TextEdit,
    pub dark: Option<bool>,
}

impl Tab {
    pub(super) fn title(&self) -> &str {
        match self.snapshot.title.as_str() {
            "" if !matches!(self.snapshot.url.as_str(), "" | "about:blank") => &self.snapshot.url,
            "" => "New tab",
            title => title,
        }
    }
}

impl Workspace {
    pub fn remember(&mut self, tab: &Tab, index: usize) {
        let url = &tab.snapshot.url;
        if !["http://", "https://", "file://", "ipfs://", "ipns://"]
            .iter()
            .any(|prefix| url.starts_with(prefix))
        {
            return;
        }
        self.closed.insert(
            0,
            Closed {
                id: tab.id,
                at: std::time::Instant::now(),
                title: tab.title().into(),
                favicon: tab.favicon.clone(),
                url: url.clone(),
                section: tab.section.clone(),
                index,
            },
        );
        self.closed.truncate(25);
    }

    pub fn expand(&mut self, section: &Section) {
        if let Section::Group(name) = section {
            self.folded.remove(name);
        }
    }
}

impl Browser {
    pub(super) fn sidebar_width(&self) -> f32 {
        if self.wide_sidebar_open.is_some() {
            206.0
        } else {
            245.0
        }
    }

    pub(super) fn show_panel(&mut self, panel: Panel, tx: &mut Tx) {
        let value = match self.tab().map(|tab| &tab.section) {
            Some(Section::Group(name)) if panel == Panel::Organize => name.as_str(),
            _ => "",
        };
        self.workspace.input = TextEdit::new(value);
        self.workspace.panel = Some(panel);
        if panel == Panel::Menu {
            tx.focus("console-toggle", false)
        } else {
            tx.focus("workspace-input", true);
        }
    }

    pub(super) fn organize(&mut self, section: Section, tx: &mut Tx) {
        self.workspace.panel = None;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let id = tab.id;
        self.workspace.expand(&tab.section);
        tab.section = section;
        self.workspace.expand(&tab.section);
        // Keep keyboard traversal in the same order as the sidebar.
        self.tabs.sort_by(|a, b| a.section.cmp(&b.section));
        self.active = self.tabs.iter().position(|t| t.id == id).unwrap();
        self.reveal_tab(tx);
    }

    pub(super) fn reopen(&mut self, id: u64, tx: &mut Tx) {
        let Some(i) = self.workspace.closed.iter().position(|t| t.id == id) else {
            return;
        };
        let entry = self.workspace.closed.remove(i);
        self.add_tab(entry.url);
        let tab = self.tabs.remove(self.active);
        self.active = entry.index.min(self.tabs.len());
        self.tabs.insert(self.active, tab);
        self.organize(entry.section, tx);
        tx.focus("page", false);
    }
}
