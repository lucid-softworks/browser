//! Browser-owned navigation failures. No document, script or external assets.
use crate::*;

fn message(status: u16, category: &str) -> (&'static str, &'static str) {
    match (status, category) {
        (429, _) => (
            "Too many requests",
            "This site is limiting requests. Please try again later.",
        ),
        (404 | 410, _) => (
            "Page not found",
            "The page may have moved or been removed. Check the address and try again.",
        ),
        (401 | 403, _) => (
            "Access denied",
            "This site restricted access to the page. Check that you have permission to view it.",
        ),
        (500..=599, _) => (
            "Server error",
            "The site could not complete your request. Try again in a few minutes.",
        ),
        (400..=499, _) => (
            "Request unsuccessful",
            "The site could not process this request. Check the address and try again.",
        ),
        (_, "file") => (
            "File unavailable",
            "Check that the file still exists and that you have permission to open it.",
        ),
        (_, "ipfs") => (
            "IPFS content unavailable",
            "Check the content identifier, path and peer. Browser only opens blocks that match their identifiers.",
        ),
        (_, "gateway") => (
            "Cannot open decentralized address",
            "Check the address and configure an ENS or IPFS gateway before starting Browser.",
        ),
        (_, "url") => (
            "Invalid address",
            "Check the address for missing or mistyped characters.",
        ),
        (_, "certificate") => (
            "Certificate error",
            "The browser couldn’t verify this site’s certificate. Check your device’s date and time or contact the site owner.",
        ),
        (_, "dns") => (
            "Site not found",
            "Check the spelling of the site address and your internet connection.",
        ),
        (_, "redirect") => (
            "Too many redirects",
            "The site kept sending you to another page. Check the address or try again later.",
        ),
        (_, "proxy") => (
            "Proxy unavailable",
            "Check your proxy settings and internet connection.",
        ),
        (_, "body") => (
            "Download interrupted",
            "The connection closed before the page finished loading. Try loading it again.",
        ),
        _ => (
            "Can’t reach this site",
            "Check your internet connection and the site address, then try again.",
        ),
    }
}

// Use the same logical coordinates for drawing and input, including HiDPI.
pub(super) fn button(w: f32, h: f32) -> layout::Rect {
    layout::Rect {
        x: ((w - 448.) * 0.5).max(20.).round(),
        y: ((h - 290.) * 0.43 + 242.).min(h - 56.).max(0.).round(),
        width: 122.,
        height: 42.,
    }
}

