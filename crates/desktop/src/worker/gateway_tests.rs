//! Exercise the real worker, HTTP transport and JS realm with no public network.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

fn serve(listener: TcpListener) {
    let port = listener.local_addr().unwrap().port();
    for stream in listener.incoming() {
        let Ok(mut socket) = stream else { break };
        let mut lines = BufReader::new(&socket).lines().map_while(Result::ok);
        let Some(request) = lines.next() else {
            continue;
        };
        for line in lines {
            if line.is_empty() {
                break;
            }
        }
        let path = request.split_whitespace().nth(1).unwrap();
        let external = format!("302 Found\r\nLocation: http://other.localhost:{port}/landing");
        let (status, mime, body) = match path {
            "/offline" => continue, // Simulate a gateway that drops the connection.
            "/start" => ("302 Found\r\nLocation: /docs/?v=1#intro", "text/plain", ""),
            "/leave" => (external.as_str(), "text/plain", ""),
            "/missing" => ("404 Not Found", "text/plain", "ENS content record missing"),
            "/docs/site.js" => (
                "200 OK",
                "application/javascript",
                "window.assetLoaded = 42",
            ),
            "/private" => ("200 OK", "text/plain", "secret"),
            "/public" => (
                "200 OK\r\nAccess-Control-Allow-Origin: *",
                "text/plain",
                "shared",
            ),
            "/docs/?v=1" => (
                "200 OK",
                "text/html",
                r#"<!doctype html><title>Gateway fixture</title><script src="site.js"></script><a href="next">Next</a>"#,
            ),
            _ => (
                "200 OK",
                "text/html",
                "<!doctype html><title>Destination</title>",
            ),
        };
        let _ = write!(socket,"HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
    }
}

#[test]
fn gateway_navigation() {
    // Run with process-local configuration and an empty storage profile.
    if std::env::var_os("GATEWAY_WORKER_TEST").is_none() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let profile = std::env::temp_dir().join(format!("gateway-{}-{port}", std::process::id()));
        let gateway = format!("http://localhost:{port}");
        std::thread::spawn(move || serve(listener));
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worker::gateway_tests::gateway_navigation",
                "--nocapture",
            ])
            .env("GATEWAY_WORKER_TEST", port.to_string())
            .env("BROWSER_STORAGE_DIR", &profile)
            .env_remove("BROWSER_IPFS_PEER")
            .env("BROWSER_IPFS_GATEWAY", &gateway)
            .env("BROWSER_ENS_GATEWAY", &gateway)
            .env("NET_CACHE_DIR", "")
            .status()
            .unwrap();
        let _ = std::fs::remove_dir_all(profile);
        assert!(status.success());
        return;
    }

    let port = std::env::var("GATEWAY_WORKER_TEST").unwrap();
    let mut tab = Tab::new(Default::default(), Arc::new(|| {}), false);
    let shutdown = AtomicBool::new(false);
    tab.engine.set_viewport(480, 320, 1.);
    tab.navigate("alice.eth/start".into(), true);
    assert_eq!(tab.snapshot.url, "alice.eth/docs/?v=1#intro");
    assert_eq!(
        tab.snapshot.gateway.as_ref().unwrap().provider,
        format!("localhost:{port}")
    );
    assert_eq!(tab.engine.console_eval("window.assetLoaded"), "42");
    tab.engine
        .console_eval("localStorage.setItem('owner', 'Alice')");
    for (path, expected) in [("private", "blocked"), ("public", "shared")] {
        let result = tab.engine.console_eval(&format!(
            r#"(() => {{
            const request = new XMLHttpRequest();
            request.open("GET","http://bob.localhost:{port}/{path}",false);
            try {{ request.send(); return request.responseText; }} catch {{ return 'blocked'; }}
        }})()"#
        ));
        assert_eq!(result, expected);
    }
    tab.engine
        .console_eval("document.querySelector('a').click()");
    tab.follow_page_navigation(&shutdown, None);
    assert_eq!(tab.snapshot.url, "alice.eth/docs/next");
    tab.handle(Command::Back);
    assert_eq!(tab.snapshot.url, "alice.eth/docs/?v=1#intro");
    tab.handle(Command::Forward);
    tab.handle(Command::Reload);
    assert_eq!(tab.snapshot.url, "alice.eth/docs/next");
    assert_eq!(
        tab.engine.console_eval("localStorage.getItem('owner')"),
        "Alice"
    );
    tab.navigate("bob.eth/".into(), true);
    assert_eq!(
        tab.engine
            .console_eval("localStorage.getItem('owner') === null"),
        "true"
    );
    let cid = "QmdfTbBqBPQ7VNxZEYEj14VmRuZBkqFbiwReogJgS1zR1n";
    tab.navigate(format!("ipfs://{cid}/walk"), true);
    assert_eq!(tab.snapshot.url, format!("ipfs://{cid}/walk"));
    let document = tab.snapshot.document_id;
    tab.engine.console_eval("location.hash = 'details'");
    tab.follow_page_navigation(&shutdown, None);
    assert_eq!(tab.snapshot.url, format!("ipfs://{cid}/walk#details"));
    assert_eq!(tab.snapshot.document_id, document);
    tab.handle(Command::Back);
    assert_eq!(tab.snapshot.url, format!("ipfs://{cid}/walk"));
    tab.navigate("ipns://site.example/leave".into(), true);
    assert_eq!(
        tab.snapshot.url,
        format!("http://other.localhost:{port}/landing")
    );
    assert!(tab.snapshot.gateway.is_none());
    tab.navigate("alice.eth/missing".into(), true);
    assert!(tab.snapshot.error.is_some());
    assert_eq!(tab.snapshot.url, "alice.eth/missing");
    tab.navigate("ipns://site.example/offline".into(), true);
    assert!(tab.snapshot.error.is_some());
    assert_eq!(tab.snapshot.url, "ipns://site.example/offline");
    tab.navigate("ipfs://bad/".into(), true);
    assert!(tab.snapshot.error.is_some());
    assert!(tab.snapshot.gateway.is_none());
}

