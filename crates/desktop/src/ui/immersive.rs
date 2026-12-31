//! Immersive mode keeps the normal sidebar preference and overlays controls on the page.
use super::{chrome, Browser, Panel};
use rune::{el, ChromeInsets, Color, El, Transition, Tx};
use std::time::Duration;

const EDGE: f32 = 6.0;
const DWELL: Duration = Duration::from_millis(60);

#[derive(Default)]
pub(super) struct Edges {
    top: bool,
    left: bool,
    // Keep a sidebar requested from the toolbar open while crossing into it.
    from_toolbar: bool,
}

impl Browser {
    pub(super) fn toggle_immersive(&mut self, tx: &mut Tx) {
        if self.immersive.take().is_none() {
            self.immersive = Some(Edges::default());
            self.console_open = false;
        }
        self.address.focused = false;
        tx.focus("page", false);
        self.reveal_tab(tx);
    }

    pub(super) fn sidebar_visible(&self) -> bool {
        self.immersive
            .as_ref()
            .map_or(self.sidebar_open, |edges| edges.left || edges.from_toolbar)
    }

    pub(super) fn toggle_sidebar(&mut self, tx: &mut Tx) {
        if let Some(edges) = &mut self.immersive {
            edges.from_toolbar = !edges.from_toolbar;
        } else {
            self.sidebar_open = !self.sidebar_open;
        }
        self.reveal_tab(tx);
    }
}

impl Edges {
    pub(super) fn overlays(
        &self,
        root: El,
        state: &Browser,
        chrome: &chrome::Chrome,
        insets: ChromeInsets,
    ) -> El {
        let top = self.top
            || self.from_toolbar
            || state.address.focused
            || state.workspace.panel == Some(Panel::Menu);
        let left = state.sidebar_visible();
        // Keep the same hover region as it expands. Hidden strips only observe hover,
        // so a click or drag at the very edge still belongs to the document.
        let mut toolbar = el()
            .key("top-edge")
            .absolute(0.0, 0.0)
            .w_full()
            .h(if top { chrome::TOOLBAR_HEIGHT } else { EDGE })
            .on_hover_change(|s: &mut Browser, inside, _| {
                if let Some(edges) = &mut s.immersive {
                    edges.top = inside;
                    if !inside && !edges.left {
                        edges.from_toolbar = false;
                    }
                }
            })
            .hover_delays(if top { Duration::ZERO } else { DWELL }, DWELL);
        if top {
            toolbar = toolbar.child(
                surface(chrome)
                    .key("toolbar-overlay")
                    .w_full()
                    .h_full()
                    .px(10.0)
                    .child(chrome.toolbar(state, insets)),
            );
        }
        let y = if top {
            chrome::TOOLBAR_HEIGHT
        } else if left {
            0.0
        } else {
            EDGE
        };
        let mut sidebar = el()
            .key("left-edge")
            .pin(Some(0.0), Some(y), None, Some(0.0))
            .w(if left {
                state.sidebar_width() + 20.0
            } else {
                EDGE
            })
            .on_hover_change(|s: &mut Browser, inside, tx| {
                if let Some(edges) = &mut s.immersive {
                    edges.left = inside;
                    if inside {
                        s.reveal_tab(tx);
                    } else if !edges.top {
                        edges.from_toolbar = false;
                    }
                }
            })
            .hover_delays(if left { Duration::ZERO } else { DWELL }, DWELL);
        if left {
            sidebar = sidebar.child(
                surface(chrome)
                    .key("sidebar-overlay")
                    .w_full()
                    .h_full()
                    .padding(10.0)
                    .pt(10.0 + (insets.height - y).max(0.0))
                    .child(chrome.sidebar(state)),
            );
        }
        root.child(sidebar).child(toolbar)
    }
}

fn surface(chrome: &chrome::Chrome) -> El {
    el().gradient(chrome.top, chrome.bottom)
        .shadow(4.0, 16.0, Color::BLACK.alpha(0.22))
        .transition(Transition::opacity())
        .on_press(|_: &mut Browser| {})
}
