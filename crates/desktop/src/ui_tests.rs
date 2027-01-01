//! Exercise Rune's real layout, focus and input dispatch without a native window.
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::{app, Browser, Command};

fn runtime(scale: f32) -> Runtime<Browser> {
    let mut runtime = app()
        .init(|| Browser::new("about:blank".into(), true))
        .headless_runtime((1000.0, 700.0), Env::new(false, scale));
    settle(&mut runtime);
    runtime
}

fn settle(runtime: &mut Runtime<Browser>) {
    // A layout can enqueue a viewport update after poll; the following frame
    // synchronizes that update before consuming its snapshot. No timing sleeps.
    for _ in 0..3 {
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }
    assert!(runtime.state.status.is_none(), "{:?}", runtime.state.status);
}

fn click_at(runtime: &mut Runtime<Browser>, x: f32, y: f32) {
    runtime.pointer_move(x, y);
    runtime.pointer_down(x, y);
    runtime.frame(1.0 / 60.0);
    runtime.pointer_up(x, y);
    settle(runtime);
}

fn click(runtime: &mut Runtime<Browser>, key: &str) {
    let (x, y) = runtime.find(key).unwrap_or_else(|| panic!("missing {key}"));
    click_at(runtime, x, y);
}

fn key(runtime: &mut Runtime<Browser>, key: Key) {
    runtime.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    settle(runtime);
}

struct Page {
    path: PathBuf,
    url: String,
}

