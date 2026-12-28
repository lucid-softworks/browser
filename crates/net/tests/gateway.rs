use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

#[test]
fn local_gateway() {
    // Configure only a child process, never mutate the test runner's environment.
    if std::env::var_os("BROWSER_GATEWAY_TEST_CHILD").is_none() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let lines: Vec<_> = BufReader::new(&socket)
                .lines()
                .map(Result::unwrap)
                .take_while(|s| !s.is_empty())
                .collect();
            assert_eq!(lines[0], "GET /docs/?q=1 HTTP/1.1");
            assert!(lines.iter().any(
                |line| line.to_lowercase() == format!("host: site-test.ipns.localhost:{port}")
            ));
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").unwrap();
        });
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("BROWSER_GATEWAY_TEST_CHILD", "1")
            .env_remove("BROWSER_IPFS_PEER")
            .env("BROWSER_IPFS_GATEWAY", format!("http://localhost:{port}"))
            .env("BROWSER_ENS_GATEWAY", "https://eth.example")
            .env("NET_CACHE_DIR", "")
            .status()
            .unwrap();
        assert!(status.success());
        server.join().unwrap();
        return;
    }
    let target = net::navigation_target("ipns://site.test/docs/?q=1#part").unwrap();
    assert!(!target.https_defaulted);
    let mut body = Vec::new();
    let meta =
        net::fetch_navigation(&target.url, &mut |bytes| body.extend_from_slice(bytes)).unwrap();
    assert_eq!(body, b"hello");
    let base = wurl::Url::parse(&meta.final_url).unwrap();
    let asset = wurl::Url::parse_with_base("style.css", &base).unwrap();
    assert_eq!(asset.origin(), base.origin());
    assert_eq!(asset.path_str(), "/docs/style.css");
    for (a, b, parent) in [
        ("ipns://site.test", "ipns://other.test", "ipns.localhost"),
        ("alice.eth", "bob.eth", "eth.example"),
    ] {
        let a = net::navigation_target(a).unwrap().url;
        let b = net::navigation_target(b).unwrap().url;
        assert_ne!(
            wurl::Url::parse(&a).unwrap().origin(),
            wurl::Url::parse(&b).unwrap().origin()
        );
        assert!(!net::set_cookie(&a, &format!("shared=x; Domain={parent}")));
        assert!(net::set_cookie_from_http(
            &format!("https://{parent}/"),
            &format!("parent=x; Domain={parent}")
        ));
        assert!(net::set_cookie(&a, "own=y"));
        assert_eq!(net::cookies_for_document(&a), "own=y");
        assert_eq!(net::cookies_for_request(&b), "");
    }
}
