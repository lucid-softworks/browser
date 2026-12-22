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
fn overflowing_sidebar_reveals_the_active_tab_at_minimum_window_size() {
    let mut runtime = app()
        .init(|| Browser::new("about:blank".into(), true))
        .headless_runtime((640.0, 400.0), Env::new(true, 1.0));
    settle(&mut runtime);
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
fn extension_action_opens_an_interactive_popup_and_restores_the_page() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-popup-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Example","version":"1","manifest_version":3,"action":{"default_popup":"panel.html"}}"#).unwrap();
    std::fs::write(root.join("panel.html"),r#"<button style="position:absolute;left:0;top:0;width:300px;height:340px">Test</button><script src="panel.js"></script>"#).unwrap();
    std::fs::write(
        root.join("panel.js"),
        "document.querySelector('button').onclick=()=>chrome.action.setBadgeText({text:'OK'})",
    )
    .unwrap();
    app.state.send(Command::LoadFixture(root.clone()));
    settle(&mut app);
    let full_width = app.state.viewport.0;
    click(&mut app, "extension-0");
    assert!(app.state.tab().unwrap().snapshot.popup.is_some());
    assert_eq!(app.state.viewport.0, full_width);
    assert!(app.find("page").unwrap().0 < app.find("extension-popup").unwrap().0);
    click(&mut app, "extension-popup");
    assert_eq!(
        app.state.tab().unwrap().snapshot.actions[0].1,
        "Example (OK)"
    );
    click(&mut app, "close-popup");
    assert!(app.state.tab().unwrap().snapshot.popup.is_none());
    assert_eq!(app.state.viewport.0, full_width);
    assert_eq!(app.state.tab().unwrap().snapshot.url, "about:blank");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_review_requires_all_pages_and_explicit_consent() {
    let mut app = runtime(1.);
    for allow in [false, true] {
        let (reply, answer) = std::sync::mpsc::channel();
        app.state.review = Some(crate::platform::Review::new(
            &vec!["Access".into(); 7],
            reply,
        ));
        app.state.console_open = true;
        app.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        settle(&mut app);
        assert!(app.find("approve-extension").is_none());
        assert!(answer.try_recv().is_err());
        if allow {
            click(&mut app, "next-permissions");
            click(&mut app, "previous-permissions");
            click(&mut app, "next-permissions");
            click(&mut app, "approve-extension");
        } else {
            click(&mut app, "deny-extension");
        }
        assert_eq!(answer.try_recv().unwrap(), allow);
        assert!(app.find("extension-review").is_none());
    }
}

#[test]
fn extension_manages_real_tabs_and_rejects_local_urls() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-tabs-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Tabs","version":"1","manifest_version":3,"action":{},"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(
        root.join("worker.js"),
        r#"
        chrome.action.onClicked.addListener(async () => {
            try {
                await chrome.tabs.create({url:"file:///etc/example"});
                return;
            } catch (_) {}
            const tab = await chrome.tabs.create({active:false});
            if (tab.active) return;
            const changed = await chrome.tabs.update(tab.id,{active:true});
            if (!changed.active) return;
            const moved=await chrome.tabs.move(tab.id,{index:0});
            if(moved.index!==0) return;
            await chrome.tabs.reload(tab.id);
            await chrome.tabs.remove(tab.id);
            chrome.action.setTitle({title:"Done"});
        });
    "#,
    )
    .unwrap();
    let ext = engine::Extension::load(&root).unwrap();
    app.state.installed.push(ext.clone());
    app.state.send(Command::Enable(ext));
    settle(&mut app);
    click(&mut app, "extension-0");
    for _ in 0..60 {
        settle(&mut app);
        if app.state.tabs.len() == 1 && app.state.tabs[0].snapshot.actions[0].1 == "Done" {
            break;
        }
    }
    assert_eq!(app.state.next_id, 3);
    assert_eq!(app.state.tabs.len(), 1);
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "Done");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_shortcut_requests_optional_access_through_browser_ui() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-consent-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Access","version":"1","manifest_version":3,"action":{},"optional_permissions":["tabs"],"commands":{"ask":{"suggested_key":{"default":"Ctrl+Shift+Y"}}},"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(
        root.join("worker.js"),
        r#"
        chrome.commands.onCommand.addListener(async () => {
            const granted=await chrome.permissions.request({permissions:["tabs"]});
            const enabled=await chrome.permissions.contains({permissions:["tabs"]});
            chrome.action.setTitle({title:granted+"/"+enabled});
        });
    "#,
    )
    .unwrap();
    app.state.send(Command::LoadFixture(root.clone()));
    settle(&mut app);
    for (key, expected) in [
        ("deny-extension", "false/false"),
        ("approve-extension", "true/true"),
    ] {
        app.key(KeyEvent {
            key: Key::Command('y'),
            mods: Mods {
                ctrl: true,
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        for _ in 0..30 {
            settle(&mut app);
            if app.find(key).is_some() {
                break;
            }
        }
        click(&mut app, key);
        for _ in 0..30 {
            settle(&mut app);
            if app.state.tabs[0].snapshot.actions[0].1 == expected {
                break;
            }
        }
        assert_eq!(app.state.tabs[0].snapshot.actions[0].1, expected);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_traverses_tab_history() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-ext-history-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"History","version":"1","manifest_version":3,"action":{},"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(
        root.join("worker.js"),
        r#"
        let back=true;
        chrome.action.onClicked.addListener(tab=>{
            if (back) chrome.tabs.goBack(tab.id);
            else chrome.tabs.goForward(tab.id);
            back=!back;
        });
    "#,
    )
    .unwrap();
    app.state.send(Command::LoadFixture(root.clone()));
    let page = Page::new();
    navigate(&mut app, &page);
    for expected in ["about:blank", &page.url] {
        click(&mut app, "extension-0");
        for _ in 0..30 {
            settle(&mut app);
            if app.state.tabs[0].snapshot.url == expected {
                break;
            }
        }
        assert_eq!(app.state.tabs[0].snapshot.url, expected);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_menu_and_devtools_panel_run_in_native_controls() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>Example</body>").unwrap();
    });
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-menu-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    for (name, text) in [
        (
            "manifest.json",
            r#"{"name":"Menus","version":"1","manifest_version":3,"action":{},"permissions":["contextMenus"],"background":{"service_worker":"worker.js"},"devtools_page":"tools.html"}"#,
        ),
        (
            "worker.js",
            r#"chrome.contextMenus.create({id:"example",contexts:["page"],title:"Run action"});
            chrome.contextMenus.create({id:"links",contexts:["link"],title:"Links only"});
            chrome.contextMenus.onClicked.addListener((info,tab)=>chrome.action.setTitle({title:info.menuItemId+"/"+tab.id}));"#,
        ),
        ("tools.html", r#"<script src="tools.js"></script>"#),
        (
            "tools.js",
            r#"chrome.devtools.panels.create("Inspector","","panel.html",panel=>{
            panel.onHidden.addListener(()=>chrome.action.setTitle({title:"hidden"}));
        })"#,
        ),
        (
            "panel.html",
            r#"<body>Inspector<script src="panel.js"></script></body>"#,
        ),
        (
            "panel.js",
            r#"chrome.action.setTitle({title:"panel/"+chrome.devtools.inspectedWindow.tabId})"#,
        ),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    app.state.send(Command::LoadFixture(root.clone()));
    app.state.send(Command::Navigate(url));
    settle(&mut app);
    server.join().unwrap();
    app.state.send(Command::Mouse {
        kind: "contextmenu".into(),
        x: 60.,
        y: 40.,
    });
    settle(&mut app);
    assert_eq!(app.state.tabs[0].snapshot.menu, ["Run action"]);
    click(&mut app, "extension-menu-0");
    for _ in 0..30 {
        settle(&mut app);
        if app.state.tabs[0].snapshot.actions[0].1 == "example/1" {
            break;
        }
    }
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "example/1");
    click(&mut app, "console-toggle");
    click(&mut app, "devtools-panel-0-0");
    assert!(app.state.tabs[0].snapshot.popup.is_some());
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "panel/1");
    click(&mut app, "close-popup");
    for _ in 0..30 {
        settle(&mut app);
        if app.state.tabs[0].snapshot.actions[0].1 == "hidden" {
            break;
        }
    }
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "hidden");
    click(&mut app, "console-toggle");
    assert!(app.state.tabs[0].snapshot.panels.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn notification_button_and_side_panel_use_real_desktop_controls() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-controls-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    for (name, text) in [
        (
            "manifest.json",
            r#"{"name":"Controls","version":"1","manifest_version":3,"action":{},"permissions":["sidePanel","notifications"],"side_panel":{"default_path":"view.html"},"background":{"service_worker":"worker.js"}}"#,
        ),
        (
            "worker.js",
            r#"
            chrome.notifications.onButtonClicked.addListener((id,n)=>chrome.action.setTitle({title:id+"/"+n}));
            chrome.action.setIcon({imageData:{width:1,height:1,data:[1,2,3,255]}});
            chrome.action.setBadgeBackgroundColor({color:'#abcdef'});
            chrome.notifications.create("notice",{type:"progress",progress:10,title:"Title",message:"Hello",buttons:[{title:"Read"}]});
            chrome.notifications.update("notice",{progress:75,contextMessage:"Working"});
            chrome.sidePanel.setPanelBehavior({openPanelOnActionClick:true});
            chrome.sidePanel.onClosed.addListener(()=>chrome.action.setTitle({title:"closed"}));"#,
        ),
        (
            "view.html",
            r#"<body>Panel<script src="view.js"></script></body>"#,
        ),
        ("view.js", r#"chrome.action.setTitle({title:"panel"})"#),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    app.state.send(Command::LoadFixture(root.clone()));
    settle(&mut app);
    let snapshot = &app.state.tabs[0].snapshot;
    assert_eq!(snapshot.notice.as_ref().unwrap().progress, Some(75));
    assert_eq!(snapshot.actions[0].2.background, [171, 205, 239, 255]);
    assert_eq!(
        &snapshot.actions[0].2.icon.as_ref().unwrap()[..4],
        &[1, 2, 3, 255]
    );
    click(&mut app, "notification-button-0");
    for _ in 0..25 {
        settle(&mut app);
        if app.state.tabs[0].snapshot.actions[0].1 == "notice/0" {
            break;
        }
    }
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "notice/0");
    assert!(app.find("extension-notification").is_none());
    click(&mut app, "extension-0");
    assert!(app.state.tabs[0].snapshot.side);
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "panel");
    click(&mut app, "reload");
    assert!(app.state.tabs[0].snapshot.side);
    click(&mut app, "close-popup");
    for _ in 0..25 {
        settle(&mut app);
        if app.state.tabs[0].snapshot.actions[0].1 == "closed" {
            break;
        }
    }
    assert_eq!(app.state.tabs[0].snapshot.actions[0].1, "closed");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_pins_tabs_and_zooms_the_rendered_viewport() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-zoom-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Zoom","version":"1","manifest_version":3,"action":{},"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(
        root.join("worker.js"),
        r#"
        let observed=0;
        chrome.tabs.onZoomChange.addListener(e=>observed=e.newZoomFactor);
        chrome.action.onClicked.addListener(async()=>{
            const tab=await chrome.tabs.create({pinned:true});
            const [pinned]=await chrome.tabs.query({pinned:true,index:0});
            if(pinned.id!==tab.id) return;
            await chrome.tabs.setZoom(tab.id,2);
            const factor=await chrome.tabs.getZoom(tab.id);
            try{await chrome.tabs.setZoom(tab.id,-1);return;}catch(_){}
            chrome.action.setTitle({title:[factor,observed].join("/")});
        });
    "#,
    )
    .unwrap();
    let ext = engine::Extension::load(&root).unwrap();
    app.state.installed.push(ext.clone());
    app.state.send(Command::Enable(ext));
    settle(&mut app);
    click(&mut app, "extension-0");
    for _ in 0..90 {
        settle(&mut app);
        if app
            .state
            .tab()
            .unwrap()
            .snapshot
            .actions
            .first()
            .is_some_and(|a| a.1 == "2/2")
        {
            break;
        }
    }
    assert_eq!(app.state.active, 0);
    let tab = app.state.tab().unwrap();
    assert_eq!(tab.snapshot.actions[0].1, "2/2");
    assert!(tab.pinned);
    assert_eq!(tab.zoom, 2.);
    let Command::Viewport { width, scale, .. } = app.state.viewport_command(tab.zoom) else {
        unreachable!()
    };
    assert_eq!(scale, 2.);
    assert_eq!(width, app.state.viewport.0.div_ceil(2));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_groups_real_tabs_and_receives_group_events() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-groups-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Groups","version":"1","manifest_version":3,"action":{},"permissions":["tabGroups"],"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(root.join("worker.js"),r#"
        const groups=chrome.tabGroups,seen=[];
        groups.onCreated.addListener(g=>seen.push(g.color));
        groups.onMoved.addListener(g=>seen.push(g.title));
        groups.onUpdated.addListener(g=>seen.push(g.collapsed));
        chrome.action.onClicked.addListener(async original=>{
            try{
                await chrome.tabs.create({active:false});
                const end=await chrome.tabs.create({active:false});
                const groupId=await chrome.tabs.group({tabIds:[original.id,end.id]});
                await groups.update(groupId,{title:"Work",color:"blue",collapsed:true});
                await groups.move(groupId,{index:-1});
                const [group]=await groups.query({title:"W*",color:"blue"});
                const members=await chrome.tabs.query({groupId});
                if(group.id!==groupId || members.length!==2 || members[0].index!==1)throw Error("Group order");
                await chrome.tabs.ungroup(end.id);
                chrome.action.setTitle({title:seen.join("/")});
            }catch(e){chrome.action.setTitle({title:String(e)});}
        });
    "#).unwrap();
    let ext = engine::Extension::load(&root).unwrap();
    app.state.installed.push(ext.clone());
    app.state.send(Command::Enable(ext));
    settle(&mut app);
    click(&mut app, "extension-0");
    for _ in 0..100 {
        settle(&mut app);
        if app
            .state
            .tab()
            .unwrap()
            .snapshot
            .actions
            .first()
            .is_some_and(|a| a.1 != "Groups")
        {
            break;
        }
    }
    assert_eq!(
        app.state.tab().unwrap().snapshot.actions[0].1,
        "grey/true/Work"
    );
    let id = app.state.tabs[1].group.unwrap();
    assert!(app.state.tabs[2].group.is_none());
    click(&mut app, &format!("group-{id}"));
    assert_eq!(app.state.groups[&id]["collapsed"], false);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_omnibox_routes_only_keyword_queries() {
    let mut app = runtime(1.);
    let root = std::env::temp_dir().join(format!("browser-omnibox-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Search","version":"1","manifest_version":3,"action":{},"omnibox":{"keyword":"docs"},"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(root.join("worker.js"),r#"
        const api=chrome.omnibox;
        let count=0;
        api.setDefaultSuggestion({description:"Look up %s"});
        api.onInputStarted.addListener(()=>count++);
        api.onInputChanged.addListener((text,suggest)=>suggest([{content:text+"!",description:"<match>"+text+"</match>",deletable:true}]));
        api.onInputEntered.addListener((text,mode)=>chrome.action.setTitle({title:[count,text,mode].join("/")}));
    "#).unwrap();
    let ext = engine::Extension::load(&root).unwrap();
    app.state.installed.push(ext.clone());
    app.state.send(Command::Enable(ext.clone()));
    settle(&mut app);
    for query in ["other private", "docs hello", "docs click"] {
        app.key(KeyEvent {
            key: Key::Command('l'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        settle(&mut app);
        app.paste(query);
        settle(&mut app);
        if query.starts_with("other") {
            assert!(app.find("suggestion-0").is_none());
            continue;
        }
        for _ in 0..80 {
            settle(&mut app);
            if app.find("suggestion-1").is_some() {
                break;
            }
        }
        assert!(app.find("suggestion-1").is_some());
        let expected = if query.ends_with("hello") {
            key(&mut app, Key::Down);
            key(&mut app, Key::Enter);
            "1/hello!/currentTab"
        } else {
            click(&mut app, "suggestion-1");
            "2/click!/currentTab"
        };
        for _ in 0..80 {
            settle(&mut app);
            if ext.action_label().as_deref() == Some(expected) {
                break;
            }
        }
        assert_eq!(ext.action_label().as_deref(), Some(expected));
        assert_eq!(app.state.address.text, "about:blank");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn extension_sharing_requires_a_native_choice_and_can_be_stopped() {
    use std::time::{Duration, Instant};

    // The capture worker ticks on a wall clock independently of Rune's virtual frames.
    fn wait_for(app: &mut Runtime<Browser>, ready: impl Fn(&Browser) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            settle(app);
            if ready(&app.state) || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        for line in BufReader::new(&stream).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><link rel=icon href='data:,'></head><body>Shared</body></html>").unwrap();
    });
    let root = std::env::temp_dir().join(format!("browser-share-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("manifest.json"),r#"{"name":"Share","version":"1","manifest_version":3,"action":{},"permissions":["desktopCapture"],"background":{"service_worker":"worker.js"}}"#).unwrap();
    std::fs::write(root.join("worker.js"),r#"
      chrome.action.onClicked.addListener(()=>{
        chrome.desktopCapture.chooseDesktopMedia(["tab"],async(key,info)=>{
          if(!key) return chrome.action.setTitle({title:"declined"});
          if(info.canRequestAudioTrack || chrome.tabCapture) return;
          const stream=await navigator.mediaDevices.getUserMedia({video:{mandatory:{chromeMediaSource:"desktop",chromeMediaSourceId:key}}});
          const track=stream.getVideoTracks()[0];
          track.onended=()=>chrome.action.setTitle({title:"ended"});
          const reader=new MediaStreamTrackProcessor({track}).readable.getReader();
          const {value}=await reader.read();
          if(value.displayWidth>0) chrome.action.setTitle({title:"live"});
        });
      });
    "#).unwrap();
    let mut app = runtime(1.);
    let ext = engine::Extension::load(&root).unwrap();
    app.state.send(Command::Enable(ext.clone()));
    app.state.send(Command::Navigate(url));
    settle(&mut app);
    thread.join().unwrap();
    for (key, expected) in [
        ("deny-extension", "declined"),
        ("share-tab", "live"),
        ("stop-recording", "ended"),
    ] {
        if key != "stop-recording" {
            click(&mut app, "extension-0");
            wait_for(&mut app, |state| state.review.is_some());
            assert!(app.state.review.is_some(), "capture chooser did not open");
            assert!(app.find("stop-recording").is_none());
            assert!(app.find("share-screen").is_none());
            while app.find("next-permissions").is_some() {
                click(&mut app, "next-permissions");
            }
        }
        click(&mut app, key);
        wait_for(&mut app, |state| {
            ext.action_label().as_deref() == Some(expected)
                && state.tab().unwrap().snapshot.recording == (expected == "live")
        });
        assert_eq!(ext.action_label().as_deref(), Some(expected));
        assert_eq!(
            app.state.tab().unwrap().snapshot.recording,
            expected == "live"
        );
        settle(&mut app);
    }
    assert!(app.find("stop-recording").is_none());
    std::fs::remove_dir_all(root).unwrap();
}