impl Page {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "browser-ui-{}-{}.html",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(
            &path,
            r#"<!doctype html><title>Portable input fixture</title><body>
            <button id="button" style="position:absolute;left:10px;top:10px;width:100px;height:40px">before</button>
            <input id="entry" style="position:absolute;left:10px;top:70px;width:180px;height:30px">
            <script>
                var clicks = 0;
                document.getElementById('button').onclick = function () {
                    clicks++;
                    this.textContent = 'clicked';
                };
            </script>"#,
        )
        .unwrap();
        let absolute = path
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let absolute = absolute.strip_prefix("//?/").unwrap_or(&absolute);
        let url = format!("file:///{}", absolute.trim_start_matches('/'));
        Self { path, url }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn navigate(runtime: &mut Runtime<Browser>, page: &Page) {
    // Command-L exercises the app shortcut and selects the existing URL;
    // paste and Enter then travel through Rune's text editor and submit hook.
    runtime.key(KeyEvent {
        key: Key::Command('l'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    settle(runtime);
    runtime.paste(page.url.clone());
    settle(runtime);
    assert_eq!(runtime.state.address.text, page.url);
    key(runtime, Key::Enter);
    let snapshot = &runtime.state.tab().unwrap().snapshot;
    assert_eq!(snapshot.url, page.url);
    assert_eq!(snapshot.title, "Portable input fixture");
    assert!(!snapshot.loading);
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
}

fn evaluate(runtime: &mut Runtime<Browser>, expression: &str) -> String {
    // Inspection only: page interaction itself uses Rune's input callbacks.
    runtime.state.tabs[runtime.state.active].console.clear();
    runtime.state.send(Command::Eval(expression.into()));
    settle(runtime);
    runtime.state.tab().unwrap().console.last().unwrap().clone()
}

#[test]
fn favicon_follows_the_document_and_is_retained_when_closed() {
    let page = Page::new();
    std::fs::write(&page.path, r#"<title>Portable input fixture</title>
        <link rel="shortcut ICON" href="data:image/svg+xml,%3Csvg viewBox='0 0 10 10'%3E%3Crect width='10' height='10' fill='red'/%3E%3C/svg%3E">"#).unwrap();
    let mut rt = runtime(1.0);
    navigate(&mut rt, &page);
    let start = std::time::Instant::now();
    while rt.state.tab().unwrap().favicon.is_none() {
        assert!(start.elapsed().as_secs() < 10, "missing favicon");
        settle(&mut rt);
    }
    let tab = rt.state.tab().unwrap();
    let id = tab.id;
    let icon = tab.snapshot.favicon.as_ref().unwrap();
    assert_eq!((icon.width, icon.height), (32, 32));
    assert_eq!(&icon.rgba[0..4], &[255, 0, 0, 255]);
    click(&mut rt, &format!("close-{id}"));
    assert_eq!(
        rt.state.workspace.closed[0]
            .favicon
            .as_ref()
            .unwrap()
            .size(),
        (32, 32)
    );
    assert!(rt.state.tab().unwrap().favicon.is_none());
}

#[test]
fn tab_buttons_activate_close_and_keep_one_tab_open() {
    let mut runtime = runtime(1.0);
    let first = runtime.state.tabs[0].id;
    click(&mut runtime, "new-tab");
    assert_eq!(runtime.state.tabs.len(), 2);
    assert_eq!(runtime.state.active, 1);
    let second = runtime.state.tabs[1].id;

    click(&mut runtime, &format!("activate-{first}"));
    assert_eq!(runtime.state.tab().unwrap().id, first);
    click(&mut runtime, &format!("close-{second}"));
    assert_eq!(runtime.state.tabs.len(), 1);
    assert_eq!(runtime.state.tab().unwrap().id, first);

    click(&mut runtime, &format!("close-{first}"));
    assert_eq!(runtime.state.tabs.len(), 1);
    assert_ne!(runtime.state.tab().unwrap().id, first);
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, "about:blank");
}

#[test]
fn address_submission_loads_a_page_and_updates_navigation_controls() {
    let page = Page::new();
    let mut runtime = runtime(1.0);
    navigate(&mut runtime, &page);
    assert!(runtime.state.tab().unwrap().snapshot.frame.is_some());
    assert!(runtime.state.tab().unwrap().snapshot.can_back);

    click(&mut runtime, "back");
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, "about:blank");
    assert!(runtime.state.tab().unwrap().snapshot.can_forward);
    click(&mut runtime, "forward");
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, page.url);
}

#[test]
fn tab_moves_through_page_controls_before_leaving_the_page() {
    let page = Page::new();
    let mut runtime = runtime(1.0);
    navigate(&mut runtime, &page);
    key(&mut runtime, Key::Tab);
    assert_eq!(
        evaluate(&mut runtime, "document.activeElement.id"),
        "button"
    );
    key(&mut runtime, Key::Tab);
    assert_eq!(evaluate(&mut runtime, "document.activeElement.id"), "entry");
    key(&mut runtime, Key::Tab);
    assert!(runtime.state.address.focused);
}

#[test]
fn page_pointer_and_keyboard_callbacks_use_hidpi_coordinates() {
    let page = Page::new();
    let mut runtime = runtime(2.0);
    navigate(&mut runtime, &page);
    let frame = runtime
        .state
        .tab()
        .unwrap()
        .snapshot
        .frame
        .as_ref()
        .unwrap();
    assert_eq!(frame.width, runtime.state.viewport.0 * 2);
    assert_eq!(frame.height, runtime.state.viewport.1 * 2);
    let (rect, _) = runtime.presented("page").unwrap();

    // Runtime input is logical points. The page worker receives device pixels.
    // These positions also catch forgetting to subtract the toolbar's origin.
    click_at(&mut runtime, rect[0] + 30.0, rect[1] + 25.0);
    assert_eq!(evaluate(&mut runtime, "clicks"), "1");
    assert_eq!(
        evaluate(
            &mut runtime,
            "document.getElementById('button').textContent"
        ),
        "clicked"
    );

    click_at(&mut runtime, rect[0] + 30.0, rect[1] + 85.0);
    assert!(runtime.state.tab().unwrap().snapshot.text_focus);
    key(&mut runtime, Key::Text("portable".into()));
    key(&mut runtime, Key::Backspace);
    runtime.paste("!".to_owned());
    settle(&mut runtime);
    assert_eq!(
        evaluate(&mut runtime, "document.getElementById('entry').value"),
        "portabl!"
    );
    key(&mut runtime, Key::Tab);
    assert!(
        !runtime
            .elements()
            .iter()
            .find(|element| element.key.as_deref() == Some("page"))
            .unwrap()
            .focused
    );
}

fn console_output(runtime: &Runtime<Browser>) -> String {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("console-output"))
        .unwrap()
        .text
        .unwrap_or_default()
}

#[test]
fn console_logs_and_drafts_follow_their_tab_and_reload_discards_old_results() {
    let mut runtime = runtime(1.0);
    let first = runtime.state.tabs[0].id;
    assert_eq!(evaluate(&mut runtime, "'first tab'"), "first tab");
    click(&mut runtime, "menu");
    click(&mut runtime, "console-toggle");
    click(&mut runtime, "console-input");
    runtime.paste("unfinished first draft");
    settle(&mut runtime);

    click(&mut runtime, "new-tab");
    assert!(console_output(&runtime).is_empty());
    assert!(runtime.state.tab().unwrap().console_input.text.is_empty());
    let background = runtime.state.tabs[0].worker.as_ref().unwrap();
    assert!(background.send(Command::Eval("'background first tab'".into())));
    assert!(background.synchronize(std::time::Duration::from_secs(15)));
    assert_eq!(evaluate(&mut runtime, "'second tab'"), "second tab");
    assert_eq!(console_output(&runtime), "second tab");

    click(&mut runtime, &format!("activate-{first}"));
    assert_eq!(console_output(&runtime), "first tab\nbackground first tab");
    assert_eq!(
        runtime.state.tab().unwrap().console_input.text,
        "unfinished first draft"
    );
    let document_id = runtime.state.tab().unwrap().snapshot.document_id;
    // Both commands complete before the next UI poll. The old evaluation result is
    // still in the mailbox, while the latest snapshot belongs to the reloaded page.
    runtime.state.send(Command::Eval("'stale result'".into()));
    runtime.state.send(Command::Reload);
    settle(&mut runtime);
    assert_eq!(
        runtime.state.tab().unwrap().snapshot.document_id,
        document_id + 1
    );
    assert!(console_output(&runtime).is_empty());
    assert_eq!(evaluate(&mut runtime, "'after reload'"), "after reload");
    assert_eq!(console_output(&runtime), "after reload");
}

fn history_key(back: bool) -> KeyEvent {
    if cfg!(target_os = "macos") {
        KeyEvent {
            key: Key::Command(if back { '[' } else { ']' }),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        }
    } else {
        KeyEvent {
            key: if back { Key::Left } else { Key::Right },
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        }
    }
}

#[test]
fn browser_history_shortcuts_work_before_focused_editor_handling() {
    let page = Page::new();
    let mut runtime = runtime(1.0);
    navigate(&mut runtime, &page);
    click(&mut runtime, "address");
    assert!(runtime.state.address.focused);
    runtime.key(history_key(true));
    settle(&mut runtime);
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, "about:blank");
    assert_eq!(runtime.state.address.text, "about:blank");
    runtime.key(history_key(false));
    settle(&mut runtime);
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, page.url);

    // The console's editor has the same pre-editor shortcut routing.
    click(&mut runtime, "menu");
    click(&mut runtime, "console-toggle");
    click(&mut runtime, "console-input");
    runtime.paste("draft");
    settle(&mut runtime);
    runtime.key(history_key(true));
    settle(&mut runtime);
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, "about:blank");
    assert_eq!(runtime.state.tab().unwrap().console_input.text, "draft");
}

