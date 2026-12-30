//! Time desktop navigations from stdin, one URL per line. Build with --release.
//! A nonuniform frame is a first-visible-content proxy, not a Web Paint Timing entry.
use std::io::{self, BufRead};
use std::time::Instant;

fn visible(pixels: &[u8]) -> bool {
    pixels
        .as_chunks::<4>()
        .0
        .windows(2)
        .any(|pair| pair[0] != pair[1])
}

fn main() -> io::Result<()> {
    let font = engine::SystemFont::from_bytes(
        include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
    )
    .expect("desktop font");
    let mut engine = engine::Engine::with_default_font(font);
    engine.defer_startup_tasks();
    engine.prepare_navigation();
    engine.set_viewport(1280, 800, 1.);
    let mut pixels = Vec::new();
    for line in io::stdin().lock().lines() {
        let url = line?;
        if url.trim().is_empty() {
            continue;
        }
        let mut first = None;
        let start = Instant::now();
        let elapsed = || start.elapsed().as_secs_f64() * 1000.;
        let status = engine.load_page(&url, |frame| {
            let t = elapsed();
            if first.is_none() && visible(&frame.pixels) {
                first = Some(t);
            }
        });
        let load = elapsed();
        let frame = engine.render_reusing(pixels);
        let rendered = elapsed();
        if first.is_none() && visible(&frame.pixels) {
            first = Some(rendered);
        }
        pixels = frame.pixels;
        let log = net::network_log();
        let request = log.iter().find(|entry| entry.url == url);
        println!(
            "{}",
            serde_json::json!({
                "requested": url, "url": engine.current_url(), "title": engine.title(),
                "load_status": status, "http_status": request.map(|r| r.status),
                "request_ms": request.map(|r| r.duration_ms),
                "load_ms": load, "first_ms": first, "rendered_ms": rendered,
                "paint_ms": rendered - load
            })
        );
        engine.prepare_navigation();
    }
    Ok(())
}

#[test]
fn ignores_empty_and_uniform_frames() {
    assert!(!visible(&[]));
    assert!(!visible(&[255; 16]));
    assert!(visible(&[255, 255, 255, 255, 0, 0, 0, 255]));
}
