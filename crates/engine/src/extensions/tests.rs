use super::*;
use crate::start_session;
#[test]
fn all_frames_match_independently_and_leave_page_unprivileged() {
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
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>Frame</body>").unwrap();
    });
    let ext = package(
        "frames",
        r#"[
        {"matches":["http://127.0.0.1/child"],"all_frames":true,"js":["a.js"]},
        {"matches":["http://127.0.0.1/child"],"js":["b.js"]}
    ]"#,
        &[
            ("a.js", "document.body.id = 'child';"),
            ("b.js", "document.body.id = 'wrong';"),
        ],
    )
    .unwrap();
    let mut doc = html::parse("<body><iframe src='/child'></iframe></body>");
    let path = runtime_fixture(
        "inject-frames",
        r#"{"name":"Inject","version":"1","manifest_version":3,"action":{},"permissions":["scripting","webNavigation"],"host_permissions":["http://127.0.0.1/*"],"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
    const events=[];
    for(const name of ["onBeforeNavigate","onCommitted","onDOMContentLoaded","onCompleted"]){
      chrome.webNavigation[name].addListener(d=>{if(d.frameId!==0)events.push(d);});
    }
    chrome.action.onClicked.addListener(async tab=>{
      try {
        const frames=await chrome.webNavigation.getAllFrames({tabId:tab.id});
        if(events.length!==4||events.some(d=>d.frameId!==frames[1].frameId||d.parentFrameId!==0))throw Error("Wrong frame events "+JSON.stringify(events));
        const all=await chrome.scripting.executeScript({world:"MAIN",target:{tabId:tab.id,allFrames:true},
          func:v=>{window.mainValue=v;return document.body.id+":"+typeof chrome},args:[17]});
        if(!frames[1].documentId||frames[1].parentDocumentId!==frames[0].documentId||all[1].documentId!==frames[1].documentId)throw Error("Bad document ID");
        const found=await chrome.webNavigation.getFrame({documentId:frames[1].documentId});
        if(found.frameId!==frames[1].frameId)throw Error("Document disappeared");
        const child=await chrome.scripting.executeScript({target:{tabId:tab.id,documentIds:[frames[1].documentId]},func:()=>typeof window.mainValue});
        chrome.action.setTitle({title:[frames.length,all.length,all[1].result,child[0].frameId===frames[1].frameId,child[0].result].join("/")});
      }catch(e){chrome.action.setTitle({title:String(e)})}
    });"#,
        )],
    );
    let injector = Extension::load(&path).unwrap();
    let plan = prepare(1, &[ext, injector.clone()], &url, &mut doc);
    let (session, _, notes) = start_session(doc, &url, None, plan);
    let session = session.unwrap();
    let (result, _, _) = session.repl_eval(
        "document.querySelector('iframe').contentDocument.body.id + '/' + typeof chrome",
    );
    assert_eq!(result, "child/undefined", "{notes:?}");
    injector.broker.action(1, false);
    for _ in 0..150 {
        session.tick();
        if injector.action_label().as_deref() != Some("Inject") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        injector.action_label().as_deref(),
        Some("2/2/child:undefined/true/undefined")
    );
    assert_eq!(session.repl_eval("window.mainValue").0, "17");
    fs::remove_dir_all(path).unwrap();
    server.join().unwrap();
}

#[test]
fn scripting_requires_a_grant_and_revokes_it_on_navigation() {
    let dir = runtime_fixture(
        "permissions",
        r#"{
        "manifest_version":3,"name":"Permissions","version":"1",
        "permissions":["activeTab","scripting"],"action":{}
    }"#,
        &[],
    );
    let ext = Extension::load(&dir).unwrap();
    let bridge = ext.broker.endpoint(Role::Popup(7));
    let url = wurl::Url::parse("https://example.test/").unwrap();
    ext.broker.navigate(7, &url);
    let page = ext.broker.endpoint(Role::Content(7, 0));
    let query = r#"{"op":"query","args":{"active":true}}"#;
    let injection = r#"{"op":"executeScript","args":{"tabId":7,"func":"()=>42","token":1}}"#;
    assert!(!bridge(query).contains("example.test"));
    assert!(bridge(injection).contains("Missing scripting"));
    assert!(page(query).contains("error"));
    assert!(page(r#"{"op":"get","args":{"area":"local"}}"#).contains("error"));
    ext.broker.action(7, true);
    assert!(bridge(query).contains("example.test"));
    assert!(!bridge(injection).contains("error"));
    assert!(page("").contains("inject"));
    ext.broker.navigate(7, &url);
    assert!(bridge(injection).contains("Missing scripting"));
    fs::remove_dir_all(dir).unwrap();
}
#[test]
#[ignore = "set FOCUS_MODE_DIR to Chrome's tutorial.focus-mode directory"]
fn chrome_focus_mode_sample() {
    let root = std::env::var_os("FOCUS_MODE_DIR").unwrap();
    let ext = Extension::load(Path::new(&root)).unwrap();
    let mut doc = html::parse("<html><head></head><body><article>Read</article></body></html>");
    let url = "https://developer.chrome.com/docs/extensions/example";
    let scripts = prepare(1, std::slice::from_ref(&ext), url, &mut doc);
    let (session, _, notes) = start_session(doc, url, None, scripts);
    let session = session.unwrap();
    for (expected, badge) in [(1, "ON"), (0, "OFF")] {
        ext.broker.action(1, false);
        for _ in 0..100 {
            session.tick();
            if session
                .repl_eval("document.querySelectorAll('style').length")
                .0
                == expected.to_string()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            session
                .repl_eval("document.querySelectorAll('style').length")
                .0,
            expected.to_string(),
            "{notes:?}"
        );
        assert_eq!(ext.broker.label(), format!("Focus mode ({badge})"));
    }
}

#[test]
fn blocks_main_navigation_before_fetch() {
    let root = runtime_fixture(
        "rules",
        r#"{
        "name":"Block","version":"1","manifest_version":3,
        "permissions":["declarativeNetRequest"],
        "declarative_net_request":{"rule_resources":[{"id":"a","enabled":true,"path":"rules.json"}]}
    }"#,
        &[(
            "rules.json",
            r#"[{"id":1,"action":{"type":"block"},"condition":{"urlFilter":"||example.test^","resourceTypes":["main_frame"]}}]"#,
        )],
    );
    let mut engine = crate::Engine::with_font(None);
    engine.add_extension(Extension::load(&root).unwrap());
    assert_eq!(engine.load_url("https://example.test"), -1);
    assert!(
        matches!(&engine.state,crate::LoadState::Failed{error,..} if error=="Blocked by extension")
    );
    assert!(network::current()
        .check("https://example.test", "main_frame")
        .is_ok());
    fs::remove_dir_all(root).unwrap();
}
fn runtime_fixture(name: &str, manifest: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "browser-{name}-{}-{}",
        std::process::id(),
        runtime::next_id()
    ));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("manifest.json"), manifest).unwrap();
    for (file, src) in files {
        fs::write(root.join(file), src).unwrap();
    }
    root
}

