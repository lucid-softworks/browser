//! Run one unmodified Khronos WebGL conformance page from a local checkout.
use std::time::{Duration, Instant};

fn main() {
    let path = std::fs::canonicalize(std::env::args().nth(1).expect("expected a test page"))
        .expect("test page must exist");
    let mut engine = engine::Engine::new();
    // Match the desktop and WebDriver event loop. Draining tasks during
    // navigation lets early animation frames run on the virtual load clock
    // and later ones on the host clock, distorting timed comparisons.
    if std::env::var_os("WEBGL_TEST_EAGER_LOAD").is_none() {
        engine.defer_startup_tasks();
    }
    engine.set_viewport(640, 480, 1.);
    // Shared WebGL 1/2 tests select their context from the harness query.
    // file:// loads do not support query parameters in Browser.
    let url = match std::env::var("WEBGL_TEST_PORT") {
        Ok(port) => {
            let port: u16 = port.parse().expect("expected a local fixture server port");
            let root = path
                .ancestors()
                .find(|p| p.ends_with("sdk/tests"))
                .expect("expected sdk/tests");
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            format!("http://127.0.0.1:{port}/{relative}?webglVersion=2&quiet=1")
        }
        Err(_) => format!("file://{}", path.display()),
    };
    let navigation = Instant::now();
    assert_eq!(engine.load_url(&url), 0);
    if std::env::var_os("VERBOSE").is_some() {
        eprintln!("Navigation took {:?}", navigation.elapsed());
    }
    let wait = std::env::var("WEBGL_TEST_WAIT_SECONDS")
        .map(|s| s.parse().expect("expected a wait in seconds"))
        .unwrap_or(3);
    let start = Instant::now();
    loop {
        let mut status = engine.console_eval(
            "typeof RESULTS==='undefined'?'no harness':[!!window._didNotifyFinishedToHarness,RESULTS.pass,RESULTS.fail].join()",
        );
        // Legacy conformance/more pages use unit.js, which reports one
        // result per named test and writes its final status to the DOM.
        if status == "no harness" && path.components().any(|c| c.as_os_str() == "more") {
            status = engine.console_eval(
                r#"(() => {
                    const s = document.getElementById('test-status')?.textContent;
                    if ((s !== 'PASS' && s !== 'FAIL') || typeof __testFailCount__ !== 'number')
                        return 'no harness';
                    const count = document.querySelectorAll('#test-log > div > h2').length;
                    if (!count || count < __testFailCount__ || (s === 'PASS') !== (__testFailCount__ === 0))
                        return 'no harness';
                    return [true, count - __testFailCount__, __testFailCount__].join();
                })()"#,
            );
        }
        if status.starts_with("true,") || start.elapsed() > Duration::from_secs(wait) {
            println!("{} {}", path.display(), status);
            if let Some(verbose) = std::env::var_os("VERBOSE") {
                println!(
                    "{}",
                    engine.console_eval(
                        "document.getElementById('console').textContent.slice(0,1500)"
                    )
                );
                let limit = if verbose == "full" { usize::MAX } else { 10 };
                for line in engine.console_lines().iter().take(limit) {
                    println!("{line}")
                }
            }
            break;
        }
        engine.tick();
        std::thread::sleep(Duration::from_millis(10));
    }
}