pub(super) fn paint(
    fb: &mut Framebuffer,
    font: &dyn GlyphRasterizer,
    scale: f32,
    dark: bool,
    url: &str,
    error: &net::RequestFailure,
    focused: bool,
) {
    let (bg, ink, muted, accent, tile) = if dark {
        (
            Color::rgb(22, 25, 34),
            Color::rgb(241, 244, 252),
            Color::rgb(182, 192, 212),
            Color::rgb(149, 183, 255),
            Color::rgb(38, 49, 73),
        )
    } else {
        (
            Color::rgb(249, 250, 253),
            Color::rgb(25, 34, 52),
            Color::rgb(78, 94, 119),
            Color::rgb(35, 84, 206),
            Color::rgb(226, 236, 255),
        )
    };
    fb.clear(bg);
    let (w, h) = (fb.width as f32 / scale, fb.height as f32 / scale);
    let button = button(w, h);
    let x = button.x;
    let top = button.y - 242.;
    let rect = |x: f32, y: f32, w: f32, h: f32| Rect {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
        w: (w * scale).round() as i32,
        h: (h * scale).round() as i32,
    };
    if top >= 0. {
        fb.fill_round_rect(rect(x, top, 64., 64.), 16. * scale, tile);
        fb.stroke_round_rect(
            rect(x + 13., top + 16., 38., 32.),
            5. * scale,
            2. * scale,
            accent,
        );
        fb.fill_rect(rect(x + 14., top + 25., 36., 2.), accent);
        for dx in [18., 22., 26.] {
            fb.fill_round_rect(rect(x + dx, top + 20., 2., 2.), scale, accent);
        }
        fb.fill_round_rect(rect(x + 31., top + 30., 2., 8.), scale, accent);
        fb.fill_round_rect(rect(x + 31., top + 40., 2., 2.), scale, accent);
    }
    let text =
        |fb: &mut Framebuffer, s: &str, x: f32, y: f32, size: f32, color: Color, bold: bool| {
            draw_run(
                fb,
                font,
                s,
                x * scale,
                y * scale,
                size * scale,
                color,
                bold,
                false,
                0.,
            );
        };
    let width = |s: &str, size: f32| {
        s.chars()
            .map(|ch| font.advance(ch, size * scale))
            .sum::<f32>()
            / scale
    };
    let (title, detail) = message(error.status, error.category);
    let available = (w - x * 2.).max(1.);
    let fs = (available / width(title, 30.) * 30.).clamp(16., 30.);
    let title_y = (top + 109.).max(fs + 8.);
    if title_y < button.y - 10. {
        text(fb, title, x, title_y, fs, ink, true);
    }
    let mut line = String::new();
    let mut y = title_y + 36.;
    for word in detail.split_whitespace() {
        if !line.is_empty() && width(&line, 16.) + width(word, 16.) + width(" ", 16.) > available {
            if y < button.y - 13. {
                text(fb, &line, x, y, 16., muted, false);
            }
            y += 23.;
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if y < button.y - 13. {
        text(fb, &line, x, y, 16., muted, false);
    }
    // Never display raw error strings or request paths, credentials and queries.
    let code = if error.category == "http" {
        format!("HTTP {}", error.status)
    } else {
        error.category.to_ascii_uppercase()
    };
    let mut label = code;
    if let Ok(parsed) = wurl::Url::parse(url) {
        let host = parsed.host_str();
        if !host.is_empty() && width(&host, 13.) + width(&label, 13.) + 28. < available {
            label = format!("{host}   ·   {label}");
        }
    }
    if y < top + 190. {
        text(fb, &label, x, top + 211., 13., muted, false);
    }
    if focused {
        fb.stroke_round_rect(
            rect(x - 4., button.y - 4., button.width + 8., button.height + 8.),
            13. * scale,
            2. * scale,
            accent,
        );
    }
    fb.fill_round_rect(
        rect(x, button.y, button.width, button.height),
        9. * scale,
        accent,
    );
    text(
        fb,
        "Try again",
        x + (button.width - width("Try again", 15.)) / 2.,
        button.y + 26.,
        15.,
        if dark { bg } else { Color::WHITE },
        true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_failure_has_its_own_explanation() {
        let (title, detail) = message(0, "certificate");
        assert_eq!(title, "Certificate error");
        assert!(detail.contains("verify"));
        assert_ne!(title, message(0, "connection").0);
    }

    #[test]
    fn retry_is_one_shot_and_replaces_history() {
        let mut engine = Engine::new();
        engine.set_viewport(800, 500, 2.);
        let url = "file:///browser-test-no-such-dir/missing.html";
        assert_eq!(engine.load_url(url), -1);
        engine.render();
        assert!(!engine.dispatch_click(1., 1.));
        assert!(!engine.dispatch_key("Enter", "Enter"));
        assert_eq!(engine.take_navigation_request(), None);
        let b = button(800., 500.);
        assert!(engine.dispatch_click((b.x + 50.) * 2., (b.y + 20.) * 2.));
        assert_eq!(engine.take_navigation_request(), Some((url.into(), true)));
        assert_eq!(engine.take_navigation_request(), None);
        assert!(engine.dispatch_tab(false));
        assert!(engine.dispatch_key("Enter", "Enter"));
        assert_eq!(engine.take_navigation_request(), Some((url.into(), true)));
        assert!(!engine.dispatch_tab(false));
        assert!(!engine.dispatch_key(" ", "Space"));
        assert!(engine.dispatch_tab(true));
        assert!(engine.dispatch_key(" ", "Space"));
        assert_eq!(engine.load_url("about:blank"), 0);
        assert_eq!(engine.take_navigation_request(), None);
    }

    #[test]
    fn rate_limit_page_does_not_expose_request_details() {
        let mut engine = Engine::new();
        engine.set_viewport(1280, 800, 1.);
        assert_eq!(
            engine.load_url("file:///browser-test-no-such-dir/missing.html"),
            -1
        );
        let set_url = |engine: &mut Engine, address: &str| {
            let LoadState::Failed { url, error, .. } = &mut engine.state else {
                panic!()
            };
            error.status = 429;
            error.category = "http";
            *url = address.to_string();
        };
        set_url(&mut engine, "https://www.wikipedia.org/");
        let baseline = engine.render().pixels.clone();
        set_url(
            &mut engine,
            "https://user:password@www.wikipedia.org/private?key=secret#section",
        );
        assert!(baseline == engine.render().pixels);
        assert_eq!(message(429, "http").0, "Too many requests");
        engine.set_color_scheme(true);
        assert!(baseline != engine.render().pixels);
    }
}