#[test]
fn worker_messages_storage_and_actions_survive_navigation() {
    let dir = runtime_fixture(
        "worker",
        r#"{
      "name":"Example","version":"1","manifest_version":3,
      "permissions":["storage","activeTab","scripting"],
      "action":{"default_title":"Count"},
      "background":{"service_worker":"worker.js"},
      "content_scripts":[{"matches":["<all_urls>"],"js":["page.js"]}]
    }"#,
        &[
            (
                "worker.js",
                r#"
            let count=0;
            chrome.runtime.onInstalled.addListener(() => chrome.storage.local.set({installed:true}));
            chrome.runtime.onMessage.addListener((message,sender,respond)=>{
                chrome.storage.local.get('installed', value => {
                    respond([message,++count,value.installed,sender.tab.id].join('/'));
                });
                return true;
            });
            chrome.action.onClicked.addListener(async tab => {
                await chrome.scripting.insertCSS({target:{tabId:tab.id},css:'body {color: red;}'});
                const injected=await chrome.scripting.executeScript({target:{tabId:tab.id},func:(v)=>v+'ick',args:['cl']});
                const result=await chrome.tabs.sendMessage(tab.id,injected[0].result);
                chrome.action.setBadgeText({text:result});
            });
        "#,
            ),
            (
                "page.js",
                r#"
            chrome.runtime.onMessage.addListener((message,sender,respond)=>{
                document.body.id=message;respond('ok');
            });
            chrome.runtime.sendMessage('hi').then(value=>document.body.id=value);
        "#,
            ),
        ],
    );
    let ext = Extension::load(&dir).unwrap();
    let url = "https://example.com/";
    for n in 1..=2 {
        let mut doc = html::parse("<body>page</body>");
        let scripts = prepare(11, std::slice::from_ref(&ext), url, &mut doc);
        let (session, _, notes) = start_session(doc, url, None, scripts);
        let session = session.unwrap();
        let expected = format!("hi/{n}/true/11");
        for _ in 0..100 {
            session.tick();
            if session.repl_eval("document.body.id").0 == expected {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            session.repl_eval("document.body.id").0,
            expected,
            "{notes:?}"
        );
        ext.broker.action(11, false);
        for _ in 0..100 {
            session.tick();
            if ext.broker.label() == "Count (ok)"
                && session.repl_eval("document.body.id").0 == "click"
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(session.repl_eval("document.body.id").0, "click");
        assert_eq!(
            session
                .repl_eval("document.querySelector('style').textContent")
                .0,
            "body {color: red;}"
        );
        assert_eq!(ext.broker.label(), "Count (ok)");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn popup_storage_persists_between_loads() {
    let root = runtime_fixture(
        "popup",
        r#"{"name":"Popup","manifest_version":3,"version":"1","permissions":["storage"],"action":{"default_popup":"popup.html"}}"#,
        &[
            (
                "popup.html",
                r#"<body><button>Save</button><script src="popup.js"></script></body>"#,
            ),
            (
                "popup.js",
                r#"
            chrome.storage.local.get({count:0}).then(({count})=>{
                document.body.id=String(count);
                chrome.storage.local.set({count:count+1});
            });
        "#,
            ),
        ],
    );
    for n in 0..2 {
        let mut engine = crate::Engine::with_font(None);
        engine.add_extension(
            Extension::load_with_profile(&root, Some(&root.join("profile"))).unwrap(),
        );
        let mut popup = engine.extension_action(0).unwrap();
        assert_eq!(
            popup.console_eval("document.body.id"),
            n.to_string(),
            "{:?}",
            popup.console_lines()
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn isolated_listeners_handle_input_without_replaying_inline_handlers() {
    let ext = package(
        "events",
        r#"[{"matches":["<all_urls>"],"js":["events.js"]}]"#,
        &[(
            "events.js",
            r#"
            document.addEventListener('click', () => document.body.id += 'extension');
            document.addEventListener('keydown', e => {
                if (e.key === 'x') e.preventDefault();
            });
        "#,
        )],
    )
    .unwrap();
    let mut doc = html::parse(r#"<body id=""><input onclick="document.body.id += 'page'"></body>"#);
    let input = crate::find_tag(&doc, doc.root(), "input").unwrap();
    let url = "https://example.test/";
    let scripts = prepare(1, &[ext], url, &mut doc);
    let (session, _, notes) = start_session(doc, url, None, scripts);
    let session = session.unwrap();
    session.dispatch_event(input.0, "click", 0., 0.);
    assert_eq!(
        session.repl_eval("document.body.id").0,
        "pageextension",
        "{notes:?}"
    );
    session.dispatch_key(input.0, "x", "KeyX");
    session.dispatch_key(input.0, "y", "KeyY");
    assert_eq!(
        session.repl_eval("document.querySelector('input').value").0,
        "y"
    );
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_escape_the_extension_directory() {
    let dir = std::env::temp_dir().join(format!("browser-extension-{}-links", std::process::id()));
    let package = dir.join("package");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&package).unwrap();
    fs::write(dir.join("outside.js"), "").unwrap();
    std::os::unix::fs::symlink("../outside.js", package.join("a.js")).unwrap();
    fs::write(
        package.join("manifest.json"),
        r#"{
        "manifest_version":2,"name":"test","version":"1",
        "content_scripts":[{"matches":["<all_urls>"],"js":["a.js"]}]
    }"#,
    )
    .unwrap();
    let result = Extension::load(&package);
    fs::remove_dir_all(dir).unwrap();
    assert!(matches!(result,Err(message) if message.contains("inside the extension")));
}

#[test]
fn navigation_matches_final_url_and_observes_page_changes() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/redirect", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for response in [
            "302 Found\r\nLocation: /article\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><base href='https://other.test/'><link rel=icon href='data:,'></head><body>Page</body></html>",
        ] {
            let (mut socket, _) = listener.accept().unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() { break; }
            }
            write!(socket, "HTTP/1.1 {response}").unwrap();
        }
    });
    let ext = package(
        "navigation",
        r#"[{"matches":["http://127.0.0.1/article"],"js":["article.js"],"css":["article.css"]}]"#,
        &[
            (
                "article.js",
                r#"
                document.body.id = location.pathname;
                new MutationObserver(() => document.body.id = 'observed')
                    .observe(document.body, {childList:true});
            "#,
            ),
            ("article.css", "body { display: none; }"),
        ],
    )
    .unwrap();
    let mut engine = crate::Engine::with_font(None);
    engine.add_extension(ext);
    assert_eq!(engine.load_url(&url), 0);
    server.join().unwrap();
    assert_eq!(engine.console_eval("document.body.id"), "/article");
    assert_eq!(
        engine.console_eval("getComputedStyle(document.body).display"),
        "none"
    );
    engine.console_eval("document.body.appendChild(document.createElement('p'))");
    assert_eq!(engine.console_eval("document.body.id"), "observed");
    assert_eq!(engine.load_url("about:blank"), 0);
    assert_eq!(engine.console_eval("document.body.id"), "");
}

fn package(name: &str, rules: &str, files: &[(&str, &str)]) -> Result<Extension, String> {
    let dir = std::env::temp_dir().join(format!("browser-extension-{}-{name}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("manifest.json"),
        format!(
            r#"{{"manifest_version":3,"name":"test","version":"1","content_scripts":{rules}}}"#
        ),
    )
    .unwrap();
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    let result = Extension::load(&dir);
    fs::remove_dir_all(dir).unwrap();
    result
}

#[test]
fn matches_host_boundaries_paths_and_exclusions() {
    let ext = package("matches",r#"[{"matches":["*://*.example.com/a*b*c*"],"exclude_matches":["https://private.example.com/*"],"js":["a.js"]}]"#,&[("a.js","")]).unwrap();
    for (url, ok) in [
        ("https://example.com/abc", true),
        ("http://sub.example.com:80/a/b?c", true),
        ("https://private.example.com/abc", false),
        ("https://badexample.com/abc", false),
        ("https://example.com/ab#c", false),
        ("https://example.com@evil.test/abc", false),
        ("file:///abc", false),
        ("about:blank", false),
    ] {
        let mut doc = html::parse("<base href='https://example.com/abc'>");
        assert_eq!(
            prepare(1, std::slice::from_ref(&ext), url, &mut doc)
                .scripts
                .len(),
            usize::from(ok),
            "{url}"
        );
    }
}

#[test]
fn rejects_invalid_or_unsafe_rules() {
    for rule in [
        r#"[]"#,
        r#"[{"matches":["https://*bad.test/*"],"js":["a.js"]}]"#,
        r#"[{"matches":["<all_urls>"],"js":["../outside.js"]}]"#,
        r#"[{"matches":["<all_urls>"],"js":["a.js"],"exclude_globs":[false]}]"#,
        r#"[{"matches":["<all_urls>"],"js":["a.js","missing.js"]}]"#,
    ] {
        assert!(package("invalid", rule, &[("a.js", "")]).is_err());
    }
}

#[test]
fn isolated_worlds_share_dom_and_preserve_order() {
    let ext = package(
        "order",
        r#"[
        {"matches":["<all_urls>"],"css":["a.css"],"js":["start.js","next.js"],"run_at":"document_start"},
        {"matches":["<all_urls>"],"js":["end.js"],"run_at":"document_end"},
        {"matches":["<all_urls>"],"js":["idle.js"]},
        {"matches":["<all_urls>"],"js":["main.js"],"world":"MAIN"}
    ]"#,&[
        ("a.css","body { color: red; }"),
        ("start.js","const isolated = chrome.runtime.getManifest().name; document.body.secret = 42;"),
        ("next.js","document.body.id = isolated;"),
        ("end.js","document.body.id += '-end';"),
        ("idle.js","document.body.id += '-' + document.readyState;"),
        ("main.js","document.body.id += '-' + pageOnly;"),
    ]).unwrap();
    let other = package(
        "second",
        r#"[{"matches":["<all_urls>"],"js":["b.js"]}]"#,
        &[("b.js", "document.body.id += '-' + typeof isolated;")],
    )
    .unwrap();
    let mut doc=html::parse("<html><head></head><body><script>var pageOnly=typeof chrome; document.body.id += '-' + typeof isolated + '-' + typeof document.body.secret; window.onload=()=>document.body.id += '-load';</script></body></html>");
    let url = "https://example.test/";
    let scripts = prepare(1, &[ext, other], url, &mut doc);
    assert!(crate::find_tag(&doc, doc.root(), "style").is_some());
    let (session, _, notes) = start_session(doc, url, None, scripts);
    assert_eq!(
        session.unwrap().repl_eval("document.body.id").0,
        "test-undefined-undefined-end-load-complete-undefined-undefined",
        "{notes:?}"
    );
}

#[test]
#[ignore = "set READING_TIME_DIR to Chrome's tutorial.reading-time directory"]
fn chrome_reading_time_sample() {
    let ext = Extension::load(Path::new(&std::env::var_os("READING_TIME_DIR").unwrap())).unwrap();
    let mut doc =
        html::parse("<devsite-content><article><h1>Hello</h1></article></devsite-content>");
    let url = "https://developer.chrome.com/docs/extensions/example";
    let scripts = prepare(1, &[ext], url, &mut doc);
    let (session, _, notes) = start_session(doc, url, None, scripts);
    let session = session.unwrap();
    assert!(
        session
            .repl_eval("document.querySelector('article p').textContent")
            .0
            .contains("min read"),
        "{notes:?}"
    );
    session.repl_eval("const article=document.createElement('article');article.innerHTML='<h1>New</h1>';document.querySelector('devsite-content').appendChild(article)");
    assert_eq!(
        session
            .repl_eval("document.querySelectorAll('article p').length")
            .0,
        "2"
    );
}

#[test]
fn module_worker_handles_ports_and_gates_package_resources() {
    let dir = runtime_fixture(
        "ports",
        r#"{
        "name":"Ports","version":"1","manifest_version":3,
        "background":{"service_worker":"worker.js","type":"module"},
        "web_accessible_resources":[{"matches":["https://example.com/*"],"resources":["public.txt"]}],
        "content_scripts":[{"matches":["<all_urls>"],"js":["page.js"]}]
    }"#,
        &[
            (
                "worker.js",
                r#"import { reply } from './dep.js';
            chrome.runtime.onConnect.addListener(port => {
                port.onMessage.addListener(message => port.postMessage(reply(message)));
            });"#,
            ),
            ("dep.js", "export const reply = x => 'received ' + x;"),
            ("public.txt", "public"),
            ("private.txt", "private"),
            (
                "page.js",
                r#"
            const port = chrome.runtime.connect({name:'events'});
            port.onMessage.addListener(value => { document.body.id=value; port.disconnect(); });
            (async () => {
                const text = await (await fetch(chrome.runtime.getURL('public.txt'))).text();
                try { await fetch(chrome.runtime.getURL('private.txt')); }
                catch { port.postMessage(text); }
            })().catch(e => document.body.id=String(e));
        "#,
            ),
        ],
    );
    let ext = Extension::load(&dir).unwrap();
    let url = "https://example.com/";
    let mut doc = html::parse("<body>Test</body>");
    let plan = prepare(99, std::slice::from_ref(&ext), url, &mut doc);
    let (session, _, notes) = start_session(doc, url, None, plan);
    let session = session.unwrap();
    for _ in 0..100 {
        session.tick();
        if !session.repl_eval("document.body.id").0.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        session.repl_eval("document.body.id").0,
        "received public",
        "{notes:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn popup_localization_and_storage_changes_are_scoped() {
    let root = runtime_fixture(
        "locale",
        r#"{
        "name":"__MSG_title__","default_locale":"fr","version":"1","manifest_version":3,
        "permissions":["storage"],"action":{"default_popup":"panel.html"}
    }"#,
        &[
            (
                "panel.html",
                "<body><script src='panel.js'></script></body>",
            ),
            (
                "panel.js",
                r#"
            chrome.storage.onChanged.addListener((changes,area)=>{
                document.body.id=chrome.i18n.getMessage('greet',changes.name.newValue)+'/'+area;
            });
            chrome.storage.session.set({name:'Alice'});
        "#,
            ),
        ],
    );
    fs::create_dir_all(root.join("_locales/fr")).unwrap();
    fs::write(
        root.join("_locales/fr/messages.json"),
        r#"{
        "title":{"message":"Exemple"},
        "greet":{"message":"Hello $NAME$","placeholders":{"NaMe":{"content":"$1"}}}
    }"#,
    )
    .unwrap();
    for (locale, title) in [("en", "English"), ("en_US", "Sample")] {
        let directory = root.join("_locales").join(locale);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("messages.json"),
            serde_json::json!({"TITLE":{"message":title}}).to_string(),
        )
        .unwrap();
    }
    let ext = Extension::load(&root).unwrap();
    assert_eq!(ext.action_label().as_deref(), Some("Sample"));
    let mut engine = crate::Engine::with_font(None);
    engine.add_extension(ext);
    let mut popup = engine.extension_action(0).unwrap();
    assert_eq!(
        popup.console_eval("document.body.id"),
        "Hello Alice/session",
        "{:?}",
        popup.console_lines()
    );
    assert_eq!(popup.console_eval("[chrome.runtime.getManifest().name,chrome.i18n.getUILanguage(),chrome.i18n.getMessage('@@ui_locale'),chrome.i18n.getMessage('@@bidi_dir')].join('/')"),"Sample/en-US/en_US/ltr");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn globs_refine_content_script_matches() {
    let ext=package("glob",r#"[{"matches":["https://*.test/*"],"include_globs":["*://??.test/*"],"exclude_globs":["*private*"],"js":["a.js"]}]"#,&[("a.js","")]).unwrap();
    for (url, expected) in [
        ("https://ab.test/a", 1),
        ("https://ab.test/private", 0),
        ("https://abc.test/a", 0),
    ] {
        let mut doc = html::parse("<body>");
        assert_eq!(
            prepare(1, std::slice::from_ref(&ext), url, &mut doc)
                .scripts
                .len(),
            expected
        );
    }
}

#[test]
fn rule_changes_are_atomic_privileged_and_scoped_to_their_lifetime() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "dynamic",
        r#"{"manifest_version":3,"name":"Rules","version":"1","permissions":["declarativeNetRequest"],"action":{}}"#,
        &[],
    );
    let profile = root.join("profile");
    let load = || Extension::load_with_profile(&root, Some(&profile)).unwrap();
    let ext = load();
    let scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    let endpoint = ext.broker.endpoint(Role::Popup(1));
    let content = ext.broker.endpoint(Role::Content(1, 0));
    let invoke = |bridge: &js::ExtensionBridge, op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let block = json!({"addRules":[{"id":1,"action":{"type":"block"},"condition":{"urlFilter":"||ads.test^"}}]});
    let check = || policy.check("https://ads.test/a", "script").is_ok();
    assert!(invoke(&content, "updateDynamicRules", block.clone())["error"].is_string());
    assert!(check());
    assert!(invoke(&endpoint, "updateDynamicRules", block.clone())["error"].is_null());
    assert!(!check());
    assert!(invoke(&endpoint, "updateDynamicRules", block)["error"].is_string());
    assert!(invoke(
        &endpoint,
        "updateDynamicRules",
        json!({"removeRuleIds":[1],"addRules":[{}]})
    )["error"]
        .is_string());
    assert!(!check());
    let allow = json!({"addRules":[{"id":1,"action":{"type":"allow"},"condition":{}}]});
    assert!(invoke(&endpoint, "updateSessionRules", allow)["error"].is_null());
    assert!(check());
    assert_eq!(
        invoke(&endpoint, "getDynamicRules", json!({"ruleIds":[2]}))["value"],
        json!([])
    );
    drop(scope);
    let _scope = network::enter(&[load()]);
    assert!(network::current()
        .check("https://ads.test/a", "script")
        .is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn worker_receives_alarm_and_queries_access() {
    let root = runtime_fixture(
        "alarms",
        r#"{"manifest_version":3,"name":"Clock","version":"1","permissions":["alarms","declarativeNetRequest"],"host_permissions":["https://example.test/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
        chrome.alarms.onAlarm.addListener(async alarm=>{
            const access=await chrome.permissions.contains({permissions:["alarms"],origins:["https://example.test/*"]});
            const rules=await chrome.declarativeNetRequest.getSessionRules();
            const pending=await chrome.alarms.getAll();
            chrome.action.setTitle({title:[alarm.name,access,rules.length,pending.length].join("/")});
        });
        chrome.declarativeNetRequest.updateSessionRules({addRules:[{id:1,action:{type:"allow"},condition:{}}]});
        chrome.alarms.create("tick",{when:1});
        "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    for _ in 0..100 {
        if ext.action_label().unwrap() == "tick/true/1/0" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(ext.action_label().unwrap(), "tick/true/1/0");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn worker_fetch_checks_hosts_and_does_not_forward_page_cookies() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/extension", server.local_addr().unwrap());
    net::set_cookie(&url, "extension_test=private; Path=/");
    let worker = format!(
        r#"
        async function test(){{
            try {{await fetch("https://denied.test/data");return;}} catch (_) {{}}
            const response=await fetch("{url}");
            const answer=await response.json();
            chrome.action.setTitle({{title:answer.result}});
        }}
        test().catch(e=>chrome.action.setTitle({{title:String(e)}}));
    "#
    );
    let root = runtime_fixture(
        "fetch",
        r#"{"name":"Fetch","manifest_version":3,"version":"1","host_permissions":["http://127.0.0.1/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[("worker.js", &worker)],
    );
    let ext = Extension::load(&root).unwrap();
    // Windows inherits the listener mode on accept. Only acceptance should poll.
    server.set_nonblocking(true).unwrap();
    let (mut socket, _) = (0..200)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            server.accept().ok()
        })
        .expect("extension requested permitted host");
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    for line in BufReader::new(&socket).lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        assert!(!line.to_ascii_lowercase().starts_with("cookie:"));
    }
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"result\":\"Received\"}}").unwrap();
    drop(socket);
    for _ in 0..100 {
        if ext.action_label().unwrap() != "Fetch" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    net::set_cookie(&url, "extension_test=; Max-Age=0; Path=/");
    assert_eq!(ext.action_label().unwrap(), "Received");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn optional_grants_require_user_consent_persist_and_revoke() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "permissions",
        r#"{"name":"Grant","version":"1","manifest_version":3,"action":{},"optional_permissions":["tabs","pageCapture","browsingData","contentSettings"],"optional_host_permissions":["*://*.opt.test/*"]}"#,
        &[],
    );
    let load = || Extension::load_with_profile(&root, Some(&root.join("profile"))).unwrap();
    let ext = load();
    let url = wurl::Url::parse("https://opt.test/").unwrap();
    let endpoint = ext.broker.endpoint(Role::Popup(1));
    let invoke = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&endpoint(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let grants = json!({"permissions":["tabs","pageCapture","browsingData","contentSettings"],"origins":["https://opt.test/*"],"token":1});
    assert!(invoke("requestPermissions", grants.clone())["error"].is_string());
    for consent in [false, true] {
        ext.broker.action(1, true);
        assert!(
            invoke("requestPermissions", json!({"permissions":["cookies"]}))["error"].is_string()
        );
        assert!(invoke("requestPermissions", grants.clone())["error"].is_null());
        assert!(!ext.broker.permits(&url));
        ext.broker.drain_requests().pop().unwrap().decide(consent);
        for permission in grants["permissions"].as_array().unwrap() {
            assert_eq!(ext.broker.has(permission.as_str().unwrap()), consent);
        }
        assert_eq!(load().broker.permits(&url), consent);
    }
    assert_eq!(
        invoke("permissions", json!({}))["value"]["origins"],
        grants["origins"]
    );
    for (pattern, allowed) in [
        ("https://opt.test/assets/*", true),
        ("http://opt.test/*", false),
        ("https://*.opt.test/*", false),
        ("https://notopt.test/*", false),
    ] {
        assert_eq!(
            invoke("containsPermissions", json!({"origins":[pattern]}))["value"],
            allowed
        );
    }
    assert!(invoke("requestPermissions", json!({"origins":["*://*.test/*"]}))["error"].is_string());
    assert_eq!(
        invoke(
            "removePermissions",
            json!({"permissions":grants["permissions"],"origins":["*://*.opt.test/*"]})
        )["value"],
        true
    );
    assert!(!load().broker.permits(&url));
    assert!(!load().broker.has("contentSettings"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn redirects_upgrades_and_header_edits_obey_host_grants_and_blocking() {
    let dir = runtime_fixture(
        "redirects",
        r#"{"name":"Redirect","version":"1","manifest_version":3,"permissions":["declarativeNetRequest"],"host_permissions":["https://a.test/*"],"declarative_net_request":{"rule_resources":[{"enabled":true,"id":"a","path":"rules.json"}]}}"#,
        &[(
            "rules.json",
            r#"[
    {"id":1,"action":{"type":"upgradeScheme"},"condition":{"urlFilter":"|http://a.test/"}},
    {"id":2,"action":{"type":"redirect","redirect":{"url":"https://b.test/b"}},"condition":{"urlFilter":"/redir"}},
    {"id":3,"action":{"type":"block"},"condition":{"requestDomains":["b.test"]}},
    {"id":5,"action":{"type":"redirect","redirect":{"regexSubstitution":"https://a.test/docs/\\1"}},"condition":{"regexFilter":"^https://a[.]test/post/([0-9]+)$"}},
    {"id":6,"action":{"type":"redirect","redirect":{"transform":{"path":"/clean","query":""}}},"condition":{"urlFilter":"/tracking","initiatorDomains":["parent.test"],"tabIds":[0]}},
    {"id":7,"action":{"type":"redirect","redirect":{"regexSubstitution":"file:///tmp/data"}},"condition":{"regexFilter":"^https://a[.]test/unsafe$"}},
    {"id":4,"action":{"type":"modifyHeaders","requestHeaders":[{"header":"Accept-Language","operation":"set","value":"fr"}],"responseHeaders":[{"header":"expires","operation":"remove"}]},"condition":{}}
    ]"#,
        )],
    );
    let ext = Extension::load(&dir).unwrap();
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    assert!(policy.route("http://a.test/redir", "script").is_err());
    assert_eq!(
        policy.route("https://a.test/post/34", "script").unwrap(),
        "https://a.test/docs/34"
    );
    assert!(policy.route("https://a.test/unsafe", "script").is_err());
    let tracker = "https://a.test/tracking?id=5";
    assert_eq!(policy.route(tracker, "script").unwrap(), tracker);
    ext.broker
        .navigate(0, &wurl::Url::parse("https://sub.parent.test/").unwrap());
    assert_eq!(
        policy.route(tracker, "script").unwrap(),
        "https://a.test/clean"
    );
    assert_eq!(
        policy.route("https://c.test/redir", "script").unwrap(),
        "https://c.test/redir"
    );
    assert_eq!(
        policy.route("http://a.test/content", "script").unwrap(),
        "https://a.test/content"
    );
    let mut headers = vec![("Expires".to_owned(), "now".to_owned())];
    for response in [true, false] {
        policy.headers("https://a.test/", "script", "GET", response, &mut headers);
    }
    assert_eq!(
        headers,
        vec![("Accept-Language".to_owned(), "fr".to_owned())]
    );
    fs::write(dir.join("rules.json"),r#"[{"id":4,"action":{"type":"modifyHeaders","requestHeaders":[{"header":"Cookie","operation":"set","value":"foo"}]},"condition":{}}]"#).unwrap();
    assert!(Extension::load(&dir).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn registered_scripts_persist_and_respect_grants_and_atomic_updates() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "registered",
        r#"{"name":"Scripts","version":"1","manifest_version":3,"permissions":["scripting"],"host_permissions":["https://allowed.test/*"],"action":{}}"#,
        &[("test.js", "document.title='registered'")],
    );
    let load = || Extension::load_with_profile(&root, Some(&root.join("profile"))).unwrap();
    let ext = load();
    let bridge = ext.broker.endpoint(Role::Popup(1));
    let invoke = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let count = |e: &Extension, url: &str| {
        prepare(3, std::slice::from_ref(e), url, &mut html::parse("<body>"))
            .scripts
            .iter()
            .filter(|s| !s.source.is_empty())
            .count()
    };
    let url = "https://allowed.test/a";
    assert!(invoke(
        "registerContentScripts",
        json!([
            {"id":"one","matches":["<all_urls>"],"js":["test.js"]},
            {"id":"two","matches":["<all_urls>"],"js":["test.js"],"persistAcrossSessions":false}
        ])
    )["error"]
        .is_null());
    assert_eq!(count(&ext, url), 2);
    assert_eq!(count(&ext, "https://denied.test/a"), 0);
    assert_eq!(count(&load(), url), 1);
    assert!(invoke(
        "updateContentScripts",
        json!([{"id":"one","js":["missing.js"]}])
    )["error"]
        .is_string());
    assert_eq!(count(&ext, url), 2);
    assert!(invoke(
        "updateContentScripts",
        json!([{"id":"one","excludeMatches":["https://allowed.test/*"]}])
    )["error"]
        .is_null());
    assert_eq!(count(&ext, url), 1);
    assert!(invoke("unregisterContentScripts", json!({}))["error"].is_null());
    assert_eq!(count(&load(), url), 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn commands_storage_windows_and_popup_changes_are_visible_to_the_worker() {
    let root = runtime_fixture(
        "commands",
        r#"{"name":"Commands","version":"1","manifest_version":3,"permissions":["storage","webNavigation"],"commands":{"do_it":{"suggested_key":{"default":"Ctrl+Shift+Y"}}},"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[
            ("panel.html", "<body>updated popup"),
            (
                "worker.js",
                r#"
    chrome.commands.onCommand.addListener(async(name,tab)=>{
        const commands=await chrome.commands.getAll();
        const w=await chrome.windows.getCurrent({populate:true});
        const area=chrome.storage.local;
        await area.set({key:123});
        const keys=await area.getKeys();
        const bytes=await area.getBytesInUse();
        const frame=await chrome.webNavigation.getFrame({tabId:tab.id,frameId:0});
        await chrome.action.setPopup({popup:"panel.html"});
        const popup=await chrome.action.getPopup({});
        const enabled=await chrome.action.isEnabled();
        const info=await chrome.runtime.getPlatformInfo();
        chrome.action.setTitle({title:[name,commands[0].shortcut,w.tabs.length,keys[0],bytes,frame.url,popup,enabled,!!info.os].join(" ")});
    });
    "#,
            ),
        ],
    );
    let ext = Extension::load(&root).unwrap();
    let mut engine = crate::Engine::with_font(None);
    ext.broker.navigate(
        engine.extension_tab,
        &wurl::Url::parse("https://a.test/").unwrap(),
    );
    engine.add_extension(ext.clone());
    engine.extension_command(0, "do_it");
    for _ in 0..100 {
        if ext.action_label().unwrap() != "Commands" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        ext.action_label().unwrap(),
        "do_it Ctrl+Shift+Y 1 key 6 https://a.test/ panel.html true true"
    );
    assert!(engine.extension_action(0).is_some());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn packaged_ruleset_selection_is_live_persistent_and_atomic() {
    use serde_json::{json, Value};
    let dir = runtime_fixture(
        "sets",
        r#"{"name":"Sets","version":"1","manifest_version":3,"permissions":["declarativeNetRequest"],"declarative_net_request":{"rule_resources":[{"enabled":false,"id":"a","path":"rules.json"}]}}"#,
        &[(
            "rules.json",
            r#"[{"id":1,"action":{"type":"block"},"condition":{"requestDomains":["a.test"]}}]"#,
        )],
    );
    let load = || Extension::load_with_profile(&dir, Some(&dir.join("profile"))).unwrap();
    let ext = load();
    let bridge = ext.broker.endpoint(Role::Background);
    let call = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    let url = "https://a.test/script";
    assert!(policy.check(url, "script").is_ok());
    assert!(call("updateEnabledRulesets", json!({"enableRulesetIds":["a"]}))["error"].is_null());
    assert!(policy.check(url, "script").is_err());
    assert!(call(
        "updateEnabledRulesets",
        json!({"disableRulesetIds":["a"],"enableRulesetIds":["unknown"]})
    )["error"]
        .is_string());
    assert_eq!(call("getEnabledRulesets", json!({}))["value"], json!(["a"]));
    assert!(call(
        "updateStaticRules",
        json!({"rulesetId":"a","disableRuleIds":[1]})
    )["error"]
        .is_null());
    assert!(policy.check(url, "script").is_ok());
    {
        let _reload = network::enter(&[load()]);
        assert!(network::current().check(url, "script").is_ok());
    }
    assert!(call(
        "updateStaticRules",
        json!({"rulesetId":"a","enableRuleIds":[1,5]})
    )["error"]
        .is_string());
    assert_eq!(
        call("getDisabledRuleIds", json!({"rulesetId":"a"}))["value"],
        json!([1])
    );
    assert!(call(
        "updateStaticRules",
        json!({"rulesetId":"a","enableRuleIds":[1]})
    )["error"]
        .is_null());
    assert!(policy.check(url, "script").is_err());
    assert_eq!(
        call("isRegexSupported", json!({"regex":"("}))["value"]["isSupported"],
        false
    );
    let _again = network::enter(&[load()]);
    assert!(network::current().check(url, "script").is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn storage_restrictions_cover_existing_clients_and_change_events() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "storage-access",
        r#"{"name":"Storage","version":"1","manifest_version":3,"permissions":["storage"],"action":{}}"#,
        &[],
    );
    let ext = Extension::load(&root).unwrap();
    let page = ext.broker.endpoint(Role::Content(5, 0));
    let popup = ext.broker.endpoint(Role::Popup(5));
    let call = |bridge: &js::ExtensionBridge, op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let restrict = json!({"area":"local","accessLevel":"TRUSTED_CONTEXTS"});
    assert!(call(&page, "access", restrict.clone())["error"].is_string());
    assert!(call(&popup, "access", restrict)["error"].is_null());
    assert!(call(&popup, "set", json!({"area":"local","items":{"key":true}}))["error"].is_null());
    assert_eq!(page(""), "");
    assert!(call(&page, "get", json!({"area":"local"}))["error"].is_string());
    assert!(call(
        &popup,
        "access",
        json!({"area":"session","accessLevel":"TRUSTED_AND_UNTRUSTED_CONTEXTS"})
    )["error"]
        .is_null());
    assert!(call(&page, "get", json!({"area":"session"}))["error"].is_null());
    fs::remove_dir_all(root).unwrap();
}

fn wait_for_worker(extension: &Extension, expected: &str) {
    for _ in 0..200 {
        if extension.action_label().as_deref() == Some(expected) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("Expected {expected}, got {:?}", extension.action_label())
}

#[test]
fn bookmarks_survive_restart_and_cookie_access_is_scoped() {
    let root = runtime_fixture(
        "services",
        r#"{"name":"Services","version":"1","manifest_version":3,"permissions":["bookmarks","cookies","identity"],"host_permissions":["https://permitted.test/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
    (async()=>{
      const b=chrome.bookmarks;
      const folder=await b.create({title:"My links"});
      const child=await b.create({parentId:folder.id,title:"Title",url:"https://example.test/a"});
      await b.update(child.id,{title:"Updated"});
      try{await b.move(folder.id,{parentId:folder.id}); throw Error("cycle accepted")}catch(e){if(String(e).includes("cycle accepted"))throw e}
      await b.move(child.id,{parentId:"1",index:0});
      await b.removeTree(folder.id);
      const found=await b.search("updated");
      const c=chrome.cookies;
      const url="https://permitted.test/a";
      await c.set({url,name:"note",value:"local",httpOnly:true,secure:true});
      const cookie=await c.get({url,name:"note"});
      let denied=false;
      try{await c.get({url:"https://other.test/",name:"note"})}catch(e){denied=true}
      const all=await c.getAll({name:"note"});
      await c.remove({url,name:"note"});
      if (chrome.identity.getProfileUserInfo || chrome.identity.getAuthToken || chrome.identity.launchWebAuthFlow) throw Error("Account API exposed");
      const redirect=chrome.identity.getRedirectURL("done");
      chrome.action.setTitle({title:[found.length,found[0].parentId,cookie.value,denied,all.length,redirect.endsWith(".chromiumapp.org/done")].join("/")});
    })().catch(e=>chrome.action.setTitle({title:String(e)}))
    "#,
        )],
    );
    let profile = root.join("profile");
    net::set_cookie("https://other.test/", "note=other; Path=/");
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    wait_for_worker(&ext, "1/1/local/true/1/true");
    assert!(!net::cookies_for_request("https://permitted.test/").contains("note="));
    assert!(net::cookies_for_request("https://other.test/").contains("note=other"));
    net::set_cookie("https://other.test/", "note=; Max-Age=0; Path=/");
    drop(ext);
    fs::write(root.join("worker.js"),r#"chrome.bookmarks.getTree().then(t=>chrome.action.setTitle({title:t[0].children[0].children[0].title}))"#).unwrap();
    wait_for_worker(
        &Extension::load_with_profile(&root, Some(&profile)).unwrap(),
        "Updated",
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn offscreen_document_round_trips_dom_and_closes() {
    let root = runtime_fixture(
        "hidden",
        r#"{"name":"Hidden","version":"1","manifest_version":3,"permissions":["offscreen","storage"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[
            (
                "worker.js",
                r#"
    (async()=>{
        await chrome.offscreen.createDocument({url:"hidden.html",reasons:["DOM_PARSER",chrome.offscreen.Reason.AUDIO_PLAYBACK,chrome.offscreen.Reason.BLOBS,chrome.offscreen.Reason.WORKERS],justification:"Read a heading"});
        const contexts=await chrome.runtime.getContexts({contextTypes:["OFFSCREEN_DOCUMENT"]});
        const context=contexts[0];
        if(!context.documentId || context.documentOrigin!==chrome.runtime.getURL("").slice(0,-1))throw Error("Invalid origin");
        if((await chrome.runtime.getContexts({documentOrigins:["https://invalid.test"]})).length)throw Error("Ignored origin filter");
        if((await chrome.runtime.getContexts({documentIds:[context.documentId]})).length!==1)throw Error("Missing document");
        const text=await chrome.runtime.sendMessage("read");
        await chrome.offscreen.closeDocument();
        chrome.action.setTitle({title:[contexts.length,text,await chrome.offscreen.hasDocument()].join("/")});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
            ),
            (
                "hidden.html",
                r#"<body><h1>Example</h1><script src="hidden.js"></script></body>"#,
            ),
            (
                "hidden.js",
                r#"
    chrome.runtime.onMessage.addListener((message,sender,respond)=>respond(document.querySelector("h1").textContent+"/"+typeof chrome.tabs+"/"+typeof chrome.storage));
    "#,
            ),
        ],
    );
    wait_for_worker(
        &Extension::load(&root).unwrap(),
        "1/Example/undefined/undefined/false",
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn downloads_save_generated_blobs_without_host_access() {
    let root = runtime_fixture(
        "local-download",
        r#"{"name":"Export","version":"1","manifest_version":3,"permissions":["downloads"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
    chrome.downloads.onChanged.addListener(async delta=>{
        if(delta.state?.current!=="complete")return;
        const [item]=await chrome.downloads.search({id:delta.id});
        chrome.action.setTitle({title:item.bytesReceived+"/"+item.url});
    });
    (async()=>{
        for(const url of ["data:missing","data:;base64,!!","file:///etc/passwd","https://example.test/"]){
            try{await chrome.downloads.download({url});return;}catch(_){}
        }
        const url=URL.createObjectURL(new Blob([new Uint8Array([0,255,42])],{type:"audio/webm"}));
        await chrome.downloads.download({url,filename:"clip.webm"});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
        )],
    );
    let profile = root.join("profile");
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    wait_for_worker(&ext, "3/data:audio/webm;base64,");
    assert_eq!(
        fs::read(profile.join("downloads").join(ext.id()).join("clip.webm")).unwrap(),
        [0, 255, 42]
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn binary_downloads_are_bounded_and_do_not_overwrite_files() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/data", server.local_addr().unwrap());
    let root = runtime_fixture(
        "downloads",
        r#"{"name":"Download","version":"1","manifest_version":3,"permissions":["downloads"],"host_permissions":["http://127.0.0.1/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[("worker.js", "")],
    );
    let profile = root.join("profile");
    let temp = Extension::load(&root).unwrap();
    let dir = profile.join("downloads").join(temp.id());
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("file.bin"), b"original").unwrap();
    drop(temp);
    fs::write(
        root.join("worker.js"),
        r#"
      const d=chrome.downloads;
      d.onChanged.addListener(async delta=>{
        if(delta.state && delta.state.current==="complete"){
          const items=await d.search({id:delta.id});
          const erased=await d.erase({id:delta.id});
          chrome.action.setTitle({title:items[0].bytesReceived+"/"+erased.length});
        }
      });
      (async()=>{
        for(const options of [{url:"URL",filename:"../outside"},{url:"https://forbidden.test/"}]){
          try{await d.download(options);return}catch(_){}
        }
        await d.download({url:"URL",filename:"file.bin",method:"POST",body:"file",headers:[{name:"X-Test",value:"yes"}]});
      })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#
        .replace("URL", &url),
    )
    .unwrap();
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    server.set_nonblocking(true).unwrap();
    let (mut socket, _) = (0..200)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            server.accept().ok()
        })
        .expect("download requested");
    socket.set_nonblocking(false).unwrap();
    use std::io::Read;
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .unwrap();
    let mut request = BufReader::new(&socket);
    let headers = request
        .by_ref()
        .lines()
        .map(Result::unwrap)
        .take_while(|line| !line.is_empty())
        .collect::<Vec<_>>();
    assert!(headers[0].starts_with("POST /data "));
    assert!(headers
        .iter()
        .any(|h| h.eq_ignore_ascii_case("X-Test: yes")));
    let mut body = [0; 4];
    request.read_exact(&mut body).unwrap();
    assert_eq!(&body, b"file");
    socket.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /download\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    drop(socket);
    let (mut socket, _) = (0..200)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            server.accept().ok()
        })
        .expect("redirect followed");
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .unwrap();
    let mut lines = BufReader::new(&socket).lines();
    assert!(lines.next().unwrap().unwrap().starts_with("GET /download "));
    for line in lines {
        if line.unwrap().is_empty() {
            break;
        }
    }
    socket
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n\x00\xffx")
        .unwrap();
    drop(socket);
    wait_for_worker(&ext, "3/1");
    assert_eq!(fs::read(dir.join("file.bin")).unwrap(), b"original");
    assert_eq!(fs::read(dir.join("file (1).bin")).unwrap(), b"\x00\xffx");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn web_request_filters_require_host_grants_and_preserve_request_ids() {
    let root = runtime_fixture(
        "observer",
        r#"{"name":"Observer","version":"1","manifest_version":3,"permissions":["webRequest"],"host_permissions":["https://a.test/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
        const seen=[];
        const filter={urls:["<all_urls>"],types:["main_frame"]};
        chrome.webRequest.onBeforeRequest.addListener(d=>seen.push(d.requestId),filter);
        chrome.webRequest.onCompleted.addListener(d=>{
            chrome.action.setTitle({title:[seen.length,seen[0]===d.requestId,d.tabId,d.statusCode].join("/")});
        },filter);
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let _guard = network::enter_tab(std::slice::from_ref(&ext), 17);
    let policy = network::current();
    for (url, kind) in [
        ("https://other.test/", "main_frame"),
        ("https://a.test/", "image"),
        ("https://a.test/", "main_frame"),
    ] {
        policy.watch(url, kind, "GET").unwrap().unwrap().finish(200);
    }
    wait_for_worker(&ext, "1/true/17/200");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn blocking_mv2_listener_cancels_only_authorized_matching_requests() {
    let root = runtime_fixture(
        "blocking",
        r#"{"name":"Cancel","version":"1","manifest_version":2,"permissions":["webRequest","webRequestBlocking","https://a.test/*"],"background":{"scripts":["worker.js"]}}"#,
        &[(
            "worker.js",
            r#"
        chrome.webRequest.onBeforeRequest.addListener(d=>({cancel:d.url.includes("blocked")}),{urls:["<all_urls>"],types:["main_frame"]},["blocking"]);
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    assert!(policy
        .watch("https://a.test/blocked", "main_frame", "GET")
        .is_err());
    assert!(policy
        .watch("https://a.test/allowed", "main_frame", "GET")
        .is_ok());
    assert!(policy
        .watch("https://b.test/blocked", "main_frame", "GET")
        .is_ok());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fixed_proxy_connects_and_clears_without_changing_other_profiles() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(4)))
            .unwrap();
        fn request(socket: &mut std::net::TcpStream) -> String {
            let mut lines = BufReader::new(socket).lines();
            let first = lines.next().unwrap().unwrap();
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            first
        }
        let first = request(&mut socket);
        assert!(
            first.starts_with("GET http://proxy-target.invalid/page "),
            "{first}"
        );
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nthrough")
            .unwrap();
    });
    let root = runtime_fixture(
        "proxy",
        r#"{"name":"Route","version":"1","manifest_version":3,"permissions":["proxy"],"action":{}}"#,
        &[],
    );
    let ext = Extension::load_with_profile(&root, Some(&root.join("profile"))).unwrap();
    let bridge = ext.broker.endpoint(Role::Background);
    let api = |a: serde_json::Value| {
        serde_json::from_str::<serde_json::Value>(&bridge(
            &serde_json::json!({"op":"proxy","args":a}).to_string(),
        ))
        .unwrap()
    };
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    assert!(api(serde_json::json!({"method":"set","value":{"mode":"fixed_servers","rules":{"singleProxy":{"host":"127.0.0.1","port":port},"bypassList":["*.local.test"]}}}))["error"].is_null());
    let url = "http://proxy-target.invalid/page";
    assert!(ext
        .broker
        .proxy
        .route("https://x.local.test/")
        .unwrap()
        .is_none());
    assert!(Extension::load(&root)
        .unwrap()
        .broker
        .proxy
        .route(url)
        .unwrap()
        .is_none());
    assert_eq!(policy.fetch(url, "script").unwrap().body, b"through");
    server.join().unwrap();
    assert!(api(serde_json::json!({"method":"clear"}))["error"].is_null());
    assert!(ext.broker.proxy.route(url).unwrap().is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn external_replies_require_profile_and_sender_allowlist() {
    let source = runtime_fixture(
        "send",
        r#"{"name":"Sender","action":{},"version":"1","manifest_version":3,"background":{"service_worker":"send.js"}}"#,
        &[("send.js", "")],
    );
    let sender = Extension::load(&source).unwrap().id().to_owned();
    let target = runtime_fixture(
        "receive",
        &format!(
            r#"{{"name":"Recipient","version":"1","manifest_version":3,"externally_connectable":{{"ids":["{sender}"]}},"background":{{"service_worker":"receive.js"}}}}"#
        ),
        &[(
            "receive.js",
            r#"chrome.runtime.onMessageExternal.addListener(async (msg,sender)=>sender.id+msg);
    chrome.runtime.onConnectExternal.addListener(port=>port.onMessage.addListener(msg=>port.postMessage(msg+port.name)))"#,
        )],
    );
    let profile = source.join("profile");
    let receiver = Extension::load_with_profile(&target, Some(&profile)).unwrap();
    let script = format!(
        r#"const target='{}';chrome.runtime.sendMessage(target,'-').then(msg=>{{
    const port=chrome.runtime.connect(target,{{name:'ok'}});
    port.onMessage.addListener(title=>{{port.disconnect();chrome.action.setTitle({{title}})}});
    port.postMessage(msg);
    }},()=>chrome.action.setTitle({{title:"blocked"}}))"#,
        receiver.id()
    );
    fs::write(source.join("send.js"), &script).unwrap();
    let other = Extension::load_with_profile(&source, Some(&source.join("other"))).unwrap();
    wait_for_worker(&other, "blocked");
    let denied = runtime_fixture(
        "denied",
        &fs::read_to_string(source.join("manifest.json")).unwrap(),
        &[("send.js", &script)],
    );
    let stranger = Extension::load_with_profile(&denied, Some(&profile)).unwrap();
    wait_for_worker(&stranger, "blocked");
    let allowed = Extension::load_with_profile(&source, Some(&profile)).unwrap();
    wait_for_worker(&allowed, &format!("{sender}-ok"));
    for dir in [source, target, denied] {
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn inspected_page_and_history_are_scoped_to_grants() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/article", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><title>Article</title><link rel=icon href='data:,'></head><body style='display:block'>Page<script>window.answer=42</script></body></html>").unwrap();
    });
    let root = runtime_fixture(
        "inspect",
        r#"{"name":"Inspector","version":"1","manifest_version":3,"permissions":["history","debugger","activeTab"],"host_permissions":["http://127.0.0.1/*"],"devtools_page":"tools.html","action":{}}"#,
        &[
            ("tools.html", "<script src='tools.js'></script>"),
            (
                "tools.js",
                r#"
    const {network, inspectedWindow}=chrome.devtools;
    let requests=0;
    network.onRequestFinished.addListener(()=>requests++);
    network.onNavigated.addListener(async url=>{
       try {
        const har=await network.getHAR();
        const [body,encoding]=await har.entries[0].getContent();
        if (!body.includes("window.answer=42")||encoding!=="") throw Error("Wrong body");
        const result=await inspectedWindow.eval("window.answer");
        const list=await chrome.history.search({text:"ARTICLE"});
        try{await chrome.tabs.captureVisibleTab();throw Error("Captured without grant")}catch(e){if(!String(e).includes("activeTab"))throw e}
        const target={tabId:inspectedWindow.tabId}, dbg=chrome.debugger;
        await dbg.attach(target,"1.3");
        const data=await dbg.sendCommand(target,"Runtime.evaluate",{expression:"window.answer+1",returnByValue:true});
        const inspect=(name,params={})=>dbg.sendCommand(target,name,params);
        const awaited=await inspect("Runtime.evaluate",{expression:"Promise.resolve(window.answer+5)",awaitPromise:true,returnByValue:true});
        if(awaited.result.value!==47)throw Error("Did not await result");
        const failed=await inspect("Runtime.evaluate",{expression:"Promise.reject(Error('bad expression'))",awaitPromise:true});
        if(!failed.exceptionDetails.text.includes("bad expression"))throw Error("Lost rejection");
        const {root}=await inspect("DOM.getDocument");
        const {nodeId}=await inspect("DOM.querySelector",{nodeId:root.nodeId,selector:"body"});
        const {nodeIds}=await inspect("DOM.querySelectorAll",{nodeId:root.nodeId,selector:"body"});
        const {node}=await inspect("DOM.describeNode",{nodeId});
        if (!nodeId||node.nodeName!=="BODY"||nodeIds[0]!==nodeId) throw Error("Wrong DOM node");
        const {targetInfo}=await inspect("Target.getTargetInfo");
        if(targetInfo.url!==url||!targetInfo.attached)throw Error("Wrong target");
        const {searchId,resultCount}=await inspect("DOM.performSearch",{query:"window.answer=42"});
        if(!resultCount)throw Error("Missing text search result");
        const hit=await inspect("DOM.getSearchResults",{searchId,fromIndex:0,toIndex:1});
        if(!hit.nodeIds[0])throw Error("Missing search node");
        await inspect("DOM.discardSearchResults",{searchId});
        try{await inspect("DOM.getSearchResults",{searchId,fromIndex:0,toIndex:1});throw Error("Retained search");}
        catch(e){if(!String(e).includes("Unknown search"))throw e;}
        await inspect("DOM.setAttributesAsText",{nodeId,text:'class="one two" data-live="yes"'});
        const classes=await inspect("DOM.collectClassNamesFromSubtree",{nodeId});
        if(classes.classNames.join()!=="one,two")throw Error("Wrong classes");
        const backend=await inspect("DOM.pushNodesByBackendIdsToFrontend",{backendNodeIds:[nodeId,0]});
        if(backend.nodeIds.join()!==nodeId+",0")throw Error("Bad backend IDs");
        const styled=await inspect("DOM.getNodesForSubtreeByStyle",{nodeId,computedStyles:[{name:"display",value:"block"}]});
        if(!styled.nodeIds.includes(nodeId))throw Error("Missing styled node");
        await inspect("Runtime.enable");
        const obj=(await inspect("Runtime.evaluate",{expression:"({answer:42, get danger(){throw Error('read getter')}})",objectGroup:"checks"})).result;
        const props=await inspect("Runtime.getProperties",{objectId:obj.objectId,ownProperties:true});
        if(props.result[0].value.value!==42||!props.result[1].get.objectId)throw Error("Invalid descriptors");
        const call=await inspect("Runtime.callFunctionOn",{objectId:obj.objectId,functionDeclaration:"function(n){return this.answer+n}",arguments:[{value:3}]});
        if(call.result.value!==45)throw Error("Lost receiver");
        const ref=await inspect("DOM.resolveNode",{nodeId,objectGroup:"checks"});
        if((await inspect("DOM.requestNode",{objectId:ref.object.objectId})).nodeId!==nodeId)throw Error("Lost DOM identity");
        const promise=(await inspect("Runtime.evaluate",{expression:"Promise.resolve(12)",objectGroup:"checks"})).result;
        if((await inspect("Runtime.awaitPromise",{promiseObjectId:promise.objectId})).result.value!==12)throw Error("Promise handle");
        await inspect("Runtime.releaseObjectGroup",{objectGroup:"checks"});
        try{await inspect("Runtime.getProperties",{objectId:obj.objectId});throw Error("Retained group");}
        catch(e){if(!String(e).includes("released"))throw e;}
        await inspect("DOM.setAttributeValue",{nodeId,name:"data-probe",value:"live"});
        if(!(await inspect("DOM.getAttributes",{nodeId})).attributes.includes("live"))throw Error("Lost DOM edit");
        await inspect("DOM.removeAttribute",{nodeId,name:"data-probe"});
        const {storageKey}=await inspect("Storage.getStorageKeyForFrame",{frameId:String(target.tabId)});
        const storageId={storageKey,isLocalStorage:false};
        await inspect("DOMStorage.setDOMStorageItem",{storageId,key:"one",value:"two"});
        const items=await inspect("DOMStorage.getDOMStorageItems",{storageId});
        if(items.entries[0].join()!=="one,two")throw Error("Lost storage edit");
        try{await inspect("DOMStorage.clear",{storageId:{...storageId,storageKey:"https://other.test/"}});throw Error("Unscoped storage access");}
        catch(e){if(!String(e).includes("mismatch"))throw e;}
        await inspect("DOMStorage.removeDOMStorageItem",{storageId,key:"one"});
        await inspect("Runtime.evaluate",{expression:"document.body.appendChild(document.createElement('input'));true"});
        const input=(await inspect("DOM.querySelector",{nodeId,selector:"input"})).nodeId;
        await inspect("DOM.focus",{nodeId:input});
        await inspect("Input.insertText",{text:"typed"});
        const typed=await inspect("Runtime.evaluate",{expression:"document.querySelector('input').value",contextId:1});
        if(typed.result.value!=="typed")throw Error("Input mismatch");
        const duplicate=await inspect("DOM.copyTo",{nodeId:input,targetNodeId:nodeId});
        if(duplicate.nodeId===input)throw Error("Copy identity");
        await inspect("DOM.removeNode",{nodeId:duplicate.nodeId});
        await inspect("DOM.removeNode",{nodeId:input});
        const {outerHTML}=await inspect("DOM.getOuterHTML",{nodeId});
        if(!outerHTML.includes("window.answer=42")) throw Error("Wrong DOM markup");
        await inspect("DOM.enable"); await inspect("CSS.enable");
        const {computedStyle}=await inspect("CSS.getComputedStyleForNode",{nodeId});
        const {inlineStyle}=await inspect("CSS.getInlineStylesForNode",{nodeId});
        if(!computedStyle.some(p=>p.name==="display"&&p.value==="block")||inlineStyle.cssText!=="display:block")throw Error("Wrong CSS");
        const {quads}=await inspect("DOM.getContentQuads",{nodeId});
        const {model}=await inspect("DOM.getBoxModel",{nodeId});
        if(quads[0].join()!==model.content.join())throw Error("Wrong content quad");
        const {frameTree}=await inspect("Page.getResourceTree");
        const [resource]=await inspectedWindow.getResources();
        const [content]=await resource.getContent();
        if(resource.url!==url||content!==body||frameTree.frame.url!==url)throw Error("Wrong resource");
        const matches=await inspect("Page.searchInResource",{frameId:frameTree.frame.id,url,query:"WINDOW.answer"});
        if(matches.result.length!==1)throw Error("Missing source match");
        if(!(model.width>0)||model.content.length!==8)throw Error("Wrong box");
        const metrics=await inspect("Page.getLayoutMetrics");
        if(metrics.cssLayoutViewport.clientWidth!==360)throw Error("Wrong CSS viewport");
        const archive=await inspect("Page.captureSnapshot");
        if(!archive.data.includes("Content-Location: "+url)||!archive.data.includes("multipart/related"))throw Error("Missing archive");
        const screenshot=await inspect("Page.captureScreenshot");
        if(!screenshot.data.startsWith("iVBOR"))throw Error("Wrong PNG data");
        const targets=await dbg.getTargets();
        await dbg.detach(target);
        try { await dbg.sendCommand(target,"Runtime.evaluate",{expression:"window.answer=0"}); throw Error("Detached execution"); }
        catch(e) {if(!String(e).includes("not attached")) throw e}
        chrome.action.setTitle({title:[result,requests,har.entries.length,har.entries[0].response.status,list[0].title,data.result.value,targets[0].attached].join("/")});
       } catch(e) { chrome.action.setTitle({title:String(e)}); }
    });
    "#,
            ),
        ],
    );
    let profile = root.join("profile");
    {
        let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
        let mut engine = crate::Engine::with_font(None);
        engine.bind_extension_tab(7);
        assert!(
            engine.ensure_default_font(include_bytes!("../../../desktop/assets/Inter-Regular.ttf"))
        );
        engine.set_viewport(360, 240, 1.5);
        engine.add_extension(ext.clone());
        let tools = engine.extension_tools();
        assert_eq!(engine.load_url(&url), 0);
        server.join().unwrap();
        for (tab, other) in [(8, url.as_str()), (7, "http://elsewhere.test/")] {
            let _guard = network::enter_tab(std::slice::from_ref(&ext), tab);
            network::current()
                .watch(other, "main_frame", "GET")
                .unwrap()
                .unwrap()
                .finish(200);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while std::time::Instant::now() < deadline
            && ext.action_label().as_deref() == Some("Inspector")
        {
            tools.tick();
            engine.tick_inspections();
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        wait_for_worker(&ext, "42/1/1/200/Article/43/true");
        {
            use serde_json::{json, Value};
            let client = ext.broker.endpoint(Role::Popup(7));
            let command = |op: &str, method: &str, params: Value| {
                let message = json!({"op":"debugger","args":{"op":op,"target":{"tabId":7},"version":"1.3","method":method,"params":params}});
                serde_json::from_str::<Value>(&client(&message.to_string())).unwrap()
            };
            assert!(command("attach", "", json!({}))["error"].is_null());
            assert!(command("command", "Network.enable", json!({}))["error"].is_null());
            let _guard = network::enter_tab(std::slice::from_ref(&ext), 7);
            let policy = network::current();
            policy
                .watch_body(&url, "xmlhttprequest", "POST", Some("sample payload"))
                .unwrap()
                .unwrap()
                .finish(200);
            let event = std::iter::repeat_with(|| client(""))
                .take_while(|data| !data.is_empty())
                .filter_map(|data| serde_json::from_str::<Value>(&data).ok())
                .find(|e| e["method"] == "Network.requestWillBeSent")
                .unwrap();
            let params = json!({"requestId":event["params"]["requestId"]});
            assert_eq!(
                command("command", "Network.getRequestPostData", params.clone())["value"]
                    ["postData"],
                "sample payload"
            );
            assert!(command(
                "command",
                "Network.setBlockedURLs",
                json!({"urls":["*/article"]})
            )["error"]
                .is_null());
            assert!(policy.watch(&url, "main_frame", "GET").is_err());
            assert!(policy
                .watch("https://other.test/article", "main_frame", "GET")
                .is_ok());
            command("command", "Network.disable", json!({}));
            assert!(policy.watch(&url, "main_frame", "GET").is_ok());
            command("command", "Network.enable", json!({}));
            assert!(command("command", "Network.getRequestPostData", params)["error"].is_string());
            command("detach", "", json!({}));
        }
        engine.console_eval(
            "history.pushState({},'', '/route');history.replaceState({},'', '/next');",
        );
        let changes = engine.take_history_updates();
        assert_eq!(changes.len(), 2);
        assert!(!changes[0].1 && changes[1].1 && changes[1].0.ends_with("/next"));
        assert!(!engine.commit_same_document("https://other.test/not-allowed", false));
        assert!(engine.commit_same_document(&format!("{}#part", changes[1].0), true));
        let bridge = ext.broker.endpoint(Role::Background);
        ext.broker.action(7, true);
        assert!(
            !bridge(r#"{"op":"capture","args":{"token":19,"format":"png"}}"#).contains("error")
        );
        engine.set_viewport(120, 100, 1.);
        engine.tick_extension_captures(true);
        assert!(bridge("").contains("data:image/png;base64,iVBOR"));
        assert!(bridge(r#"{"op":"capture","args":{"token":20}}"#).contains("rate exceeded"));
    }
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    let bridge = ext.broker.endpoint(Role::Background);
    let api = |method: &str, details: serde_json::Value| {
        let reply = bridge(
            &serde_json::json!({"op":"history","args":{"method":method,"details":details}})
                .to_string(),
        );
        let data: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert!(data["error"].is_null(), "{reply}");
        data["value"].clone()
    };
    let key = serde_json::json!({"url":url});
    assert_eq!(api("getVisits", key.clone()).as_array().unwrap().len(), 1);
    api("addUrl", key.clone());
    assert_eq!(
        api("search", serde_json::json!({"text":""}))[0]["visitCount"],
        2
    );
    api("deleteUrl", key.clone());
    assert_eq!(api("getVisits", key), serde_json::json!([]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn standalone_panel_and_unprivileged_api_boundaries() {
    let root = runtime_fixture(
        "standalone",
        r#"{"name":"Notes","manifest_version":3,"version":"1","permissions":["sidePanel","identity"],"side_panel":{"default_path":"note.html"}}"#,
        &[("note.html", "<p>Notes</p>")],
    );
    let ext = Extension::load(&root).unwrap();
    let mut engine = crate::Engine::with_font(None);
    engine.add_extension(ext.clone());
    assert!(engine.extension_action(0).is_none());
    assert_eq!(
        engine.next_side_panel(),
        Some((0, Some("note.html".into())))
    );
    let bridge = ext.broker.endpoint(Role::Background);
    for op in [
        "history",
        "inspect",
        "har",
        "proxy",
        "notification",
        "debugger",
    ] {
        let result = bridge(&serde_json::json!({"op":op,"args":{}}).to_string());
        assert!(serde_json::from_str::<serde_json::Value>(&result).unwrap()["error"].is_string());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn packaged_background_binary_fetch_and_options_page() {
    let root = runtime_fixture(
        "bg-page",
        r#"{"name":"Background","manifest_version":2,"version":"1","background":{"page":"bg.html"},"options_ui":{"page":"opts.html"},"browser_action":{}}"#,
        &[
            (
                "bg.html",
                "<body id='loaded'><script src='bg.js'></script></body>",
            ),
            (
                "bg.js",
                r#"chrome.extension.onRequest.addListener((message,sender,reply)=>reply(message+" reply"));
      chrome.browserAction.onClicked.addListener(()=>chrome.runtime.openOptionsPage());
      (async()=>{
        const r=await fetch(chrome.runtime.getURL("test.png"));
        const b=new Uint8Array(await r.clone().arrayBuffer());
        chrome.browserAction.setTitle({title:[document.body.id,r.headers.get("content-type"),b[0],b[1],b[2]].join("/")});
      })().catch(e=>chrome.action.setTitle({title:String(e)}));"#,
            ),
            (
                "opts.html",
                "<main>Extension options</main><script src='opts.js'></script>",
            ),
            (
                "opts.js",
                r#"chrome.extension.sendRequest("legacy", response=>{
                chrome.browserAction.setTitle({title:response});
            });"#,
            ),
        ],
    );
    fs::write(root.join("test.png"), [255, 0, 128]).unwrap();
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "loaded/image/png/255/0/128");
    let mut engine = crate::Engine::with_font(None);
    engine.bind_extension_tab(12);
    engine.add_extension(ext);
    engine.extension_action(0);
    let mut page = (0..100)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            engine.take_extension_popup()
        })
        .unwrap();
    assert!(page.visible_text().contains("Extension options"));
    for _ in 0..100 {
        page.tick();
        if engine.extensions[0].action_label().as_deref() == Some("legacy reply") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        engine.extensions[0].action_label().as_deref(),
        Some("legacy reply")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn remote_pac_fails_over_only_to_explicit_routes() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let unused = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let source = format!(
        r#"function FindProxyForURL(url,host){{
        if(!timeRange(0,23,"GMT")||!weekdayRange("SUN","SAT")||!dateRange("JAN","DEC"))return "INVALID";
        return "PROXY {unused}; DIRECT";
    }}"#
    );
    let handle = std::thread::spawn(move || {
        for body in [source, "arrived".into()] {
            let (mut socket, _) = server.accept().unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let root=runtime_fixture("remote-pac",r#"{"name":"Remote","manifest_version":3,"version":"1","permissions":["proxy"],"host_permissions":["http://127.0.0.1/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,&[("worker.js",&r#"
    (async()=>{
        const s=chrome.proxy.settings;
        await s.set({value:{mode:"pac_script",pacScript:{url:"URL/config.pac"}}});
        const {value}=await s.get({});
        if(value.pacScript.url!=="URL/config.pac"||value.pacScript.data)throw Error("Unexpected source");
        chrome.action.setTitle({title:"configured"});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#.replace("URL",&url))]);
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "configured");
    let _scope = network::enter(std::slice::from_ref(&ext));
    assert_eq!(
        network::current()
            .fetch(&format!("{url}/target"), "script")
            .unwrap()
            .body,
        b"arrived"
    );
    handle.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pac_and_socks_routes_reject_invalid_decisions() {
    let root = runtime_fixture(
        "pac",
        r#"{"name":"PAC","manifest_version":3,"permissions":["proxy"],"action":{},"version":"1"}"#,
        &[],
    );
    let ext = Extension::load(&root).unwrap();
    let bridge = ext.broker.endpoint(Role::Background);
    let set = |value: serde_json::Value| {
        let data = bridge(
            &serde_json::json!({"op":"proxy","args":{"method":"set","value":value}}).to_string(),
        );
        assert!(
            serde_json::from_str::<serde_json::Value>(&data).unwrap()["error"].is_null(),
            "{data}"
        );
    };
    set(
        serde_json::json!({"mode":"pac_script","pacScript":{"data":r#"function FindProxyForURL(url,host){
        if(!isInNet("localhost","127.0.0.0","255.0.0.0")||!isResolvable("localhost")||
           !isInNetEx(dnsResolveEx("::1"),"::1/128")||isInNetEx("::2","::1/128"))return "BAD";
        if(isPlainHostName(host)||shExpMatch(host,"*.local.test"))return "DIRECT";
        if(url==="https://site.test/")return "SOCKS5 localhost:1080";
        return "UNKNOWN";
    }"#}}),
    );
    let profile = &ext.broker.proxy;
    assert!(profile.route("http://localhost/a").unwrap().is_none());
    assert!(profile.route("https://a.local.test/b").unwrap().is_none());
    assert!(profile
        .route("https://site.test/private?secret=1")
        .unwrap()
        .is_some());
    assert!(profile.route("https://other.test/").is_err());
    assert!(bridge("").contains("\"type\":\"proxy\""));
    assert!(bridge("").contains("proxyError"));
    set(
        serde_json::json!({"mode":"fixed_servers","rules":{"singleProxy":{"host":"localhost"},"bypassList":["https://*.test:8443","192.168.0.0/16","2001:db8::/32"]}}),
    );
    for u in [
        "https://one.test:8443/",
        "http://192.168.1.1/",
        "http://[2001:db8::1]/",
    ] {
        assert!(profile.route(u).unwrap().is_none(), "{u}");
    }
    for u in [
        "http://one.test:8443/",
        "https://one.test/",
        "http://192.169.1.1/",
        "http://[2001:db9::1]/",
    ] {
        assert!(profile.route(u).unwrap().is_some(), "{u}");
    }
    for scheme in ["socks4", "socks5"] {
        set(
            serde_json::json!({"mode":"fixed_servers","rules":{"singleProxy":{"scheme":scheme,"host":"127.0.0.1"}}}),
        );
        assert!(profile.route("http://site.test").unwrap().is_some());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn menu_tree_check_state_order_and_recursive_removal() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "nested",
        r#"{"name":"Nested","manifest_version":3,"version":"1","permissions":["contextMenus"],"action":{}}"#,
        &[],
    );
    let ext = Extension::load(&root).unwrap();
    let bridge = ext.broker.endpoint(Role::Background);
    ext.broker
        .navigate(3, &wurl::Url::parse("https://example.test/").unwrap());
    let api = |method: &str, id: &str, details: Value| {
        serde_json::from_str::<Value>(&bridge(
            &json!({"op":"menus","args":{"method":method,"id":id,"details":details}}).to_string(),
        ))
        .unwrap()
    };
    api("create", "p", json!({"title":"Settings"}));
    for (id, kind) in [
        ("z", "checkbox"),
        ("c", "radio"),
        ("b", "radio"),
        ("a", "separator"),
        ("d", "radio"),
    ] {
        assert!(
            api("create", id, json!({"title":id,"type":kind,"parentId":"p"}))["error"].is_null()
        );
    }
    assert!(api("update", "p", json!({"parentId":"z"}))["error"].is_string());
    let menu = || ext.broker.menu_items(3, None, "");
    let list = menu();
    for i in [0, 1, 4, 2] {
        list[i].invoke()
    }
    let labels = menu().into_iter().map(|m| m.label).collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            "Settings › ☑ z",
            "Settings › ○ c",
            "Settings › ● b",
            "Settings › ────────",
            "Settings › ● d"
        ]
    );
    api("remove", "p", json!({}));
    assert!(menu().is_empty());
    assert!(api("update", "z", json!({"title":"gone"}))["error"].is_string());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fetch_post_redirects_and_binary_responses_respect_host_grants() {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/start", listener.local_addr().unwrap());
    let script = format!(
        r#"(async()=>{{
      const response=await fetch("{url}",{{method:"POST",headers:{{"X-Test":"yes"}},body:"hello"}});
      const data=new Uint8Array(await response.arrayBuffer());
      try {{await fetch("{url}");throw Error("redirect not checked");}}catch(e){{if(!String(e).includes("host permission"))throw e;}}
      chrome.action.setTitle({{title:[response.redirected,response.status,data[1],response.headers.get("set-cookie")===null].join("/")}});
    }})().catch(e=>chrome.action.setTitle({{title:String(e)}}))"#
    );
    let root = runtime_fixture(
        "fetch-post",
        r#"{"name":"Post","manifest_version":3,"version":"1","action":{},"background":{"service_worker":"bg.js"},"host_permissions":["http://127.0.0.1/*"]}"#,
        &[("bg.js", &script)],
    );
    let ext = Extension::load(&root).unwrap();
    listener.set_nonblocking(true).unwrap();
    for i in 0..3 {
        let (mut stream, _) = (0..250)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                listener.accept().ok()
            })
            .unwrap_or_else(|| panic!("Request {i} missing {:?}", ext.action_label()));
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let mut input = BufReader::new(&stream);
        let mut lines = Vec::new();
        for line in input.by_ref().lines() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            lines.push(line.to_lowercase());
        }
        match i{
            0=>{
                assert!(lines[0].starts_with("post /start "));
                assert!(lines.iter().any(|l|l=="x-test: yes"));
                let mut body=[0;5];input.read_exact(&mut body).unwrap();assert_eq!(&body,b"hello");
                stream.write_all(b"HTTP/1.1 303 See Other\r\nLocation: /bytes\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
            1=>{
                assert!(lines[0].starts_with("get /bytes "));
                stream.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: private=1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n\x00\xff").unwrap();
            }
            _=>stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://denied.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap()
        }
    }
    wait_for_worker(&ext, "true/200/255/true");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sessions_restore_and_forget_closed_tabs_without_exposing_ungranted_urls() {
    let root = runtime_fixture(
        "sessions",
        r#"{"name":"Session","version":"1","manifest_version":3,"permissions":["sessions"],"action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
    chrome.sessions.onChanged.addListener(async()=>{
        const items=await chrome.sessions.getRecentlyClosed();
        if(!items.length || items[0].tab.url!==undefined)return;
        const restored=await chrome.sessions.restore(items[0].tab.sessionId);
        chrome.action.setTitle({title:String(restored.tab.id)});
    });"#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    ext.broker
        .navigate(7, &wurl::Url::parse("https://private.test/").unwrap());
    ext.broker.forget(7);
    let request = (0..200)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            ext.broker.drain_requests().pop()
        })
        .unwrap();
    assert!(
        matches!(&request.operation,TabOperation::Create{url,active:true,..} if url=="https://private.test/")
    );
    request.complete(Ok(Some((12, true))));
    wait_for_worker(&ext, "12");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn alarm_restart_management_and_profile_isolation() {
    let root = runtime_fixture(
        "api-profile",
        r#"{"name":"Directory","version":"1","manifest_version":3,"action":{},"permissions":["alarms","management"],"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
      (async()=>{
        const self=await chrome.management.getSelf();
        const list=await chrome.management.getAll();
        const neighbor=await chrome.management.get(list.find(e=>e.id!==self.id).id);
        const saved=await chrome.alarms.getAll();
        await chrome.alarms.create("keep",{delayInMinutes:5});
        await chrome.alarms.create("session",{delayInMinutes:5,persistAcrossSessions:false});
        chrome.action.setTitle({title:[self.name,list.length,neighbor.name,saved.map(x=>x.name).join(",")].join("/")});
      })().catch(e=>chrome.action.setTitle({title:String(e)}));"#,
        )],
    );
    let dir = runtime_fixture(
        "api-neighbor",
        r#"{"name":"Neighbor","version":"1","manifest_version":3,"action":{}}"#,
        &[],
    );
    let profile = root.join("profile");
    let _neighbor = Extension::load_with_profile(&dir, Some(&profile)).unwrap();
    let _other = Extension::load_with_profile(&dir, Some(&root.join("other"))).unwrap();
    for title in ["Directory/2/Neighbor/", "Directory/2/Neighbor/keep"] {
        let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
        wait_for_worker(&ext, title);
    }
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn request_details_preserve_bytes_redact_secrets_and_require_opt_in() {
    let root = runtime_fixture(
        "details",
        r#"{"name":"Requests","version":"1","manifest_version":3,"action":{},"permissions":["webRequest"],"host_permissions":["https://a.test/*"],"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
      const f={urls:["<all_urls>"]}, seen=[];
      const w=chrome.webRequest;
      w.onBeforeRequest.addListener(d=>seen.push(new TextDecoder().decode(d.requestBody.raw[0].bytes)),f,["requestBody"]);
      w.onBeforeSendHeaders.addListener(d=>seen.push(d.requestHeaders.map(h=>h.name).join(",")),f,["requestHeaders"]);
      w.onResponseStarted.addListener(d=>seen.push(d.responseHeaders.map(h=>h.name).join(",")),f,["responseHeaders"]);
      w.onCompleted.addListener(d=>chrome.action.setTitle({title:[...seen,!d.requestHeaders&&!d.responseHeaders&&!d.requestBody&&!d._body].join("/")}),f);
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let url = "https://a.test/path";
    ext.broker.navigate(5, &wurl::Url::parse(url).unwrap());
    let _guard = network::enter_tab(std::slice::from_ref(&ext), 5);
    let policy = network::current();
    let mut obs = policy
        .watch_body(url, "xmlhttprequest", "POST", Some("héllo"))
        .unwrap()
        .unwrap();
    obs.sending(
        url,
        &mut vec![
            ("Authorization".into(), "private".into()),
            ("X-Test".into(), "1".into()),
        ],
    )
    .unwrap();
    obs.response(
        200,
        url,
        &[
            ("Set-Cookie".into(), "private=1".into()),
            ("Expires".into(), "0".into()),
        ],
        b"hello",
    );
    wait_for_worker(&ext, "héllo/X-Test/Expires/true");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inherited_frame_rules_match_real_parent_only_with_opt_in() {
    let ext=package("srcdoc",r#"[
        {"matches":["https://parent.test/*"],"all_frames":true,"match_origin_as_fallback":true,"js":["allowed.js"]},
        {"matches":["https://parent.test/article"],"all_frames":true,"match_about_blank":true,"js":["blank.js"]},
        {"matches":["https://parent.test/*"],"all_frames":true,"js":["blocked.js"]}
    ]"#,&[("allowed.js","document.body.id='ok'"),("blank.js","document.body.id+='-blank'"),("blocked.js","document.body.id='wrong'")]).unwrap();
    let url = "https://parent.test/article";
    let mut doc = html::parse("<body><iframe srcdoc='<body>Frame</body>'></iframe></body>");
    let plan = prepare(1, &[ext], url, &mut doc);
    let (session, _, notes) = start_session(doc, url, None, plan);
    assert_eq!(
        session
            .unwrap()
            .repl_eval("document.querySelector('iframe').contentDocument.body.id")
            .0,
        "ok-blank",
        "{notes:?}"
    );
}

#[test]
fn managed_storage_is_read_only_and_navigation_filters_match() {
    let root = runtime_fixture(
        "managed",
        r#"{"name":"Managed","version":"1","manifest_version":3,"action":{},"permissions":["storage","webNavigation"],"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
        const seen=[];
        chrome.webNavigation.onCommitted.addListener(d=>seen.push(d.tabId),{url:[{hostSuffix:".test",pathPrefix:"/doc",schemes:["https"],ports:[443]}]});
        chrome.webNavigation.onCompleted.addListener(async()=>{
           const policy=chrome.storage.managed;
           try{await policy.set({color:"blue"});return;}catch(_){}
           const {color}=await policy.get("color");
           chrome.action.setTitle({title:[color,seen.join(",")].join("/")});
        });
    "#,
        )],
    );
    let profile = root.join("profile");
    fs::create_dir_all(profile.join("managed")).unwrap();
    let id = package::Package::open(&root).unwrap().id;
    let file = profile.join("managed").join(format!("{id}.json"));
    fs::write(&file, r#"{"color":"red"}"#).unwrap();
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    for (id, url) in [
        (1, "http://a.test/doc"),
        (2, "https://a.test/doc"),
        (3, "https://a.test/other"),
        (4, "https://a.test:8000/doc"),
    ] {
        ext.broker.navigation(id, url, "onCommitted", None);
    }
    ext.broker
        .navigation(2, "https://a.test/doc", "onCompleted", None);
    wait_for_worker(&ext, "red/2");
    assert_eq!(fs::read_to_string(file).unwrap(), r#"{"color":"red"}"#);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn user_scripts_are_persistent_host_scoped_and_have_no_extension_bridge() {
    let root = runtime_fixture(
        "user-worlds",
        r#"{"name":"Users","version":"1","manifest_version":3,"permissions":["userScripts"],"host_permissions":["https://allowed.test/*"],"background":{"service_worker":"bg.js"},"action":{}}"#,
        &[
            (
                "bg.js",
                r#"chrome.action.onClicked.addListener(async()=>{
          const api=chrome.userScripts;
          if((await api.getScripts()).length){await api.unregister();chrome.action.setTitle({title:"removed"});return;}
          await api.register([
            {id:"first",matches:["<all_urls>"],js:[{code:"globalThis.secret=42;"},{file:"test.js"}]},
            {id:"second",worldId:"separate",matches:["<all_urls>"],js:[{code:"document.body.id+=':'+typeof secret;"}]}
          ]);
          try{await api.update([{id:"first",js:[{code:"",file:"test.js"}]}]);return;}catch(_){}
          chrome.action.setTitle({title:"ready"});
        })"#,
            ),
            ("test.js", "document.body.id=typeof chrome+':'+secret;"),
        ],
    );
    let load = || Extension::load_with_profile(&root, Some(&root.join("profile"))).unwrap();
    let ext = load();
    ext.broker.action(1, false);
    wait_for_worker(&ext, "ready");
    let restored = load();
    let run = |url: &str| {
        let mut doc = html::parse("<body>");
        let plan = prepare(1, std::slice::from_ref(&restored), url, &mut doc);
        let (session, _, _) = start_session(doc, url, None, plan);
        session
            .unwrap()
            .repl_eval("document.body.id+'/'+typeof secret")
            .0
    };
    assert_eq!(
        run("https://allowed.test/"),
        "undefined:42:undefined/undefined"
    );
    assert_eq!(run("https://denied.test/"), "/undefined");
    restored.broker.action(1, false);
    wait_for_worker(&restored, "removed");
    assert!(load().broker.users().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn packaged_filters_compare_sites_redirect_resources_and_filter_before_cookie_storage() {
    use std::io::{BufRead, BufReader, Write};
    let root = runtime_fixture(
        "packaged-filters",
        r#"{"name":"Filter","manifest_version":3,"version":"1","permissions":["declarativeNetRequest"],"host_permissions":["<all_urls>"],"web_accessible_resources":[{"resources":["/noop.js"],"matches":["<all_urls>"]}],"declarative_net_request":{"rule_resources":[{"id":"rules","enabled":true,"path":"/rules.json"}]}}"#,
        &[
            ("noop.js", "void 0"),
            ("private.js", "secret"),
            (
                "rules.json",
                r#"[
        {"id":1,"action":{"type":"block"},"condition":{"domainType":"thirdParty","urlFilter":"/ads"}},
        {"id":2,"action":{"type":"redirect","redirect":{"transform":{"queryTransform":{"removeParams":["tracking"]}}}},"condition":{"urlFilter":"/clean"}},
        {"id":3,"action":{"type":"redirect","redirect":{"extensionPath":"/noop.js"}},"condition":{"urlFilter":"/public"}},
        {"id":4,"action":{"type":"redirect","redirect":{"extensionPath":"/private.js"}},"condition":{"urlFilter":"/private"}},
        {"id":5,"action":{"type":"block"},"condition":{"responseHeaders":[{"header":"location","values":["https://stg.*"]}]}},
        {"id":6,"action":{"type":"modifyHeaders","responseHeaders":[{"header":"set-cookie","operation":"remove"}]},"condition":{"urlFilter":"/cookie"}}
        ]"#,
            ),
        ],
    );
    let ext = Extension::load(&root).unwrap();
    ext.broker
        .navigate(17, &wurl::Url::parse("https://sub.example.co.uk/").unwrap());
    let _scope = network::enter_tab(std::slice::from_ref(&ext), 17);
    let policy = network::current();
    assert!(policy
        .route("https://img.example.co.uk/ads", "image")
        .is_ok());
    assert!(policy
        .route("https://img.other.co.uk/ads", "image")
        .is_err());
    assert_eq!(
        policy
            .route("https://example.test/clean?a=1&tracking=x&b=2", "script")
            .unwrap(),
        "https://example.test/clean?a=1&b=2"
    );
    assert_eq!(
        policy
            .fetch("https://example.invalid/public", "script")
            .unwrap()
            .body,
        b"void 0"
    );
    assert!(policy
        .fetch("https://example.invalid/private", "script")
        .is_err());
    assert!(policy.headers(
        "https://example.test/",
        "script",
        "GET",
        true,
        &mut vec![("Location".into(), "https://stg.test/".into())]
    ));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/cookie", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(socket,"HTTP/1.1 200 OK\r\nSet-Cookie: dnr_filtered=bad; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
    });
    assert_eq!(policy.fetch(&url, "script").unwrap().body, b"ok");
    server.join().unwrap();
    assert!(!net::cookies_for_request(&url).contains("dnr_filtered="));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn host_scoped_network_rules_require_a_granted_destination() {
    let root = runtime_fixture(
        "host-dnr",
        r#"{"name":"Hosts","manifest_version":3,"version":"1","permissions":["declarativeNetRequestWithHostAccess"],"host_permissions":["https://allowed.test/*"],"declarative_net_request":{"rule_resources":[{"id":"rules","enabled":true,"path":"rules.json"}]}}"#,
        &[(
            "rules.json",
            r#"[{"id":1,"action":{"type":"block"},"condition":{}}]"#,
        )],
    );
    let extension = Extension::load(&root).unwrap();
    let _scope = network::enter(std::slice::from_ref(&extension));
    let policy = network::current();
    assert!(policy.check("https://allowed.test/a", "script").is_err());
    assert!(policy.check("https://ungranted.test/a", "script").is_ok());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn uninstall_url_only_opens_after_removal_and_rejects_local_schemes() {
    let root = runtime_fixture(
        "uninstall",
        r#"{"name":"Removal","version":"1","manifest_version":3,"action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"chrome.action.onClicked.addListener(async()=>{
        await chrome.runtime.setUninstallURL("https://example.test/removed");
        try{await chrome.runtime.setUninstallURL("file:///forbidden");return;}catch(_){}
        chrome.action.setTitle({title:"saved"});
    });"#,
        )],
    );
    let profile = root.join("profile");
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    ext.broker.action(1, false);
    wait_for_worker(&ext, "saved");
    let packages = profile.join("packages");
    fs::create_dir_all(&packages).unwrap();
    fs::write(packages.join(format!("{}.crx", ext.id())), b"unused").unwrap();
    assert_eq!(
        StoreOffer::uninstall(ext.id(), &profile)
            .unwrap()
            .as_deref(),
        Some("https://example.test/removed")
    );
    assert!(StoreOffer::uninstall(ext.id(), &profile).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn document_resources_are_checked_against_the_committed_origin() {
    let root = runtime_fixture(
        "page-resources",
        r#"{"name":"Public","version":"1","manifest_version":3,"web_accessible_resources":[{"resources":["public.js"],"matches":["https://allowed.test/*"]}]}"#,
        &[
            ("public.js", "window.exposed='public'"),
            ("private.js", "window.exposed='private'"),
        ],
    );
    let ext = Extension::load(&root).unwrap();
    let extensions = std::slice::from_ref(&ext);
    let _scope = network::enter_tab(extensions, 1);
    let base = format!("chrome-extension://{}/", ext.id());
    let html=format!("<body><script src='{base}public.js?ver=2'></script><script src='{base}private.js'></script>");
    for (url, expected) in [
        ("https://allowed.test/", "public"),
        ("https://denied.test/", "undefined"),
    ] {
        let _ = network::bind_document(extensions, url);
        let mut doc = html::parse(&html);
        let plan = prepare(1, extensions, url, &mut doc);
        let (session, _, notes) = start_session(doc, "https://allowed.test/", None, plan);
        assert_eq!(
            session.unwrap().repl_eval("String(window.exposed)").0,
            expected,
            "{notes:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn windows_scope_tabs_events_and_native_commands() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "window-routing",
        r#"{"name":"Windows","manifest_version":3,"version":"1","action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
        const seen=[];
        chrome.windows.onCreated.addListener(w=>seen.push(w.id));
        chrome.tabs.onAttached.addListener((id,info)=>seen.push(info.newWindowId));
        chrome.windows.onRemoved.addListener(id=>chrome.action.setTitle({title:[...seen,id].join(",")}));
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let bridge = ext.broker.endpoint(Role::Popup(11));
    let call = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    ext.publish_window(
        1,
        json!({"id":1,"focused":true,"type":"normal"}),
        &[11, 12],
        12,
        None,
    );
    ext.publish_window(
        2,
        json!({"id":2,"focused":true,"type":"popup"}),
        &[21],
        21,
        None,
    );
    let all = call("windowRead", json!({"all":true,"populate":true}));
    assert_eq!(all["value"][0]["tabs"][1]["id"], 12);
    assert_eq!(all["value"][1]["tabs"][0]["id"], 21);
    assert_eq!(all["value"][0]["focused"], false);
    assert_eq!(
        call("query", json!({"active":true}))["value"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        call("query", json!({"active":true,"currentWindow":true}))["value"][0]["id"],
        12
    );
    assert_eq!(
        call("query", json!({"active":true,"lastFocusedWindow":true}))["value"][0]["id"],
        21
    );
    assert!(call(
        "windowCreate",
        json!({"url":["https://a.test/","file:///etc/test"]})
    )["error"]
        .is_string());
    assert!(call("windowCreate", json!({"incognito":true}))["error"].is_string());
    assert!(call("windowUpdate", json!({"id":5,"width":1000}))["error"].is_string());
    assert!(call("tabMove", json!({"tabId":12,"windowId":2,"index":0}))["error"].is_null());
    let req = ext.broker.drain_requests().pop().unwrap();
    assert_eq!(req.window_id, 1);
    assert!(matches!(req.operation, TabOperation::Transfer(12, 2, 0)));
    ext.publish_window(1, json!({"id":1,"focused":false}), &[11], 11, None);
    ext.publish_window(2, json!({"id":2,"focused":true}), &[12, 21], 12, None);
    ext.tab_transferred(12, 1, 1);
    ext.window_closed(1);
    wait_for_worker(&ext, "1,2,2,1");
    assert_eq!(call("query", json!({"windowId":2}))["value"][0]["id"], 12);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn browsing_data_validates_removal_scope_before_mutating_stores() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "browsing-data",
        r#"{"name":"Data","manifest_version":3,"version":"1","permissions":["browsingData"],"action":{}}"#,
        &[],
    );
    let profile = root.join("profile");
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    let bridge = ext.broker.endpoint(Role::Popup(1));
    let api = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let a = "https://data-removal-a.test/";
    let b = "https://data-removal-b.test/";
    assert!(net::set_cookie(a, "one=1"));
    assert!(net::set_cookie(b, "two=2"));
    let scope = json!({"origins":[a]});
    for bad in [
        json!({"options":scope,"data":{"cookies":true,"passwords":true}}),
        json!({"options":{"origins":[a],"excludeOrigins":[b]},"data":{"cookies":true}}),
    ] {
        assert!(api("browsingData", bad)["error"].is_string());
    }
    assert!(net::cookies_for_request(a).contains("one=1"));
    assert!(api(
        "browsingData",
        json!({"options":scope,"data":{"cookies":true}})
    )["error"]
        .is_null());
    assert!(!net::cookies_for_request(a).contains("one=1"));
    assert!(net::cookies_for_request(b).contains("two=2"));
    let history = profile.join("history.json");
    fs::create_dir_all(&profile).unwrap();
    fs::write(&history,json!([{"id":1,"page":1,"url":a,"title":"A","time":2.0,"transition":"link"},{"id":2,"page":2,"url":b,"title":"B","time":4.0,"transition":"link"}]).to_string()).unwrap();
    assert!(api("history", json!({"method":"search","details":{}}))["error"].is_string());
    assert!(api(
        "browsingData",
        json!({"options":{"since":3},"data":{"history":true}})
    )["error"]
        .is_null());
    let saved: Value = serde_json::from_slice(&fs::read(history).unwrap()).unwrap();
    assert_eq!(saved.as_array().unwrap().len(), 1);
    assert_eq!(saved[0]["url"], a);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn page_capture_saves_loaded_markup_and_resources_without_refetching() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/main", server.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        server.set_nonblocking(true).unwrap();
        let timeout = std::time::Instant::now() + std::time::Duration::from_secs(8);
        for (kind,body) in [("text/html","<html><head><link rel=icon href='data:,'><script src='/part.js'></script></head><body>Save me</body></html>"),("text/javascript","window.saved=7;")]{
            let mut socket=loop{
                if let Ok((socket,_))=server.accept(){break socket}
                assert!(std::time::Instant::now()<timeout);
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            socket.set_nonblocking(false).unwrap();
            for line in BufReader::new(&socket).lines(){if line.unwrap().is_empty(){break}}
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n{body}").unwrap();
        }
    });
    let root = runtime_fixture(
        "archive",
        r#"{"name":"Archive","version":"1","manifest_version":3,"permissions":["pageCapture","activeTab"],"action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
        chrome.action.onClicked.addListener(async tab=>{
            try{
                const blob=await chrome.pageCapture.saveAsMHTML({tabId:tab.id});
                const data=await blob.text();
                const pieces=data.split("Content-Transfer-Encoding: base64\r\n\r\n");
                const decode=i=>atob(pieces[i].split("\r\n--")[0].replace(/\s/g,""));
                if(!data.includes("/part.js")||!decode(1).includes("Save me")||!decode(2).includes("window.saved=7"))throw Error("Wrong parts");
                chrome.action.setTitle({title:blob.type});
            }catch(e){chrome.action.setTitle({title:String(e)})}
        });
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let mut engine = crate::Engine::with_font(None);
    engine.bind_extension_tab(23);
    engine.add_extension(ext.clone());
    assert_eq!(engine.load_url(&url), 0);
    thread.join().unwrap();
    let bridge = ext.broker.endpoint(Role::Popup(23));
    assert!(bridge(r#"{"op":"pageCapture","args":{"tabId":23}}"#).contains("Missing page access"));
    ext.broker.action(23, false);
    for _ in 0..150 {
        engine.tick_extension_captures(true);
        if ext.broker.label() != "Archive" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(ext.broker.label(), "multipart/related");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tab_video_requires_a_gesture_and_stops_when_hidden() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let (mut socket, _) = server.accept().unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><link rel=icon href='data:,'></head><body style='background:red'>live</body></html>").unwrap();
    });
    let root = runtime_fixture(
        "video",
        r#"{"name":"Video","version":"1","manifest_version":3,"permissions":["tabCapture","storage"],"action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
        chrome.action.onClicked.addListener(async()=>{
          try {
            const stream=await chrome.tabCapture.capture({video:true,videoConstraints:{mandatory:{maxWidth:32,maxHeight:24}}});
            const track=stream.getVideoTracks()[0];
            track.onended=()=>chrome.action.setTitle({title:"ended"});
            if(!MediaRecorder.isTypeSupported("audio/webm") || !MediaRecorder.isTypeSupported("video/webm")) throw Error("Unsupported recorder");
            await track.applyConstraints({width:{max:32},height:{max:24},frameRate:{max:8}});
            if(track.getSettings().displaySurface!=="browser" || track.getSettings().frameRate!==8 || track.getCapabilities().width.max!==640)throw Error("Wrong capture constraints");
            const recorder = new MediaRecorder(stream, {mimeType:"video/webm"});
            const chunks = [];
            const done = new Promise((resolve,reject)=>{
              recorder.ondataavailable = e => chunks.push(e.data);
              recorder.onerror = e => reject(e.error);
              recorder.onstop = resolve;
            });
            recorder.start();
            const reader=new MediaStreamTrackProcessor({track}).readable.getReader();
            const first=(await reader.read()).value;
            const pixels=new Uint8Array(first.allocationSize());
            await first.copyTo(pixels);
            recorder.requestData();
            recorder.pause();
            recorder.resume();
            const next=(await reader.read()).value;
            recorder.stop();
            await done;
            const bytes = new Uint8Array(await new Blob(chunks).arrayBuffer());
            if(chunks.length!==2 || chunks.some(c=>!c.size) || bytes[0]!==26 || recorder.state!=="inactive") throw Error("Bad WebM "+chunks.map(c=>c.size));
            await chrome.storage.local.set({webm:btoa(String.fromCharCode(...bytes))});
            if(!pixels.some(x=>x>0)||next.timestamp<=first.timestamp||next.displayWidth!==32)throw Error("Bad video frame");
            first.close();next.close();
            const captures=await chrome.tabCapture.getCapturedTabs();
            chrome.action.setTitle({title:captures[0].status});
          } catch(e){chrome.action.setTitle({title:String(e)});}
        });
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let mut engine = crate::Engine::with_font(None);
    engine.bind_extension_tab(31);
    assert!(engine.ensure_default_font(include_bytes!("../../../desktop/assets/Inter-Regular.ttf")));
    engine.set_viewport(160, 120, 1.);
    engine.add_extension(ext.clone());
    assert_eq!(engine.load_url(&url), 0);
    thread.join().unwrap();
    let popup = ext.broker.endpoint(Role::Popup(31));
    assert!(popup(r#"{"op":"video","args":{"method":"reserve"}}"#).contains("requires a toolbar"));
    ext.broker.action(31, false);
    for _ in 0..240 {
        engine.tick_extension_captures(true);
        if ext.broker.label() != "Video" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(ext.broker.label(), "active");
    let reply: serde_json::Value =
        serde_json::from_str(&popup(r#"{"op":"get","args":{"area":"local"}}"#)).unwrap();
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(reply["value"]["webm"].as_str().unwrap())
        .unwrap();
    assert!(bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]));
    assert_eq!(
        bytes
            .windows(4)
            .filter(|w| *w == [0x1f, 0x43, 0xb6, 0x75])
            .count(),
        2
    );
    if let Some(output) = std::env::var_os("TEST_WEBM_OUTPUT") {
        fs::write(output, bytes).unwrap();
    }
    assert!(engine.extension_recording());
    engine.tick_extension_captures(false);
    assert!(!engine.extension_recording());
    wait_for_worker(&ext, "ended");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn desktop_capture_needs_current_consent_and_one_use_token() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "chooser",
        r#"{"name":"Share","version":"1","manifest_version":3,"permissions":["desktopCapture"],"action":{}}"#,
        &[],
    );
    let ext = Extension::load(&root).unwrap();
    let url = wurl::Url::parse("https://shared.test/page?secret").unwrap();
    ext.broker.navigate(1, &url);
    let bridge = ext.broker.endpoint(Role::Background);
    let call = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    let choose = || {
        call(
            "chooseMedia",
            json!({"sources":["tab","window"],"request":6,"token":10}),
        )
    };
    assert!(choose()["error"].is_string());
    for mode in ["deny", "cancel", "navigate", "approve"] {
        ext.broker.action(1, true);
        assert!(call("video", json!({"method":"reserve"}))["error"].is_string());
        assert!(call("chooseMedia", json!({"sources":["audio"],"request":5}))["error"].is_string());
        assert!(choose()["error"].is_null());
        let request = ext.broker.drain_requests().pop().unwrap();
        let TabOperation::Permission(lines) = &request.operation else {
            panic!("Missing sharing review")
        };
        assert!(!lines.join(" ").contains("secret"));
        let cancelled = request.cancellation_check().unwrap();
        assert!(!cancelled());
        if mode == "cancel" {
            call("chooseMedia", json!({"request":6,"cancel":true}));
        }
        if mode == "navigate" {
            ext.broker.begin_navigation(1);
            ext.broker.navigate(1, &url);
        }
        assert_eq!(cancelled(), matches!(mode, "cancel" | "navigate"));
        request.decide(mode != "deny");
        let response = loop {
            let event: Value = serde_json::from_str(&bridge("")).unwrap();
            if event["type"] == "response" {
                break event;
            }
        };
        if mode != "approve" {
            assert_eq!(response["value"], "");
            continue;
        }
        assert!(call(
            "video",
            json!({"streamId":response["value"],"method":"consume","audio":true})
        )["error"]
            .is_string());
        let consume = json!({"streamId":response["value"],"method":"consume"});
        assert_eq!(call("video", consume.clone())["value"]["tab"], 1);
        assert!(call("video", consume)["error"].is_string());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cookie_events_observe_network_and_page_changes_only_in_granted_domains() {
    use serde_json::{json, Value};
    let root = runtime_fixture(
        "cookie-changes",
        r#"{"name":"Watcher","version":"1","manifest_version":3,"action":{},"permissions":["cookies"],"host_permissions":["https://*.watch-cookie.test/*","https://restricted.another.test/*"]}"#,
        &[],
    );
    let ext = Extension::load(&root).unwrap();
    let popup = ext.broker.endpoint(Role::Popup(1));
    let url = "https://sub.watch-cookie.test/";
    let set = |url: &str, domain: &str| {
        let args = json!({"op":"cookies","args":{"method":"set","details":{"url":url,"name":"watch","value":"first","domain":domain,"secure":true}}});
        serde_json::from_str::<Value>(&popup(&args.to_string())).unwrap()
    };
    assert!(set(url, ".test")["error"].is_string());
    assert!(set("https://restricted.another.test/", ".another.test")["error"].is_string());
    assert_eq!(set(url, ".watch-cookie.test")["value"]["hostOnly"], false);
    assert!(net::cookies_for_request("https://sibling.watch-cookie.test/").contains("watch=first"));
    assert!(net::set_cookie_from_http(
        url,
        "watch=second; Domain=watch-cookie.test; Path=/; Secure"
    ));
    assert!(net::set_cookie(
        "https://denied-cookie.test/",
        "unrelated=private; Path=/"
    ));
    assert!(net::set_cookie(
        url,
        "watch=; Domain=watch-cookie.test; Path=/; Secure; Max-Age=0"
    ));
    for (cause, removed, value) in [
        ("explicit", false, "first"),
        ("overwrite", true, "first"),
        ("explicit", false, "second"),
        ("expired_overwrite", true, "second"),
    ] {
        let event: Value = serde_json::from_str(&popup("")).unwrap();
        assert_eq!(event["type"], "cookieChange");
        assert_eq!(event["details"]["cause"], cause);
        assert_eq!(event["details"]["removed"], removed);
        assert_eq!(event["details"]["cookie"]["value"], value);
    }
    assert!(popup("").is_empty());
    net::set_cookie(
        "https://denied-cookie.test/",
        "unrelated=; Path=/; Max-Age=0",
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn system_apis_require_permission_and_use_the_shell_provider() {
    use serde_json::json;
    use std::sync::atomic::{AtomicU8, Ordering};
    use SystemMetric::*;
    static DEVICE: AtomicU8 = AtomicU8::new(0);
    register_system_metrics(&[Cpu, Memory, Storage, Idle, Display], |metric| {
        Some(match metric {
            Cpu => json!({"numOfProcessors":3}),
            Memory => json!({"capacity":1024}),
            Storage if DEVICE.load(Ordering::Relaxed) == 1 => json!([]),
            Storage => {
                json!([{"id":"one","name":"disk","type":"fixed","capacity":256,"availableCapacity":32}])
            }
            Idle => json!(45_000),
            Display => json!([{"name":"Primary"}]),
        })
    });
    let root = runtime_fixture(
        "metrics",
        r#"{"name":"Metrics","version":"1","manifest_version":3,"permissions":["system.cpu","system.display","system.storage","idle"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
        (async()=>{
            if(chrome.system.memory)throw Error("Missing permission check");
            const [disk]=await chrome.system.storage.getInfo();
            const available=await chrome.system.storage.getAvailableCapacity(disk.id);
            if(available.availableCapacity!==32)throw Error("Invalid free space");
            chrome.system.storage.onAttached.addListener(disk=>chrome.action.setTitle({title:"attached/"+disk.id}));
            chrome.system.storage.onDetached.addListener(id=>chrome.action.setTitle({title:"detached/"+id}));
            const info=await chrome.system.cpu.getInfo();
            const displays=await chrome.system.display.getInfo();
            const idle=await chrome.idle.queryState(30);
            chrome.idle.setDetectionInterval(60);
            const listener=()=>{};
            chrome.idle.onStateChanged.addListener(listener);
            chrome.idle.onStateChanged.removeListener(listener);
            chrome.idle.queryState(60,active=>chrome.action.setTitle({title:[info.numOfProcessors,displays[0].name,idle,active].join("/")}));
        })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "3/Primary/idle/active");
    ext.broker.endpoint(Role::Popup(9))("");
    DEVICE.store(1, Ordering::Relaxed);
    wait_for_worker(&ext, "detached/one");
    DEVICE.store(2, Ordering::Relaxed);
    wait_for_worker(&ext, "attached/one");
    let endpoint = ext.broker.endpoint(Role::Popup(9));
    assert!(endpoint(
        r#"{"op":"systemMetric","args":{"permission":"system.memory","method":"get"}}"#
    )
    .contains("error"));
    let untrusted = ext.broker.endpoint(Role::Content(9, 0));
    assert!(untrusted(
        r#"{"op":"systemMetric","args":{"permission":"system.cpu","method":"get"}}"#
    )
    .contains("error"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn idle_background_releases_realm_and_wakes_for_actions_and_alarms() {
    use serde_json::Value;
    for (name, background, version) in [
        (
            "sleep-module",
            r#"{"service_worker":"worker.js","type":"module"}"#,
            3,
        ),
        (
            "sleep-event-page",
            r#"{"scripts":["worker.js"],"persistent":false}"#,
            2,
        ),
    ] {
        let manifest = format!(
            r#"{{"name":"Sleep","version":"1","manifest_version":{version},"permissions":["storage","alarms"],"action":{{}},"background":{background}}}"#
        );
        let root = runtime_fixture(
            name,
            &manifest,
            &[(
                "worker.js",
                r#"
            let count=0;
            chrome.runtime.onSuspend.addListener(()=>chrome.action.setTitle({title:"suspending"}));
            chrome.runtime.onStartup.addListener(async()=>{
              await chrome.storage.session.set({value:42});
              count++;
              chrome.action.setTitle({title:"started"});
            });
            async function report(name){
              const {value}=await chrome.storage.session.get("value");
              chrome.action.setTitle({title:[name,++count,value].join("/")});
            }
            chrome.action.onClicked.addListener(()=>report("action"));
            chrome.alarms.onAlarm.addListener(alarm=>report(alarm.name));
        "#,
            )],
        );
        let ext = Extension::load(&root).unwrap();
        wait_for_worker(&ext, "started");
        let bridge = ext.broker.endpoint(Role::Popup(1));
        let context = || {
            let reply: Value = serde_json::from_str(&bridge(
                r#"{"op":"contexts","args":{"contextTypes":["BACKGROUND"]}}"#,
            ))
            .unwrap();
            reply["value"][0]["contextId"].clone()
        };
        let suspend = || {
            ext.broker.age_worker();
            for _ in 0..200 {
                if context().is_null() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("still active")
        };
        let first = context();
        assert!(first.is_string());
        suspend();
        assert_eq!(ext.broker.label(), "suspending");
        ext.broker.action(1, false);
        wait_for_worker(&ext, "action/1/42");
        assert_ne!(first, context());
        suspend();
        assert!(!bridge(
            r#"{"op":"alarm","args":{"method":"create","name":"wake","info":{"when":1}}}"#
        )
        .contains("error"));
        wait_for_worker(&ext, "wake/1/42");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn extension_websockets_require_matching_grants_and_use_the_extension_origin() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/connect", server.local_addr().unwrap());
    let root = runtime_fixture(
        "socket",
        r#"{"name":"Socket","manifest_version":3,"version":"1","host_permissions":["http://127.0.0.1/*"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            &format!(
                r#"
      chrome.action.onClicked.addListener(()=>{{
        const socket=new WebSocket("{url}");
        socket.onclose=()=>chrome.action.setTitle({{title:"closed"}});
      }});"#
            ),
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let connector = ext.broker.socket_connector();
    for denied in [
        "ws://other.test/",
        "ws://user@127.0.0.1/",
        "wss://127.0.0.1/",
        "http://127.0.0.1/",
        "ws://127.0.0.1/#bad",
    ] {
        assert!(connector(denied.into(), 1, std::sync::mpsc::channel().0).is_err());
    }
    server.set_nonblocking(true).unwrap();
    ext.broker.action(1, false);
    let start = std::time::Instant::now();
    let mut stream = loop {
        if let Ok((stream, _)) = server.accept() {
            break stream;
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(4),
            "missing handshake"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    let lines = BufReader::new(&stream)
        .lines()
        .map(|l| l.unwrap().to_ascii_lowercase())
        .take_while(|line| !line.is_empty())
        .collect::<Vec<_>>();
    assert!(lines.contains(&format!("origin: chrome-extension://{}", ext.id())));
    assert!(!lines
        .iter()
        .any(|l| l.starts_with("cookie:") || l.starts_with("authorization:")));
    stream
        .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        .unwrap();
    wait_for_worker(&ext, "closed");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn execute_user_scripts_reuses_registered_worlds_and_awaits_results() {
    let root = runtime_fixture(
        "execute-user",
        r#"{"name":"Execute","manifest_version":3,"version":"1","permissions":["userScripts"],"host_permissions":["https://allowed.test/*"],"background":{"service_worker":"worker.js"},"action":{}}"#,
        &[
            (
                "worker.js",
                r#"
        const api=chrome.userScripts;
        api.register([{id:"initial",worldId:"named",matches:["https://allowed.test/*"],js:[{code:"globalThis.start=40"}]}]).then(()=>chrome.action.setTitle({title:"registered"}));
        chrome.action.onClicked.addListener(async tab=>{
            try {
                const run=async opts=>(await api.execute({target:{tabId:tab.id},...opts}))[0].result;
                const a=await run({worldId:"named",js:[{file:"add.js"}]});
                const b=await run({worldId:"other",js:[{code:"globalThis.marker=7;typeof start+'/'+typeof chrome"}]});
                const c=await run({worldId:"other",js:[{code:"marker+1"}]});
                const main=await run({world:"MAIN",js:[{code:"Promise.resolve(typeof marker+'/'+typeof chrome)"}]});
                let rejected=false;
                try {await run({js:[{code:"Promise.reject(Error('example'))"}]});}catch(e){rejected=String(e).includes("example")}
                chrome.action.setTitle({title:[a,b,c,main,rejected].join(";")});
            }catch(e){chrome.action.setTitle({title:String(e)});}
        });
        "#,
            ),
            (
                "add.js",
                "new Promise(resolve=>setTimeout(()=>resolve(start+2),5))",
            ),
        ],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "registered");
    let url = "https://allowed.test/";
    let mut doc = html::parse("<body>document</body>");
    let plan = prepare(1, std::slice::from_ref(&ext), url, &mut doc);
    let (session, _, _) = start_session(doc, url, None, plan);
    let session = session.unwrap();
    ext.broker.action(1, false);
    for _ in 0..200 {
        session.tick();
        if ext.broker.label() != "registered" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        ext.broker.label(),
        "42;undefined/undefined;8;undefined/undefined;true"
    );
    let popup = ext.broker.endpoint(Role::Popup(1));
    assert!(
        popup(r#"{"op":"executeScript","args":{"tabId":1,"func":"()=>1"}}"#)
            .contains("Missing scripting")
    );
    assert!(
        popup(r#"{"op":"executeUserScript","args":{"tabId":99,"js":[{"code":"1"}]}}"#)
            .contains("error")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn user_world_messaging_is_scoped_and_revocable() {
    let root = runtime_fixture(
        "world-message",
        r#"{"name":"World","version":"1","manifest_version":3,"permissions":["userScripts","storage"],"host_permissions":["https://allowed.test/*"],"background":{"service_worker":"bg.js"},"action":{}}"#,
        &[(
            "bg.js",
            r#"
    chrome.runtime.onMessage.addListener(async ()=>"wrong listener");
    chrome.runtime.onUserScriptMessage.addListener(async (msg,sender)=>sender.userScriptWorldId+"/"+sender.frameId+"/"+msg);
    chrome.runtime.onUserScriptConnect.addListener(port=>port.onMessage.addListener(value=>port.postMessage(port.sender.userScriptWorldId+":"+value)));
    (async()=>{
      const api=chrome.userScripts;
      await api.configureWorld({worldId:"trusted",messaging:true});
      await api.register([{id:"hello",worldId:"trusted",matches:["<all_urls>"],js:[{code:`(async()=>{
        document.addEventListener("probe",e=>{
          if(e.detail.value!==42) return;
          try { chrome.runtime.connect(); document.body.id="still active"; }
          catch(e){document.body.id="revoked";}
        });
        window.addEventListener("message", e=>{
          if(e.source===window && e.data.question===42) window.postMessage({answer:43}, "*");
        });
        const reply=await chrome.runtime.sendMessage("hi");
        const port=chrome.runtime.connect({name:"test"});
        port.onMessage.addListener(value=>{document.body.id=reply+"-"+value+"-"+typeof chrome.storage;port.disconnect();});
        port.postMessage("ok");
      })().catch(e=>document.body.id=String(e))`}]}]);
      if ((await api.getWorldConfigurations())[0].messaging) chrome.action.setTitle({title:"ready"});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    chrome.action.onClicked.addListener(async ()=>{
      await chrome.userScripts.resetWorldConfiguration("trusted");
      if (!(await chrome.userScripts.getWorldConfigurations()).length) chrome.action.setTitle({title:"reset"});
    });
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "ready");
    let mut doc = html::parse("<body>text</body>");
    let url = "https://allowed.test/";
    let plan = prepare(1, std::slice::from_ref(&ext), url, &mut doc);
    let (session, _, _) = start_session(doc, url, None, plan);
    let session = session.unwrap();
    for _ in 0..200 {
        session.tick();
        if !session.repl_eval("document.body.id").0.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        session.repl_eval("document.body.id").0,
        "trusted/0/hi-trusted:ok-undefined"
    );
    ext.broker.action(1, false);
    wait_for_worker(&ext, "reset");
    session.repl_eval("window.addEventListener('message',e=>{if(e.data.answer===43)document.dispatchEvent(new CustomEvent('probe',{detail:{value:42}}))});document.body.id='probe';window.postMessage({question:42},'*')");
    for _ in 0..100 {
        session.tick();
        if session.repl_eval("document.body.id").0 != "probe" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(session.repl_eval("document.body.id").0, "revoked");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dnr_query_edits_simulation_and_live_feedback() {
    let root = runtime_fixture(
        "dnr-feedback",
        r#"{"name":"Rules","version":"1","manifest_version":3,
    "permissions":["declarativeNetRequest","declarativeNetRequestFeedback"],
    "host_permissions":["https://allowed.test/*"],"action":{},"background":{"service_worker":"worker.js"},
    "declarative_net_request":{"rule_resources":[{"id":"base","enabled":true,"path":"base.json"}]}}"#,
        &[
            (
                "base.json",
                r#"[{"id":5,"action":{"type":"block"},"condition":{"urlFilter":"/ads"}}]"#,
            ),
            (
                "worker.js",
                r#"
    const d=chrome.declarativeNetRequest;
    d.onRuleMatchedDebug.addListener(async ({request,rule})=>{
      if(rule.ruleId!==5) return;
      const hits=await d.getMatchedRules({tabId:request.tabId});
      if(hits.rulesMatchedInfo.length===1 && hits.rulesMatchedInfo[0].rule.rulesetId==="base")
        chrome.action.setTitle({title:request.method+" "+request.url});
    });
    (async()=>{
      const req={url:"https://allowed.test/ads",type:"image",tabId:41};
      const result=await d.testMatchOutcome(req);
      if(result.matchedRules[0].rulesetId!=="base" || (await d.getMatchedRules()).rulesMatchedInfo.length) throw Error("simulation");
      await d.updateSessionRules({addRules:[{id:7,action:{type:"redirect",redirect:{transform:{queryTransform:{
        removeParams:["track"],addOrReplaceParams:[{key:"x",value:"a&b=c"},{key:"absent",value:"ignore",replaceOnly:true},{key:"new key",value:"✓"}]
      }}}},condition:{urlFilter:"/clean"}}]});
      const check=await d.testMatchOutcome({...req,url:"https://allowed.test/clean"});
      if(check.matchedRules[0].rulesetId===d.SESSION_RULESET_ID)chrome.action.setTitle({title:"ready"});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
            ),
        ],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "ready");
    let _scope = network::enter_tab(std::slice::from_ref(&ext), 41);
    let policy = network::current();
    assert!(policy.check("https://allowed.test/ads", "image").is_err());
    wait_for_worker(&ext, "GET https://allowed.test/ads");
    assert_eq!(
        policy
            .route(
                "https://allowed.test/clean?x=old&track=1&keep=%20#here",
                "script"
            )
            .unwrap(),
        "https://allowed.test/clean?x=a%26b%3Dc&keep=%20&new%20key=%E2%9C%93#here"
    );
    let popup = ext.broker.endpoint(Role::Popup(41));
    assert!(popup(r#"{"op":"getMatchedRules","args":{"tabId":42}}"#)
        .contains(r#""rulesMatchedInfo":[]"#));
    assert!(popup(r#"{"op":"getMatchedRules","args":{"minTimeStamp":"bad"}}"#).contains("error"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn package_directory_is_read_only_and_scoped_to_privileged_contexts() {
    let root = runtime_fixture(
        "package-directory",
        r#"{"name":"Directory","version":"1","manifest_version":3,"background":{"service_worker":"worker.js"},"action":{}}"#,
        &[(
            "worker.js",
            r#"
    (async()=>{
      const dir=await chrome.runtime.getPackageDirectoryEntry();
      const read=(entry,method,...args)=>new Promise((resolve,reject)=>entry[method](...args,resolve,reject));
      const reader=dir.createReader();
      const files=await read(reader,"readEntries");
      const more=await read(reader,"readEntries");
      const sub=await read(dir,"getDirectory","folder",{});
      const file=await read(sub,"getFile","hello world.txt",{});
      const blob=await read(file,"file");
      let errors=[];
      try{await read(dir,"getFile","../secret",{});}catch(e){errors.push(e.name);}
      try{await read(dir,"getFile","new",{create:true});}catch(e){errors.push(e.name);}
      chrome.action.setTitle({title:[files.length,more.length,await blob.text(),file.toURL().endsWith("folder/hello%20world.txt"),...errors].join("/")});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
        )],
    );
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(root.join("folder/hello world.txt"), "contents").unwrap();
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(
        &ext,
        "3/0/contents/true/SecurityError/NoModificationAllowedError",
    );
    let content = ext.broker.endpoint(Role::Content(1, 0));
    let popup = ext.broker.endpoint(Role::Popup(1));
    assert!(content(r#"{"op":"packageDirectory","args":{"path":""}}"#).contains("error"));
    assert!(popup(r#"{"op":"packageDirectory","args":{"path":"../"}}"#).contains("error"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn language_detection_is_local_and_tab_access_is_checked() {
    let root = runtime_fixture(
        "language",
        r#"{"name":"Language","version":"1","manifest_version":3,"host_permissions":["https://allowed.test/*"],"background":{"service_worker":"worker.js"},"action":{}}"#,
        &[(
            "worker.js",
            r#"
    chrome.action.onClicked.addListener(async()=>{
      const {languages}=await chrome.i18n.detectLanguage("This is an example of a sentence written in the English language. The quick brown fox jumped over the lazy dog.");
      chrome.tabs.detectLanguage(1,code=>chrome.action.setTitle({title:languages[0].language+"/"+code}));
    });
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    for (id, url) in [(1, "https://allowed.test/"), (2, "https://private.test/")] {
        let mut doc=html::parse("<body>Bonjour, cette page est entièrement écrite en français. Nous sommes très heureux de vous accueillir dans notre maison et de vous présenter notre nouvelle collection de livres pour les enfants.</body>");
        prepare(id, std::slice::from_ref(&ext), url, &mut doc);
    }
    ext.broker.action(1, false);
    wait_for_worker(&ext, "en/fr");
    let popup = ext.broker.endpoint(Role::Popup(1));
    assert!(popup(r#"{"op":"tabLanguage","args":{"tabId":2}}"#).contains("error"));
    assert!(popup(r#"{"op":"detectLanguage","args":{"text":""}}"#).contains(r#""languages":[]"#));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tab_audio_produces_opus_and_independent_tracks() {
    use base64::Engine as _;
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let (mut socket, _) = server.accept().unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><link rel=icon href='data:,'></head><body style='background:green'>live<script>const ctx=new AudioContext(),osc=ctx.createOscillator(),amp=ctx.createGain();osc.frequency.value=440;amp.gain.value=.5;osc.connect(amp).connect(ctx.destination);osc.start();</script></body></html>").unwrap();
    });
    let root = runtime_fixture(
        "audio-tab",
        r#"{"name":"Tone","version":"1","manifest_version":3,"permissions":["tabCapture","storage"],"action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
    let mixed=false;
    chrome.action.onClicked.addListener(async()=>{
      try{
        let stream;
        if(mixed){
          stream=await chrome.tabCapture.capture({audio:true,video:true,videoConstraints:{mandatory:{maxWidth:32,maxHeight:24}}});
        }else{
          const key=await chrome.tabCapture.getMediaStreamId();
          stream=await navigator.mediaDevices.getUserMedia({audio:{mandatory:{chromeMediaSource:"tab",chromeMediaSourceId:key}}});
        }
        const original=stream;
        stream=original.clone();
        const track=stream.getAudioTracks()[0];
        const filtered=new MediaStream([track,track]);
        if(filtered.getTracks().length!==1 || original.getAudioTracks()[0].id===track.id)throw Error("Invalid clone");
        filtered.removeTrack(track);
        for(const parent of original.getTracks())parent.stop();
        if(filtered.active||original.active||!stream.active)throw Error("Track ownership error");
        if(track.getSettings().sampleRate!==48000 || stream.getTracks().length!==(mixed?2:1)) throw Error("Missing audio");
        const recorder=new MediaRecorder(stream);
        const recording=new Promise((resolve,reject)=>{
          recorder.ondataavailable=e=>resolve(e.data);
          recorder.onerror=e=>reject(e.error);
        });
        const secondary=new MediaRecorder(new MediaStream([track]));
        const soundOnly=new Promise((resolve,reject)=>{
          secondary.ondataavailable=e=>resolve(e.data);
          secondary.onerror=e=>reject(e.error);
        });
        recorder.start();secondary.start();
        const reader=new MediaStreamTrackProcessor({track}).readable.getReader();
        let peak=0,frames=0;
        for(let i=0;i<25&&frames<11520;i++){
          const block=(await reader.read()).value;
          const data=new Float32Array(block.numberOfFrames);
          block.copyTo(data,{format:"f32-planar",planeIndex:0});
          for(let j=0;j<data.length;j+=16)peak=Math.max(peak,Math.abs(data[j]));
          frames+=block.numberOfFrames;
          block.close();
        }
        if(!(peak>.4&&peak<.6))throw Error("Bad peak "+peak);
        recorder.stop();secondary.stop();
        if(!(await soundOnly).size)throw Error("Missing second recording");
        const blob=await recording;
        const bytes=new Uint8Array(await blob.arrayBuffer());
        if(!bytes.length)throw Error("No recorded bytes");
        let raw="";
        for(let i=0;i<bytes.length;i+=4096)raw+=String.fromCharCode(...bytes.subarray(i,i+4096));
        await chrome.storage.local.set({media:btoa(raw)});
        track.stop();
        if(stream.active!==mixed)throw Error("Wrong remaining tracks");
        if(mixed)stream.getVideoTracks()[0].stop();
        chrome.action.setTitle({title:mixed?"combined":"audio"});
        mixed=true;
      }catch(e){chrome.action.setTitle({title:String(e)});}
    });
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    let mut engine = crate::Engine::with_font(None);
    engine.bind_extension_tab(45);
    assert!(engine.ensure_default_font(include_bytes!("../../../desktop/assets/Inter-Regular.ttf")));
    engine.set_viewport(160, 120, 1.);
    engine.add_extension(ext.clone());
    assert_eq!(engine.load_url(&url), 0);
    thread.join().unwrap();
    let popup = ext.broker.endpoint(Role::Popup(45));
    assert!(
        !popup(r#"{"op":"tabUpdate","args":{"tabId":45,"muted":true,"token":42}}"#)
            .contains("error")
    );
    let request = engine.take_extension_requests().pop().unwrap();
    let TabOperation::Update {
        mute: Some(change), ..
    } = &request.operation
    else {
        panic!("Expected mute command")
    };
    engine.set_extension_mute(change.clone());
    request.complete(Ok(Some((45, true))));
    assert!(popup("").contains("mutedInfo"));
    // Capture must still receive the source signal while the speaker output is muted.
    for (old, new) in [("Tone", "audio"), ("audio", "combined")] {
        ext.broker.action(45, false);
        for _ in 0..500 {
            engine.tick_extension_captures(true);
            if ext.broker.label() != old {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(ext.broker.label(), new);
        assert!(!engine.extension_recording());
        let reply: serde_json::Value =
            serde_json::from_str(&popup(r#"{"op":"get","args":{"area":"local"}}"#)).unwrap();
        let data = base64::engine::general_purpose::STANDARD
            .decode(reply["value"]["media"].as_str().unwrap())
            .unwrap();
        let tabs: serde_json::Value = serde_json::from_str(&popup(
            r#"{"op":"query","args":{"muted":true,"audible":true}}"#,
        ))
        .unwrap();
        assert_eq!(tabs["value"][0]["id"], 45, "{tabs}");
        assert_eq!(tabs["value"][0]["mutedInfo"]["reason"], "extension");
        assert!(data.windows(8).any(|w| w == b"OpusHead"));
        assert_eq!(data.windows(5).any(|w| w == b"V_AV1"), new == "combined");
        if let Some(folder) = std::env::var_os("TEST_AUDIO_OUTPUT") {
            fs::write(
                std::path::Path::new(&folder).join(format!("{new}.webm")),
                data,
            )
            .unwrap();
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn isolated_network_replies_and_user_world_connection_policy() {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    server.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..400 {
            if let Ok((mut socket, _)) = server.accept() {
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&socket).lines();
                let request = reader.next().unwrap().unwrap();
                let path = request.split_ascii_whitespace().nth(1).unwrap();
                for line in reader {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{path}",path.len()).unwrap();
                seen.push(path.to_string());
                if seen.len() >= 2 {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        seen.sort();
        seen
    });
    let root = runtime_fixture(
        "world-network",
        r#"{"name":"Network","version":"1","manifest_version":3,
    "action":{},"permissions":["userScripts"],"host_permissions":["http://127.0.0.1/*"],
    "content_scripts":[{"matches":["http://127.0.0.1/*"],"js":["content.js"]}],"background":{"service_worker":"worker.js"}}"#,
        &[
            (
                "content.js",
                r#"fetch("/content").then(r=>r.text()).then(v=>document.body.id=v).catch(e=>document.body.id=String(e))"#,
            ),
            (
                "worker.js",
                r#"
        (async()=>{
          const u=chrome.userScripts;
          await u.configureWorld({worldId:"quiet",csp:"connect-src 'none';"});
          await u.configureWorld({worldId:"quiet",messaging:true});
          await u.configureWorld({worldId:"allowed",csp:"connect-src 'self'"});
          await u.register([
            {id:"quiet",worldId:"quiet",matches:["<all_urls>"],js:[{code:"fetch('/forbidden').then(()=>document.body.title='leaked',()=>document.body.title='blocked')"}]},
            {id:"allowed",worldId:"allowed",matches:["<all_urls>"],js:[{code:"fetch('/user').then(r=>r.text()).then(text=>document.body.className=text)"}]}
          ]);
          chrome.action.setTitle({title:"ready"});
        })().catch(e=>chrome.action.setTitle({title:String(e)}));
        "#,
            ),
        ],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "ready");
    let mut doc = html::parse("<body>network</body>");
    let plan = prepare(3, std::slice::from_ref(&ext), &url, &mut doc);
    let (session, _, notes) = start_session(doc, &url, None, plan);
    let session = session.unwrap();
    let paths = server.join().unwrap();
    assert_eq!(paths, ["/content", "/user"], "{notes:?}");
    session.tick();
    assert_eq!(
        session
            .repl_eval("[document.body.id,document.body.className,document.body.title].join('|')")
            .0,
        "/content|/user|blocked"
    );
    let endpoint = ext.broker.endpoint(Role::Popup(3));
    assert!(
        endpoint(r#"{"op":"userScripts.configureWorld","args":{"csp":"script-src 'none'"}}"#)
            .contains("error")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reading_list_and_top_sites_share_profile_without_history_events() {
    use serde_json::{json, Value};
    let dir = runtime_fixture(
        "reading-list",
        r#"{"manifest_version":3,"name":"Reading","version":"1","permissions":["readingList","topSites"],"action":{},"background":{"service_worker":"worker.js"}}"#,
        &[(
            "worker.js",
            r#"
    const list=chrome.readingList, url="https://first.test/";
    list.onEntryUpdated.addListener(async item=>{
        const matches=await list.query({hasBeenRead:true,title:"New"});
        if(matches.length===1&&item.url===url&&item.creationTime<=item.lastUpdateTime)
            chrome.action.setTitle({title:"updated"});
    });
    (async()=>{
        await list.addEntry({url,title:"First",hasBeenRead:false});
        await list.updateEntry({url,title:"New",hasBeenRead:true});
    })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
        )],
    );
    let profile = dir.join("profile");
    {
        let ext = Extension::load_with_profile(&dir, Some(&profile)).unwrap();
        wait_for_worker(&ext, "updated");
        let view = ext.broker.endpoint(Role::Popup(1));
        let history = ext.broker.history.as_ref().unwrap();
        for host in ["first", "first", "second"] {
            history
                .lock()
                .unwrap()
                .record(format!("https://{host}.test/"), host.into(), "link")
                .unwrap();
        }
        let result: Value = serde_json::from_str(&view(r#"{"op":"topSites"}"#)).unwrap();
        assert_eq!(
            result["value"][0],
            json!({"url":"https://first.test/","title":"first"})
        );
        assert!(!view("").contains("onVisited"));
        assert!(
            view(r#"{"op":"history","args":{"method":"search","details":{"text":""}}}"#)
                .contains("error")
        );
    }
    fs::write(dir.join("worker.js"), "").unwrap();
    let ext = Extension::load_with_profile(&dir, Some(&profile)).unwrap();
    let view = ext.broker.endpoint(Role::Popup(1));
    let call = |method: &str, details: Value| {
        serde_json::from_str::<Value>(&view(
            &json!({"op":"readingList","args":{"method":method,"details":details}}).to_string(),
        ))
        .unwrap()
    };
    let url = json!({"url":"https://first.test/"});
    assert_eq!(call("query", url.clone())["value"][0]["title"], "New");
    assert!(call("addEntry", url.clone())["error"].is_string());
    assert!(call("removeEntry", url)["error"].is_null());
    assert!(view("").contains("onEntryRemoved"));
    assert_eq!(call("query", json!({}))["value"], json!([]));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rtc_document_peers_negotiate_and_exchange_text_and_binary() {
    let root = runtime_fixture(
        "rtc",
        r#"{"name":"Peers","manifest_version":3,"version":"1","action":{"default_popup":"popup.html"}}"#,
        &[
            (
                "popup.html",
                "<body><script src='popup.js'></script></body>",
            ),
            (
                "popup.js",
                r#"
        const a=new RTCPeerConnection(), b=new RTCPeerConnection();
        const ch=a.createDataChannel("notes",{protocol:"plain"});
        let got="";
        b.ondatachannel=e=>{
          const remote=e.channel;
          remote.onmessage=e=>{
            if(typeof e.data==="string")got=e.data;
            else remote.send(remote.label+"/"+remote.protocol+"/"+got+"/"+new Uint8Array(e.data).join());
          };
        };
        ch.onopen=()=>{ch.send("hello");ch.send(new Uint8Array([0,255,3]));};
        ch.onmessage=async e=>{
          const stats=Array.from((await a.getStats()).values())[0];
          document.body.id=e.data+"/"+stats.messagesReceived;
          a.close();b.close();
        };
        (async()=>{
          try{await a.addIceCandidate({candidate:"candidate:1 1 udp 2122260223 192.0.2.1 12345 typ host"});throw Error("Allowed unrelated peer");}
          catch(e){if(!String(e).includes("active extension peer"))throw e;}
          const offer=await a.createOffer();
          if((await a.createOffer()).sdp!==offer.sdp)throw Error("Repeated offer changed");
          await a.setLocalDescription(offer);await b.setRemoteDescription(offer);
          if(a.pendingLocalDescription.sdp!==b.pendingRemoteDescription.sdp||a.currentLocalDescription)throw Error("Pending SDP");
          const answer=await b.createAnswer();
          await b.setLocalDescription(answer);await a.setRemoteDescription(answer);
          if(a.currentRemoteDescription.sdp!==b.currentLocalDescription.sdp||b.pendingRemoteDescription)throw Error("Current SDP");
        })().catch(e=>document.body.id=String(e));
        "#,
            ),
        ],
    );
    let mut engine = crate::Engine::with_font(None);
    engine.add_extension(Extension::load(&root).unwrap());
    let mut popup = engine.extension_action(0).unwrap();
    let start = std::time::Instant::now();
    let result = loop {
        popup.tick();
        let status = popup.console_eval("document.body.id");
        if !status.is_empty() || start.elapsed() > std::time::Duration::from_secs(10) {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    };
    assert_eq!(result,"notes/plain/hello/0,255,3/1","{:?} {}",popup.console_lines(),popup.console_eval("[a.connectionState,b.connectionState,a.iceConnectionState,b.iceConnectionState,ch.readyState].join()"));
    assert_eq!(popup.console_eval("ch.readyState"), "closed");
    let untrusted = engine.extensions[0].broker.endpoint(Role::Content(1, 0));
    assert!(untrusted(r#"{"op":"rtc","args":{"method":"new","peer":9}}"#).contains("error"));
    assert_eq!(
        popup.console_eval("const abandoned=new RTCPeerConnection();abandoned.connectionState"),
        "new"
    );
    drop(popup);
    for _ in 0..100 {
        if engine.extensions[0].broker.active_peers() == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(engine.extensions[0].broker.active_peers(), 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn content_settings_block_scripts_keep_markup_and_filter_image_sources() {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/");
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        for line in BufReader::new(&socket).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><link rel=icon href='data:,'></head><body>kept<script>document.body.textContent='executed'</script></body></html>").unwrap();
    });
    let root = runtime_fixture(
        "content-settings",
        r#"{"name":"Rules","manifest_version":3,"version":"1","permissions":["contentSettings"],"action":{}}"#,
        &[],
    );
    let profile = root.join("profile");
    let configure = |bridge: &js::ExtensionBridge, kind: &str, method: &str, details: Value| {
        let reply: Value = serde_json::from_str(&bridge(
            &json!({"op":"contentSetting","args":{"kind":kind,"method":method,"details":details}})
                .to_string(),
        ))
        .unwrap();
        assert!(reply["error"].is_null(), "{reply}");
        reply["value"].clone()
    };
    {
        let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
        let bridge = ext.broker.endpoint(Role::Popup(1));
        configure(
            &bridge,
            "javascript",
            "set",
            json!({"primaryPattern":"<all_urls>","setting":"allow"}),
        );
        configure(
            &bridge,
            "javascript",
            "set",
            json!({"primaryPattern":format!("http://{addr}/*"),"setting":"block"}),
        );
        configure(
            &bridge,
            "images",
            "set",
            json!({"primaryPattern":"<all_urls>","secondaryPattern":"https://*.blocked.test/*","setting":"block"}),
        );
    }
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    let bridge = ext.broker.endpoint(Role::Popup(1));
    assert_eq!(
        configure(&bridge, "javascript", "get", json!({"primaryUrl":url}))["setting"],
        "block"
    );
    assert_eq!(
        configure(
            &bridge,
            "javascript",
            "get",
            json!({"primaryUrl":"http://127.0.0.1/"})
        )["setting"],
        "allow"
    );
    let mut engine = crate::Engine::with_font(None);
    engine.add_extension(ext.clone());
    assert_eq!(engine.load_url(&url), 0);
    server.join().unwrap();
    assert!(engine.visible_text().contains("kept"));
    assert!(engine.session.is_none());
    let _scope = network::enter(std::slice::from_ref(&ext));
    network::bind_document(&[ext], &url);
    let policy = network::current();
    assert!(policy.route("https://a.blocked.test/img", "image").is_err());
    assert!(policy.route("https://other.test/img", "image").is_ok());
    configure(&bridge, "images", "clear", json!({}));
    assert!(policy.route("https://a.blocked.test/img", "image").is_ok());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn proxy_auth_is_challenge_scoped_and_never_follows_redirects() {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for step in 0..8 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(4)))
                .unwrap();
            let mut lines = BufReader::new(&socket).lines().map(Result::unwrap);
            let first = lines.next().unwrap();
            let headers = lines.take_while(|s| !s.is_empty()).collect::<Vec<_>>();
            let auth = headers
                .iter()
                .find(|s| s.to_ascii_lowercase().starts_with("proxy-authorization:"));
            assert!(!headers
                .iter()
                .any(|s| s.to_ascii_lowercase().starts_with("authorization:")));
            if step >= 6 {
                assert!(first.starts_with("CONNECT "));
            } else {
                assert!(first.starts_with("GET "));
            }
            if step % 2 == 1 {
                assert!(auth.unwrap().ends_with("dTpw"));
            } else {
                assert!(auth.is_none());
            }
            let response=match step{
                1=>"200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                3=>"302 Found\r\nLocation: https://other.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                _=>"407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            };
            write!(socket, "HTTP/1.1 {response}").unwrap();
        }
    });
    let root = runtime_fixture(
        "proxy-auth",
        r#"{"name":"Auth","action":{},"version":"1","manifest_version":3,"permissions":["proxy","webRequest","webRequestAuthProvider"],"host_permissions":["*://proxy-target.invalid/*"],"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"chrome.webRequest.onAuthRequired.addListener((d,reply)=>{
        if(!d.isProxy||d.challenger.host!=="127.0.0.1"||d.statusCode!==407||d.scheme!=="basic"||(d.url.startsWith("http:")&&d.realm!=="test"))return reply({cancel:true});
        Promise.resolve().then(()=>reply({authCredentials:{username:"u",password:"p"}}));
      },{urls:["<all_urls>"]},["asyncBlocking"]);chrome.action.setTitle({title:"registered"});"#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "registered");
    let bridge = ext.broker.endpoint(Role::Popup(1));
    let response=bridge(&json!({"op":"proxy","args":{"method":"set","value":{"mode":"fixed_servers","rules":{"singleProxy":{"host":"127.0.0.1","port":port}}}}}).to_string());
    assert!(!response.contains("error"), "{response}");
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    let get = |url: &str| policy.fetch(url, "main_frame").map(|r| r.body);
    assert_eq!(get("http://proxy-target.invalid/ok").unwrap(), b"ok");
    assert!(get("http://proxy-target.invalid/redirect")
        .unwrap_err()
        .contains("redirect"));
    assert!(get("http://proxy-target.invalid/deny")
        .unwrap_err()
        .contains("authentication"));
    assert!(get("https://proxy-target.invalid/deny")
        .unwrap_err()
        .contains("authentication"));
    server.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rtc_stun_and_external_peers_require_grants_and_verify_transactions() {
    run_stun(std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
}
#[test]
fn rtc_ipv6_stun_and_external_peers() {
    match std::net::UdpSocket::bind("[::1]:0") {
        Ok(socket) => run_stun(socket),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
            ) => {}
        Err(e) => panic!("Cannot bind IPv6 loopback: {e}"),
    }
}
fn run_stun(socket: std::net::UdpSocket) {
    use std::time::Duration;
    socket
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let addr = socket.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let mut buf = vec![0u8; if addr.is_ipv6() { 44 } else { 32 }];
            let (n, source) = socket.recv_from(&mut buf).unwrap();
            assert_eq!(n, 20);
            assert_eq!(buf[..8], [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
            buf[0] = 1;
            buf[26..28].copy_from_slice(&(source.port() ^ 0x2112).to_be_bytes());
            if addr.is_ipv6() {
                buf[3] = 24;
                buf[20..26].copy_from_slice(&[0, 32, 0, 20, 0, 2]);
                buf.copy_within(4..20, 28);
                buf[43] ^= 1;
            } else {
                buf[3] = 12;
                buf[20..26].copy_from_slice(&[0, 32, 0, 8, 0, 1]);
                buf[28..].copy_from_slice(&(0x7f000001u32 ^ 0x2112a442).to_be_bytes());
            }
            buf[8] ^= 1;
            socket.send_to(&buf, source).unwrap();
            buf[8] ^= 1;
            socket.send_to(&buf, source).unwrap();
        }
    });
    exchange_external_data(
        serde_json::json!({"iceServers":[{"urls":format!("stun:{addr}")}]}),
        false,
    );
    server.join().unwrap();
}

#[test]
#[ignore = "requires an isolated loopback TURN server and TEST_TURN_PORT"]
fn rtc_turn_relay_only() {
    let port = std::env::var("TEST_TURN_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    exchange_external_data(
        serde_json::json!({"iceTransportPolicy":"relay","iceServers":[{"urls":format!("turn:127.0.0.1:{port}?transport=udp"),"username":"fixture","credential":"local-only"}]}),
        true,
    );
}

fn exchange_external_data(config: serde_json::Value, relay: bool) {
    use std::time::Duration;
    let mut browser = crate::Engine::with_font(None);
    let roots=["first-peer","second-peer"].map(|name|{
        let root=runtime_fixture(name,r#"{"name":"Peer","version":"1","manifest_version":3,"host_permissions":["https://127.0.0.1/*","https://[::1]/*"],"action":{"default_popup":"index.html"}}"#,
            &[("index.html","<body><script src='peer.js'></script>"),("peer.js",&format!("globalThis.pc=new RTCPeerConnection({config});globalThis.result='';pc.onicecandidateerror=e=>globalThis.result=e.errorText;"))]);
        browser.add_extension(Extension::load(&root).unwrap());
        root
    });
    let mut a = browser.extension_action(0).unwrap();
    let mut b = browser.extension_action(1).unwrap();
    let wait = |page: &mut crate::Engine| {
        for _ in 0..400 {
            page.tick();
            let s = page.console_eval("globalThis.result");
            if !s.is_empty() {
                return s;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no RTC result: {:?}", page.console_lines())
    };
    assert_eq!(a.console_eval("try{new RTCPeerConnection({iceServers:[{urls:'stun:not-granted.invalid'}]});'allowed'}catch(e){'denied'}"),"denied");
    a.console_eval("const ch=pc.createDataChannel('external');ch.onopen=()=>ch.send('from another extension');pc.setLocalDescription().then(()=>result=JSON.stringify(pc.localDescription)).catch(e=>result=String(e))");
    let offer = wait(&mut a);
    assert!(offer.contains("candidate:"), "{offer}");
    if config.to_string().contains("[::1]") {
        assert!(offer.contains(" ::1 "), "{offer}");
    }
    b.console_eval(&format!("pc.ondatachannel=e=>e.channel.onmessage=e=>result=e.data;pc.setRemoteDescription({offer}).then(()=>pc.setLocalDescription()).then(()=>result=JSON.stringify(pc.localDescription)).catch(e=>result=String(e))"));
    let answer = wait(&mut b);
    assert!(answer.contains("candidate:"), "{answer}");
    if relay {
        for s in [&offer, &answer] {
            assert!(
                s.contains("typ relay") && !s.contains("typ host") && !s.contains("typ srflx"),
                "{s}"
            );
        }
    }
    b.console_eval("result=''");
    a.console_eval(&format!("pc.setRemoteDescription({answer})"));
    for _ in 0..400 {
        a.tick();
        b.tick();
        if !b.console_eval("result").is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        b.console_eval("result"),
        "from another extension",
        "{} / {}",
        a.console_eval("pc.connectionState"),
        b.console_eval("pc.connectionState")
    );
    for root in roots {
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn rtc_audio_round_trips_through_opus_and_remote_track_processor() {
    let root = runtime_fixture(
        "rtc-audio",
        r#"{"manifest_version":3,"name":"Audio","version":"1","action":{"default_popup":"index.html"}}"#,
        &[
            ("index.html", "<body><script src='audio.js'></script>"),
            (
                "audio.js",
                r#"
          const a=new RTCPeerConnection(), b=new RTCPeerConnection();
          const output=s=>document.body.id=String(s);
          a.onerror=b.onerror=e=>output(e.error);
          const track=new MediaStreamTrackGenerator({kind:"audio"});
          const writer=track.writable.getWriter();
          const sender=a.addTrack(track);
          b.ontrack=async e=>{
            try{
              if(e.track!==b.getReceivers()[0].track||e.streams[0].getAudioTracks()[0]!==e.track)throw Error("wrong remote track");
              const reader=new MediaStreamTrackProcessor({track:e.track}).readable.getReader();
              let peak=0,changes=0,previous=0;
              for(let i=0;i<8;i++){
                const {value}=await reader.read();
                const samples=new Int16Array(value.numberOfFrames);value.copyTo(samples);value.close();
                for(const s of samples){if(s>0&&previous<=0)changes++;peak=Math.max(peak,Math.abs(s));previous=s;}
              }
              if(peak<3000||changes<45||changes>100)throw Error("invalid tone "+peak+"/"+changes);
              a.removeTrack(sender);a.close();b.close();
              output(e.track.readyState);
            }catch(e){output(e);}
          };
          (async()=>{
            await a.setLocalDescription();await b.setRemoteDescription(a.localDescription);
            await b.setLocalDescription();await a.setRemoteDescription(b.localDescription);
            for(let i=0;i<16;i++){
              const data=new Int16Array(960);
              for(let j=0;j<960;j++)data[j]=Math.round(14000*Math.sin((i*960+j)*2*Math.PI*440/48000));
              await writer.write(new AudioData({format:"s16",sampleRate:48000,numberOfChannels:1,numberOfFrames:960,timestamp:i*20000,data}));
            }
          })().catch(output);
        "#,
            ),
        ],
    );
    let mut browser = crate::Engine::with_font(None);
    browser.add_extension(Extension::load(&root).unwrap());
    let mut page = browser.extension_action(0).unwrap();
    for _ in 0..600 {
        page.tick();
        if !page.console_eval("document.body.id").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        page.console_eval("document.body.id"),
        "ended",
        "{:?} {}",
        page.console_lines(),
        page.console_eval(
            "[a.connectionState,b.connectionState,b.getReceivers().length,track.readyState].join()"
        )
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rtc_video_round_trips_av1_pixels() {
    let root = runtime_fixture(
        "rtc-video",
        r#"{"manifest_version":3,"name":"Camera","version":"1","action":{"default_popup":"index.html"}}"#,
        &[
            ("index.html", "<body><script src='video.js'></script>"),
            (
                "video.js",
                r#"
        const a=new RTCPeerConnection(),b=new RTCPeerConnection();
        const report=s=>document.body.id=String(s);
        a.onerror=b.onerror=e=>report(e.error);
        const track=new MediaStreamTrackGenerator({kind:"video"}),writer=track.writable.getWriter();
        a.ontrack=async e=>{
          try{
            const reader=new MediaStreamTrackProcessor({track:e.track}).readable.getReader();
            const {value}=await reader.read(), bytes=new Uint8Array(value.allocationSize());
            await value.copyTo(bytes);
            if(value.codedWidth!==32||value.codedHeight!==24||bytes[0]>30||bytes[1]<215||bytes[2]>30||bytes[3]!==255)throw Error("Wrong pixels "+bytes.slice(0,4));
            value.close();a.close();b.close();report("received");
          }catch(e){report(e);}
        };
        (async()=>{
          await a.setLocalDescription(await a.createOffer({offerToReceiveVideo:true}));
          await b.setRemoteDescription(a.localDescription);
          b.addTrack(track);
          await b.setLocalDescription();await a.setRemoteDescription(b.localDescription);
          const data=new Uint8Array(32*24*4);
          for(let i=0;i<data.length;i+=4){data[i+1]=255;data[i+3]=255;}
          for(let i=0;i<3;i++)await writer.write(new VideoFrame(data,{format:"RGBA",codedWidth:32,codedHeight:24,timestamp:100000*i}));
        })().catch(report);
        "#,
            ),
        ],
    );
    let mut browser = crate::Engine::with_font(None);
    browser.add_extension(Extension::load(&root).unwrap());
    let mut page = browser.extension_action(0).unwrap();
    for _ in 0..600 {
        page.tick();
        if !page.console_eval("document.body.id").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        page.console_eval("document.body.id"),
        "received",
        "{:?} {}",
        page.console_lines(),
        page.console_eval(
            "[a.connectionState,b.connectionState,b.getReceivers().length,track.readyState].join()"
        )
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn privacy_settings_control_page_headers_and_external_udp_by_profile() {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let lines = BufReader::new(&socket)
            .lines()
            .map(Result::unwrap)
            .take_while(|s| !s.is_empty())
            .collect::<Vec<_>>();
        assert!(lines.iter().any(|s| s.eq_ignore_ascii_case("DNT: 1")));
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><head><link rel=icon href='data:,'></head><body><script>document.body.id=navigator.doNotTrack;</script></body></html>").unwrap();
    });
    let root = runtime_fixture(
        "privacy",
        r#"{"name":"Privacy","version":"1","manifest_version":3,"permissions":["privacy"],"host_permissions":["https://127.0.0.1/*"],"action":{},"background":{"service_worker":"bg.js"}}"#,
        &[(
            "bg.js",
            r#"
        const {network,websites}=chrome.privacy;
        const changed=new Promise(resolve=>websites.doNotTrackEnabled.onChange.addListener(d=>{if(d.value)resolve(1);}));
        (async()=>{
          for (const setting of [network.networkPredictionEnabled, websites.hyperlinkAuditingEnabled]) {
            const info=await setting.get({});
            if(info.value!==false||info.levelOfControl!=="not_controllable")throw Error("Unexpected policy");
            if(await setting.set({value:true}).then(()=>true,()=>false))throw Error("Writable policy");
            await setting.clear({});
          }
          await websites.doNotTrackEnabled.set({value:true});
          await websites.referrersEnabled.set({value:false});
          await network.webRTCIPHandlingPolicy.set({value:"disable_non_proxied_udp"});
          const state=await websites.doNotTrackEnabled.get({});
          chrome.action.setTitle({title:state.levelOfControl+"/"+await changed});
        })().catch(e=>chrome.action.setTitle({title:String(e)}));
    "#,
        )],
    );
    let profile = root.join("profile");
    let ext = Extension::load_with_profile(&root, Some(&profile)).unwrap();
    wait_for_worker(&ext, "controlled_by_this_extension/1");
    let mut browser = crate::Engine::with_font(None);
    browser.add_extension(ext.clone());
    assert_eq!(browser.load_url(&url), 0);
    server.join().unwrap();
    assert_eq!(browser.console_eval("document.body.id"), "1");
    let bridge = ext.broker.endpoint(Role::Popup(1));
    let call = |op: &str, args: Value| {
        serde_json::from_str::<Value>(&bridge(&json!({"op":op,"args":args}).to_string())).unwrap()
    };
    assert!(call(
        "rtc",
        json!({"method":"new","peer":1,"servers":["stun:127.0.0.1:30000"]})
    )["error"]
        .is_string());
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    let mut headers = vec![
        ("Referer".into(), "https://example.test/".into()),
        ("dnt".into(), "0".into()),
    ];
    policy.headers(&url, "main_frame", "GET", false, &mut headers);
    assert_eq!(headers, vec![("DNT".to_string(), "1".to_string())]);
    assert!(call("privacy",json!({"key":"doNotTrackEnabled","method":"set","value":false,"scope":"incognito_session_only"}))["error"].is_string());
    assert!(policy.do_not_track());
    call(
        "privacy",
        json!({"key":"doNotTrackEnabled","method":"clear"}),
    );
    assert!(!policy.do_not_track());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mv2_header_decisions_apply_before_network_and_cookie_storage() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for path in ["edit", "cancel-response"] {
            let (mut socket, _) = listener.accept().unwrap();
            let headers = BufReader::new(&socket)
                .lines()
                .map(Result::unwrap)
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>();
            assert!(headers[0].contains(path));
            assert!(headers
                .iter()
                .any(|s| s.eq_ignore_ascii_case("Accept-Language: de")));
            assert!(!headers
                .iter()
                .any(|s| s.starts_with("Authorization:") || s.contains("injected")));
            let cookie = if path == "edit" {
                ""
            } else {
                "Set-Cookie: blocked_response=leaked; Path=/cancel-response\r\n"
            };
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Language: en\r\n{cookie}Content-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
        }
    });
    let root = runtime_fixture(
        "request-headers",
        r#"{"name":"Headers","version":"1","manifest_version":2,"browser_action":{},"permissions":["webRequest","webRequestBlocking","http://127.0.0.1/*"],"background":{"scripts":["bg.js"]}}"#,
        &[(
            "bg.js",
            r#"
      const filter={urls:["<all_urls>"]};
      chrome.webRequest.onBeforeSendHeaders.addListener(d=>{
        if(d.url.endsWith("cancel-request"))return {cancel:true};
        d.requestHeaders.push({name:"Accept-Language",value:"de"},{name:"Authorization",value:"injected"});
        return {requestHeaders:d.requestHeaders};
      },filter,["blocking","requestHeaders"]);
      chrome.webRequest.onHeadersReceived.addListener(d=>{
        if(d.url.endsWith("cancel-response"))return {cancel:true};
        return {responseHeaders:[{name:"Content-Language",value:"fr"},{name:"Set-Cookie",value:"injected=yes"}]};
      },filter,["blocking","responseHeaders"]);
      chrome.browserAction.setTitle({title:"ready"});
    "#,
        )],
    );
    let ext = Extension::load(&root).unwrap();
    wait_for_worker(&ext, "ready");
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    let get = |path: &str| policy.fetch(&format!("{base}/{path}"), "main_frame");
    assert!(get("cancel-request").is_err());
    let response = get("edit").unwrap();
    assert!(response
        .headers
        .iter()
        .any(|(k, v)| k == "content-language" && v == "fr"));
    assert!(!response.headers.iter().any(|(_, v)| v.contains("injected")));
    assert!(get("cancel-response").is_err());
    server.join().unwrap();
    assert!(
        !net::cookies_for_request(&format!("{base}/cancel-response")).contains("blocked_response=")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mv2_background_document_exposes_current_classic_script() {
    let path = runtime_fixture(
        "current-script",
        r#"{"name":"Classic","version":"1","manifest_version":2,"background":{"page":"background.html"}}"#,
        &[("background.html", r#"<script src="main.js"></script>"#),
          ("main.js", "if (!(document instanceof HTMLDocument) || !document.currentScript.src.endsWith('main.js')) throw Error('missing script URL')")],
    );
    Extension::load(&path).unwrap();
    fs::remove_dir_all(path).unwrap();
}

#[test]
#[ignore = "set UBLOCK_ORIGIN_DIR to the extracted Chromium MV2 release"]
fn ublock_origin_full() {
    let root = std::path::PathBuf::from(std::env::var_os("UBLOCK_ORIGIN_DIR").unwrap());
    let ext = Extension::load(&root).unwrap();
    let _scope = network::enter(std::slice::from_ref(&ext));
    let policy = network::current();
    let start = std::time::Instant::now();
    while policy
        .watch("https://ad.doubleclick.net/ad.js", "script", "GET")
        .is_ok()
    {
        assert!(
            start.elapsed().as_secs() < 12,
            "uBlock Origin did not cancel the EasyList request"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(policy
        .watch("https://example.org/main.js", "script", "GET")
        .is_ok());
}