#[test]
fn browser_shortcuts_preserve_platform_word_editing() {
    let page = Page::new();
    let mut runtime = runtime(1.0);
    navigate(&mut runtime, &page);
    runtime.key(KeyEvent {
        key: Key::Command('l'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    settle(&mut runtime);
    runtime.paste("one two");
    settle(&mut runtime);
    runtime.key(KeyEvent {
        key: Key::Left,
        mods: Mods {
            alt: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            cmd: !cfg!(target_os = "macos"),
            ..Mods::default()
        },
    });
    settle(&mut runtime);
    assert_eq!(runtime.state.address.text, "one two");
    assert_eq!(runtime.state.address.focus, 4);
    assert_eq!(runtime.state.tab().unwrap().snapshot.url, page.url);
}

#[test]
fn collapsed_sidebar_returns_space_to_the_page_and_keeps_new_tab_available() {
    let mut runtime = runtime(1.0);
    let width = runtime.state.viewport.0;
    click(&mut runtime, "sidebar-toggle");
    assert!(runtime.find("tabs").is_none());
    assert!(runtime.state.viewport.0 > width);
    click(&mut runtime, "new-tab");
    assert!(runtime.state.address.focused);
    assert_eq!(runtime.state.tabs.len(), 2);
    click(&mut runtime, "sidebar-toggle");
    assert_eq!(runtime.state.viewport.0, width);
    click(&mut runtime, "activate-1");
    assert_eq!(runtime.state.active, 0);
}

#[test]
fn narrow_windows_collapse_once_and_restore_the_wide_sidebar_preference() {
    let mut runtime = runtime(2.0);
    let resize = |runtime: &mut Runtime<Browser>, width| {
        runtime.set_viewport((width, 480.0), 2.0);
        settle(runtime);
    };
    resize(&mut runtime, 800.0);
    assert!(runtime.find("tabs").is_some());
    resize(&mut runtime, 799.0);
    assert!(runtime.find("tabs").is_none());
    assert_eq!(runtime.state.viewport.0, 799 - 16);
    click(&mut runtime, "new-tab");
    click(&mut runtime, "sidebar-toggle");
    resize(&mut runtime, 680.0);
    assert!(runtime.find("tabs").is_some());
    click(&mut runtime, "sidebar-toggle");
    resize(&mut runtime, 800.0);
    assert!(runtime.find("tabs").is_some());
    click(&mut runtime, "sidebar-toggle");
    resize(&mut runtime, 640.0);
    resize(&mut runtime, 1000.0);
    assert!(runtime.find("tabs").is_none());
}

#[test]
fn overflowing_sidebar_reveals_the_active_tab_at_minimum_window_size() {
    let mut runtime = app()
        .init(|| Browser::new("about:blank".into(), true))
        .headless_runtime((640.0, 400.0), Env::new(true, 1.0));
    settle(&mut runtime);
    assert!(runtime.find("tabs").is_none());
    click(&mut runtime, "sidebar-toggle");
    for _ in 0..9 {
        click(&mut runtime, "new-tab");
    }
    let (list, _) = runtime.presented("tabs").unwrap();
    let (tab, _) = runtime.presented("tab-10").unwrap();
    assert!(
        tab[1] + tab[3] <= list[1] + list[3] + 1.0,
        "{tab:?} outside {list:?}"
    );
    runtime.key(KeyEvent {
        key: Key::Tab,
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    settle(&mut runtime);
    assert_eq!(runtime.state.active, 0);
    let (first, _) = runtime.presented("tab-1").unwrap();
    assert!(first[1] >= list[1] - 1.0);
}

#[test]
fn new_tab_search_is_local_to_each_tab_and_history_restores_it() {
    let mut runtime = runtime(1.0);
    assert!(runtime.find("start-search").is_none());
    click(&mut runtime, "new-tab");
    let id = runtime.state.tab().unwrap().id;
    assert!(runtime.state.address.text.is_empty());
    click(&mut runtime, "start-search");
    key(&mut runtime, Key::Enter);
    assert!(!runtime.state.tab().unwrap().snapshot.can_back);
    runtime.paste("two words");
    settle(&mut runtime);
    assert_eq!(runtime.state.tab().unwrap().search.text, "two words");
    click(&mut runtime, "new-tab");
    assert!(runtime.state.tab().unwrap().search.text.is_empty());
    click(&mut runtime, &format!("activate-{id}"));
    let page = Page::new();
    navigate(&mut runtime, &page);
    assert!(runtime.find("start-search").is_none());
    click(&mut runtime, "back");
    assert!(runtime.find("start-search").is_some());
    assert_eq!(runtime.state.tab().unwrap().search.text, "two words");
    assert!(runtime.state.address.text.is_empty());
    click(&mut runtime, "forward");
    assert_eq!(runtime.state.address.text, page.url);
}

#[test]
fn start_controls_fit_the_minimum_desktop_window() {
    for dark in [false, true] {
        let mut runtime = app()
            .init(|| Browser::new(String::new(), true))
            .headless_runtime((640.0, 400.0), Env::new(dark, 1.0));
        settle(&mut runtime);
        for left in [8.0, 224.0] {
            if left == 224.0 {
                click(&mut runtime, "sidebar-toggle");
            }
            for key in [
                "start-search",
                "shortcut-Google",
                "shortcut-Wikipedia",
                "shortcut-GitHub",
                "shortcut-YouTube",
            ] {
                let (x, y) = runtime.find(key).unwrap();
                assert!(
                    (left..632.0).contains(&x) && (52.0..376.0).contains(&y),
                    "{key} at {x}, {y}"
                );
            }
        }
    }
}

#[test]
fn network_panel_filters_selects_and_isolates_tabs_and_reloads() {
    let mut runtime = runtime(1.0);
    let page = Page::new();
    navigate(&mut runtime, &page);
    let first = runtime.state.tabs[0].id;
    key(&mut runtime, Key::Function(12));
    click(&mut runtime, "tools-network");
    click(&mut runtime, "request-0");
    assert!(runtime.find("network-details").is_some());
    click(&mut runtime, "network-response");
    let body = runtime
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("response-body"))
        .unwrap()
        .text
        .unwrap();
    assert!(body.contains("<title>Portable input fixture</title>"));
    click(&mut runtime, "network-headers");
    assert!(runtime.find("response-body").is_none());
    click(&mut runtime, "network-filter");
    runtime.paste("no such request");
    settle(&mut runtime);
    assert!(runtime.find("request-0").is_none());
    assert!(runtime.find("network-details").is_none());
    click(&mut runtime, "new-tab");
    assert!(runtime.find("request-0").is_some());
    click(&mut runtime, "network-clear");
    assert!(runtime.find("request-0").is_none());
    runtime.state.send(Command::Reload);
    settle(&mut runtime);
    assert!(runtime.find("request-0").is_some());
    click(&mut runtime, &format!("activate-{first}"));
    assert!(runtime.find("request-0").is_none());
    click(&mut runtime, "tools-console");
    assert!(runtime.find("console-input").is_some());
}

#[test]
fn script_dialog_routes_actions_to_the_affected_tab() {
    let mut runtime = runtime(1.0);
    for (key, decision) in [
        ("script-wait", engine::ScriptDecision::Wait),
        ("script-stop", engine::ScriptDecision::Stop),
    ] {
        let (reply, rx) = std::sync::mpsc::channel();
        runtime.state.tabs[0].script_prompt = Some(reply);
        runtime.state.add_tab("about:blank".into());
        settle(&mut runtime);
        assert!(runtime.find("script-dialog").is_none());
        runtime.state.activate(0);
        settle(&mut runtime);
        click(&mut runtime, key);
        assert_eq!(rx.try_recv(), Ok(decision));
        assert!(runtime.find("script-dialog").is_none());
    }
}

#[test]
fn workspace_groups_and_search_reveal_a_folded_tab_in_focus_mode() {
    let mut rt = runtime(1.0);
    let page = Page::new();
    navigate(&mut rt, &page);
    click(&mut rt, "organize");
    rt.paste("Research");
    settle(&mut rt);
    key(&mut rt, Key::Enter);
    assert!(matches!(&rt.state.tabs[0].section, super::Section::Group(name) if name == "Research"));
    click(&mut rt, "new-tab");
    click(&mut rt, "group-0");
    assert!(rt.find("activate-1").is_none());
    click(&mut rt, "sidebar-toggle");
    click(&mut rt, "tab-search");
    rt.paste("PORTABLE");
    settle(&mut rt);
    assert!(rt.find("switch-2").is_none());
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.tab().unwrap().id, 1);
    assert!(!rt.state.sidebar_open);
    click(&mut rt, "sidebar-toggle");
    assert!(rt.find("activate-1").is_some());
}

#[test]
fn pinned_pages_reopen_in_place_and_blank_tabs_are_not_saved() {
    let mut rt = runtime(1.0);
    click(&mut rt, "new-tab");
    let page = Page::new();
    navigate(&mut rt, &page);
    click(&mut rt, "pin-tab");
    assert_eq!(rt.state.tabs[0].id, 2);
    assert_eq!(rt.state.active, 0);
    click(&mut rt, "close-2");
    click(&mut rt, "close-1");
    assert_eq!(rt.state.workspace.closed.len(), 1);
    click(&mut rt, "recent");
    click(&mut rt, "reopen-2");
    assert!(rt.state.workspace.closed.is_empty());
    assert_eq!(rt.state.active, 0);
    assert!(matches!(rt.state.tabs[0].section, super::Section::Pinned));
    assert_eq!(rt.state.tabs[0].snapshot.url, page.url);
    click(&mut rt, "pin-tab");
    assert!(matches!(
        rt.state.tab().unwrap().section,
        super::Section::Loose
    ));
}

#[test]
fn theme_toggle_and_search_do_not_resize_or_navigate_the_page() {
    let mut rt = runtime(1.0);
    let size = rt.state.viewport;
    click(&mut rt, "theme");
    assert!(rt.state.applied_environment.1);
    click(&mut rt, "find-tabs");
    assert!(rt.find("workspace-panel").is_some());
    key(&mut rt, Key::Escape);
    assert!(rt.find("workspace-panel").is_none());
    click(&mut rt, "theme");
    assert!(!rt.state.applied_environment.1);
    assert_eq!(rt.state.viewport, size);
    assert_eq!(rt.state.tabs.len(), 1);
}

#[test]
fn workspace_shortcuts_work_from_the_address_field() {
    let mut rt = runtime(1.0);
    let page = Page::new();
    navigate(&mut rt, &page);
    click(&mut rt, "close-1");
    click(&mut rt, "address");
    for (letter, shift) in [('t', true), ('k', false)] {
        rt.key(KeyEvent {
            key: Key::Command(letter),
            mods: Mods {
                cmd: true,
                shift,
                ..Mods::default()
            },
        });
        settle(&mut rt);
    }
    assert_eq!(rt.state.tab().unwrap().snapshot.url, page.url);
    assert!(rt.find("workspace-input").is_some());
    rt.paste("no-such-page");
    settle(&mut rt);
    key(&mut rt, Key::Enter);
    assert!(rt.find("workspace-input").is_some());
    assert_eq!(rt.state.tabs.len(), 2);
}

#[test]
fn desktop_workspace_matches_the_reference_geometry_in_both_themes() {
    for dark in [false, true] {
        let mut rt = app()
            .init(|| Browser::new(String::new(), true))
            .headless_runtime((1000.0, 763.0), Env::new(dark, 1.0));
        settle(&mut rt);
        let (page, _) = rt.presented("page").unwrap();
        assert_eq!(page, [265.0, 64.0, 725.0, 689.0]);
        let (row, _) = rt.presented("tab-1").unwrap();
        assert_eq!((row[2], row[3]), (245.0, 43.0));
        click(&mut rt, "tab-search");
        let (panel, _) = rt.presented("workspace-panel").unwrap();
        assert_eq!((panel[0], panel[1], panel[2]), (280.0, 120.0, 440.0));
        key(&mut rt, Key::Escape);
        click(&mut rt, "sidebar-toggle");
        let (expanded, _) = rt.presented("page").unwrap();
        assert_eq!(expanded, [10.0, 64.0, 980.0, 689.0]);
    }
}

#[test]
fn toolbar_only_reserves_space_for_window_controls_on_the_current_platform() {
    let mut rt = app()
        .init(|| Browser::new(String::new(), true))
        .headless_runtime((640.0, 400.0), Env::new(false, 1.0));
    settle(&mut rt);
    // A traffic-light preview can report a titlebar inset even with no caption buttons.
    rt.set_titlebar_inset(75.0);
    rt.set_chrome_insets(rune::ChromeInsets::default());
    settle(&mut rt);
    let (toggle, _) = rt.presented("sidebar-toggle").unwrap();
    let (page, _) = rt.presented("page").unwrap();
    let (address, _) = rt.presented("address").unwrap();
    assert_eq!(toggle[0], page[0]);

    let mut controls = rune::ChromeInsets::default();
    controls.leading = 75.0;
    controls.height = super::chrome::TOOLBAR_HEIGHT;
    rt.set_chrome_insets(controls);
    settle(&mut rt);
    let (inset_toggle, _) = rt.presented("sidebar-toggle").unwrap();
    let (inset_address, _) = rt.presented("address").unwrap();
    assert!(inset_toggle[0] >= controls.leading);
    assert!(address[2] > inset_address[2]);
    assert_eq!(address[2] - inset_address[2], inset_toggle[0] - toggle[0]);
}

fn immersive_key(rt: &mut Runtime<Browser>, letter: char, shift: bool) {
    rt.key(KeyEvent {
        key: Key::Command(letter),
        mods: Mods {
            cmd: true,
            shift,
            ..Mods::default()
        },
    });
    settle(rt);
}

fn hover(rt: &mut Runtime<Browser>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    for _ in 0..12 {
        rt.frame(1.0 / 60.0);
    }
    settle(rt);
}

#[test]
fn immersive_edges_overlay_the_page_and_preserve_input_and_sidebar_preference() {
    let mut rt = runtime(2.0);
    let page = Page::new();
    navigate(&mut rt, &page);
    click(&mut rt, "sidebar-toggle");
    click(&mut rt, "menu");
    click(&mut rt, "immersive-toggle");
    hover(&mut rt, 500.0, 300.0);
    assert!(rt.find("navigation").is_none());
    assert!(rt.find("tabs").is_none());
    let bounds = [0.0, 0.0, 1000.0, 700.0];
    assert_eq!(rt.presented("page").unwrap().0, bounds);
    hover(&mut rt, 500.0, 2.0);
    assert!(rt.find("address").is_some());
    hover(&mut rt, 500.0, 36.0);
    assert!(rt.find("address").is_some());
    assert_eq!(rt.presented("page").unwrap().0, bounds);
    hover(&mut rt, 2.0, 350.0);
    assert!(rt.find("navigation").is_none());
    assert!(rt.find("tabs").is_some());
    hover(&mut rt, 130.0, 220.0);
    assert!(rt.find("tabs").is_some());
    assert_eq!(rt.presented("page").unwrap().0, bounds);
    hover(&mut rt, 600.0, 450.0);
    assert!(rt.find("tabs").is_none());
    click_at(&mut rt, 30.0, 25.0);
    assert_eq!(evaluate(&mut rt, "clicks"), "1");
    immersive_key(&mut rt, 'f', true);
    assert!(rt.find("navigation").is_some());
    assert!(rt.find("tabs").is_none());
}

#[test]
fn immersive_address_focus_survives_pointer_exit_and_releases_on_escape_and_submit() {
    let mut rt = runtime(1.0);
    hover(&mut rt, 500.0, 350.0);
    immersive_key(&mut rt, 'f', true);
    immersive_key(&mut rt, 'l', false);
    assert!(rt.state.address.focused);
    hover(&mut rt, 400.0, 2.0);
    hover(&mut rt, 400.0, 300.0);
    rt.paste("draft");
    settle(&mut rt);
    assert_eq!(rt.state.address.text, "draft");
    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.address.text, "about:blank");
    assert!(rt.find("navigation").is_none());
    let page = Page::new();
    navigate(&mut rt, &page);
    assert!(rt.find("navigation").is_none());
    immersive_key(&mut rt, 't', false);
    assert!(rt.state.address.focused);
    assert!(rt.find("address").is_some());
}

#[test]
fn immersive_menu_remains_anchored_after_leaving_top_edge() {
    let mut rt = runtime(1.0);
    immersive_key(&mut rt, 'f', true);
    hover(&mut rt, 600.0, 1.0);
    click(&mut rt, "menu");
    hover(&mut rt, 860.0, 160.0);
    assert!(rt.find("menu").is_some());
    click(&mut rt, "immersive-toggle");
    assert!(rt.state.immersive.is_none());
    assert!(rt.find("tabs").is_some());
}

#[test]
fn immersive_toolbar_can_open_tabs_without_shifting_them_when_pointer_crosses() {
    let mut rt = runtime(1.0);
    immersive_key(&mut rt, 'f', true);
    hover(&mut rt, 400.0, 1.0);
    click(&mut rt, "sidebar-toggle");
    let bounds = rt.presented("sidebar-overlay").unwrap().0;
    hover(&mut rt, 150.0, 240.0);
    assert_eq!(rt.presented("sidebar-overlay").unwrap().0, bounds);
    hover(&mut rt, 700.0, 350.0);
    assert!(rt.find("tabs").is_none());
    assert!(rt.find("address").is_none());
    key(&mut rt, Key::Function(11));
    assert!(rt.state.immersive.is_some());
    hover(&mut rt, 1.0, 300.0);
    assert_eq!(rt.presented("sidebar-overlay").unwrap().0[1], 0.0);
    click(&mut rt, "new-tab");
    assert_eq!(rt.state.tabs.len(), 2);
    assert!(rt.state.address.focused);
}
