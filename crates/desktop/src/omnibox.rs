//! Only send the text after an explicit extension keyword and space.
use super::*;

#[derive(Default)]
pub(super) struct Input {
    pub(super) session: Option<engine::KeywordInput>,
    pub(super) selected: usize,
    rows: Vec<(String, String, bool)>,
}

impl Browser {
    pub(super) fn update_keyword(&mut self, editing: bool) -> bool {
        let previous = self.keyword.session.is_some();
        let query = self
            .address
            .text
            .split_once(' ')
            .filter(|(keyword, query)| {
                editing && self.review.is_none() && !keyword.is_empty() && query.len() <= 4096
            });
        let Some((keyword, query)) = query else {
            if previous {
                self.keyword = Input::default();
            }
            return previous;
        };
        if self
            .keyword
            .session
            .as_ref()
            .is_none_or(|s| s.keyword() != keyword)
        {
            let session = self
                .extensions()
                .find(|ext| ext.keyword() == Some(keyword))
                .and_then(|ext| ext.keyword_input(query));
            self.keyword = Input {
                session,
                ..Input::default()
            };
        }
        let Some(session) = &mut self.keyword.session else {
            return previous;
        };
        session.edit(query);
        let rows = session.suggestions();
        if rows == self.keyword.rows {
            return false;
        }
        if self.keyword.rows.first() != rows.first() || self.keyword.selected >= rows.len() {
            self.keyword.selected = 0;
        }
        self.keyword.rows = rows;
        true
    }
    fn restore_address(&mut self, tx: &mut Tx) {
        self.keyword = Input::default();
        self.address.replace_text(
            self.tab()
                .map(|t| t.snapshot.url.clone())
                .unwrap_or_default(),
        );
        tx.focus("page", false);
    }
    pub(super) fn accept_keyword(&mut self, index: usize, tx: &mut Tx) -> bool {
        let Some(row) = self.keyword.rows.get(index) else {
            return false;
        };
        let Some(session) = self.keyword.session.take() else {
            return false;
        };
        session.enter(row.0.clone());
        self.restore_address(tx);
        true
    }
    pub(super) fn keyword_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(session) = self.keyword.session.as_ref() else {
            return false;
        };
        let count = self.keyword.rows.len();
        match event.key {
            Key::Up => self.keyword.selected = (self.keyword.selected + count - 1) % count,
            Key::Down => self.keyword.selected = (self.keyword.selected + 1) % count,
            Key::Escape => self.restore_address(tx),
            Key::Delete if event.mods.shift => session.delete(self.keyword.selected),
            _ => return false,
        }
        true
    }
}
impl Input {
    pub(super) fn view(&self, dark: bool) -> El {
        let theme = tok::theme(dark);
        let mut list = col().w_full().fill(theme.bg).gap(2.);
        for (i, (content, description, _)) in self.rows.iter().enumerate() {
            let name = if description.is_empty() {
                content
            } else {
                description
            };
            let marker = if self.selected == i { "› " } else { "" };
            let title = format!(
                "{marker}Extension · {}",
                name.chars().take(120).collect::<String>()
            );
            list = list.child(
                button(
                    format!("suggestion-{i}"),
                    &title,
                    true,
                    dark,
                    move |s, tx| {
                        s.accept_keyword(i, tx);
                    },
                )
                .focusable(false)
                .on_drag(move |s: &mut Browser, drag, tx| match drag.phase {
                    Phase::Down => tx.focus("address", false),
                    Phase::Up if !drag.cancelled() && drag.dx.hypot(drag.dy) < 4. => {
                        s.accept_keyword(i, tx);
                    }
                    _ => {}
                }),
            );
        }
        list
    }
}