#[test]
fn native_site_reloads_offline_and_fails_closed_on_corruption() {
    // Fixture is a UnixFS directory linking the two raw leaves below. Keep
    // its known CID independent of the browser's encoder and hash checks.
    const ROOT: &str = "ipfs://bafybeiahx4tp5ntoyazy2brcr6obl7nayaibjz5oyvioduizxp2z4c42zy/";
    if std::env::var_os("NATIVE_IPFS_WORKER_TEST").is_none() {
        let dir = std::env::temp_dir().join(format!(
            "browser-ipfs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let cache = dir.join("ipfs-v1");
        std::fs::create_dir(&cache).unwrap();
        std::fs::write(
            cache.join("bafybeiahx4tp5ntoyazy2brcr6obl7nayaibjz5oyvioduizxp2z4c42zy.block"),
            include_bytes!("../../tests/fixtures/ipfs/directory.dag-pb"),
        )
        .unwrap();
        std::fs::write(cache.join("bafkreih52rdy2yl72u7bsrc4tffgseyjmy6dtnczyygbthllqeksyhm5ea.block"),r#"<!doctype html><title>Field notes</title><h1>Coastal walks</h1><script src="site.js"></script>"#).unwrap();
        std::fs::write(
            cache.join("bafkreif7pf4ioj5n7xp5bipka67eashdty2a2xxokk4aeoaeai3pfdpqki.block"),
            r#"document.title="Verified site";"#,
        )
        .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worker::gateway_tests::native_site_reloads_offline_and_fails_closed_on_corruption",
                "--nocapture",
            ])
            .env("NATIVE_IPFS_WORKER_TEST", &cache)
            .env("NET_CACHE_DIR", &dir)
            .env("BROWSER_STORAGE_DIR", dir.join("storage"))
            .env("BROWSER_IPFS_PEER", "offline")
            .env("BROWSER_IPFS_GATEWAY", "http://localhost:1")
            .status()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.success());
        return;
    }
    let mut tab = Tab::new(Default::default(), Arc::new(|| {}), false);
    tab.engine.set_viewport(640, 400, 1.);
    tab.navigate(format!("{ROOT}?page=1#notes"), true);
    assert_eq!(tab.snapshot.url, format!("{ROOT}?page=1#notes"));
    assert!(tab.snapshot.verified_ipfs);
    assert!(tab.snapshot.gateway.is_none());
    assert_eq!(tab.snapshot.title, "Verified site");
    assert_eq!(
        tab.engine.console_eval("location.origin"),
        ROOT.trim_end_matches('/')
    );
    tab.handle(Command::Reload);
    assert_eq!(tab.snapshot.title, "Verified site");
    let cache = std::path::PathBuf::from(std::env::var_os("NATIVE_IPFS_WORKER_TEST").unwrap());
    std::fs::write(
        cache.join("bafkreih52rdy2yl72u7bsrc4tffgseyjmy6dtnczyygbthllqeksyhm5ea.block"),
        b"<title>Not verified</title>",
    )
    .unwrap();
    tab.handle(Command::Reload);
    assert!(!tab.snapshot.verified_ipfs);
    assert!(tab.snapshot.error.is_some());
    assert!(tab.snapshot.gateway.is_none());
}
