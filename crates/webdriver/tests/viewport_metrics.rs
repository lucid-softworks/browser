//! The headless window and viewport have the same dimensions, including after a resize.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use webdriver::json::{parse, Json};

/// Minimal HTTP client: send one request, read the full response, return (status, body).
fn request(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).unwrap();
    let text = String::from_utf8_lossy(&resp).to_string();
    let status: u16 = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|x| x.1)
        .unwrap_or("")
        .to_string();
    (status, body)
}

/// Extract `.value` from a `{"value": ...}` response body.
fn value(body: &str) -> Json {
    parse(body)
        .and_then(|v| v.get("value").cloned())
        .unwrap_or(Json::Null)
}

fn navigate(port: u16, sid: &str, page: &str) {
    let path = std::env::temp_dir().join(page);
    std::fs::write(&path, "<html><body>x</body></html>").unwrap();
    let nav = Json::Obj(
        [(
            "url".to_string(),
            Json::Str(format!("file://{}", path.display())),
        )]
        .into_iter()
        .collect(),
    )
    .to_string();
    let (st, body) = request(port, "POST", &format!("/session/{sid}/url"), Some(&nav));
    assert_eq!(st, 200, "navigate body: {body}");

    let _ = std::fs::remove_file(&path);
}

fn assert_window_size(port: u16, sid: &str, width: u32, height: u32) {
    // WPT adds the outer-minus-inner difference when sizing its reftest viewport.
    let script =
        r#"{"script":"return [innerWidth, innerHeight, outerWidth, outerHeight]","args":[]}"#;
    let (st, body) = request(
        port,
        "POST",
        &format!("/session/{sid}/execute/sync"),
        Some(script),
    );
    assert_eq!(st, 200, "execute body: {body}");
    assert_eq!(
        value(&body),
        Json::Arr(
            [width, height, width, height]
                .map(|n| Json::Num(n as f64))
                .into()
        )
    );
}

#[test]
fn session_window_size_is_seeded_into_page_js() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        webdriver::server::serve(listener).unwrap();
    });
    std::thread::sleep(Duration::from_millis(50));

    let (st, body) = request(
        port,
        "POST",
        "/session",
        Some(r#"{"capabilities":{"alwaysMatch":{}}}"#),
    );
    assert_eq!(st, 200, "new session body: {body}");
    let sid = value(&body)
        .get("sessionId")
        .and_then(|s| s.as_str())
        .expect("sessionId")
        .to_string();

    // Even a default-sized session must seed its own per-engine metrics before navigation.
    navigate(port, &sid, "wd_viewport_default.html");
    assert_window_size(port, &sid, 800, 600);

    // And the changed path still has to publish, so the fix can't be "always skip the guard".
    let rect = Json::Obj(
        [
            ("width".to_string(), Json::Num(500.0)),
            ("height".to_string(), Json::Num(400.0)),
        ]
        .into_iter()
        .collect(),
    )
    .to_string();
    let (st, body) = request(
        port,
        "POST",
        &format!("/session/{sid}/window/rect"),
        Some(&rect),
    );
    assert_eq!(st, 200, "set window rect body: {body}");
    assert_window_size(port, &sid, 500, 400);
    navigate(port, &sid, "wd_viewport_resized.html");
    assert_window_size(port, &sid, 500, 400);
}

#[test]
fn window_rect_validates_before_moving_or_resizing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || webdriver::server::serve(listener).unwrap());
    let (_, body) = request(port, "POST", "/session", Some(r#"{"capabilities":{}}"#));
    let response = value(&body);
    let sid = response.get("sessionId").unwrap().as_str().unwrap();
    let path = format!("/session/{sid}/window/rect");
    let set = |input| request(port, "POST", &path, Some(input));
    let (status, body) = set(r#"{"x":-10.5,"y":29.75,"width":501.9,"height":389}"#);
    assert_eq!(status, 200);
    let original = parse(r#"{"x":-10,"y":29,"width":501,"height":389}"#).unwrap();
    assert_eq!(value(&body), original);
    for invalid in [
        "",
        "null",
        "false",
        "[]",
        "{",
        "{} extra",
        r#"{"width":01}"#,
        r#"{"width":640,"height":"480"}"#,
        r#"{"height":480,"x":true}"#,
        r#"{"width":-0.1}"#,
        r#"{"x":28,"height":2147483648}"#,
        r#"{"width":1e999}"#,
        r#"{"x":-2147483649}"#,
        r#"{"y":2147483648}"#,
    ] {
        let (status, body) = set(invalid);
        assert_eq!(status, 400, "{invalid}: {body}");
        assert_eq!(
            value(&body).get("error").unwrap().as_str(),
            Some("invalid argument")
        );
        assert_eq!(value(&request(port, "GET", &path, None).1), original);
    }
    assert_window_size(port, sid, 501, 389);
    let (status, body) = set(r#"{"x":-2147483648,"y":2147483647,"width":null}"#);
    assert_eq!(status, 200);
    let moved = parse(r#"{"x":-2147483648,"y":2147483647,"width":501,"height":389}"#).unwrap();
    assert_eq!(value(&body), moved);
    assert_eq!(value(&request(port, "GET", &path, None).1), moved);
    assert_window_size(port, sid, 501, 389);

    let (status, body) = request(
        port,
        "POST",
        &format!("/session/{sid}/execute/sync"),
        Some(
            r#"{"script":"return [screenX,screenLeft,screenY,screenTop,screen.availLeft,screen.availTop]"}"#,
        ),
    );
    assert_eq!(status, 200);
    assert_eq!(
        value(&body),
        parse("[-2147483648,-2147483648,2147483647,2147483647,0,0]").unwrap()
    );

    let window = format!("/session/{sid}/window");
    let first = value(&request(port, "GET", &window, None).1);
    let next = value(&request(port, "POST", &format!("{window}/new"), Some("{}")).1);
    let switch = |handle: &Json| {
        let body = format!(r#"{{"handle":{handle}}}"#);
        assert_eq!(request(port, "POST", &window, Some(&body)).0, 200);
    };
    switch(next.get("handle").unwrap());
    assert_eq!(set(r#"{"width":640,"x":42}"#).0, 200);
    assert_window_size(port, sid, 640, 389);
    switch(&first);
    assert_eq!(value(&request(port, "GET", &path, None).1), moved);
    assert_window_size(port, sid, 501, 389);
}
