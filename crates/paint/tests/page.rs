use paint::{Color, Framebuffer, GlyphBitmap, Rect};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}
fn translucent(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color { r, g, b, a }
}

struct Scene {
    image: Vec<u8>,
    text: Vec<GlyphBitmap>,
}

impl Scene {
    fn new() -> Self {
        let font = fontdue::Font::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf") as &[u8],
            Default::default(),
        )
        .unwrap();
        let text = "GPU page painting"
            .chars()
            .map(|ch| {
                let (m, coverage) = font.rasterize(ch, 24.);
                GlyphBitmap {
                    width: m.width,
                    height: m.height,
                    left: m.xmin,
                    top: -m.ymin - m.height as i32,
                    advance: m.advance_width,
                    coverage,
                }
            })
            .collect();
        let image = (0..97 * 61)
            .flat_map(|i| {
                [
                    (i % 97 * 2) as u8,
                    (i / 97 * 4) as u8,
                    180,
                    if i % 3 == 0 { 115 } else { 255 },
                ]
            })
            .collect();
        Self { image, text }
    }

    fn paint(&self, hardware: bool, storage: Vec<u8>) -> Framebuffer {
        let mut fb =
            Framebuffer::page_reusing(1023, 719, translucent(25, 38, 58, 203), storage, hardware);
        for i in 0..6 {
            fb.fill_round_rect(
                rect(25 + i * 80, 20 + i * 53, 590, 410),
                44.5,
                translucent(125, 35 + i as u8 * 30, 210, 98),
            );
        }
        for y in 0..3 {
            for x in 0..3 {
                let panel = rect(x * 346 - 7, y * 233 + 19, 320, 208);
                fb.fill_outer_shadow(
                    Rect {
                        y: panel.y + 7,
                        ..panel
                    },
                    31.,
                    panel,
                    31.,
                    10.,
                    translucent(0, 0, 0, 128),
                );
                fb.clip = Some(panel);
                assert!(fb.push_corners(panel, 31.));
                fb.blit_rgba(panel, &self.image, 97, 61);
                let inset = rect(panel.x + 8, panel.y + 120, 304, 88);
                fb.clip = Some(inset);
                assert!(fb.push_corners(inset, 19.));
                fb.fill_rect(inset, translucent(5, 25, 65, 166));
                fb.fill_rect(
                    rect(panel.x + 20, panel.y + 138, 290, 80),
                    translucent(4, 9, 48, 111),
                );
                let mut pen = (panel.x + 34) as f32;
                for g in &self.text {
                    fb.draw_glyph(pen as i32, panel.y + 175, g, Color::WHITE);
                    pen += g.advance;
                }
                fb.pop_corners();
                fb.clip = Some(panel);
                fb.pop_corners();
                fb.clip = None;
                fb.stroke_round_rect(panel, 31., 2.5, translucent(230, 240, 255, 199));
            }
        }
        fb.finish_paint();
        fb
    }
}

#[test]
fn page_matches_software() {
    let scene = Scene::new();
    let reference = scene.paint(false, vec![]);
    assert!(!reference.accelerated());
    let frame = scene.paint(true, vec![17; 1024]);
    #[cfg(feature = "gpu")]
    assert_eq!(frame.accelerated(), paint::GpuPainter::shared().is_some());
    if std::env::var_os("REQUIRE_GPU").is_some() {
        assert!(frame.accelerated());
    }
    if std::env::var_os("REQUIRE_NO_GPU").is_some() {
        assert!(!frame.accelerated());
    }
    assert_eq!(reference.pixels.len(), frame.pixels.len());
    let tolerance = if frame.accelerated() { 2 } else { 0 };
    let mut changed = 0;
    for (i, (&a, &b)) in reference.pixels.iter().zip(&frame.pixels).enumerate() {
        if a != b {
            changed += 1;
        }
        assert!(
            a.abs_diff(b) <= tolerance,
            "byte {i}: expected {a}, got {b}"
        );
    }
    eprintln!(
        "accelerated={}, differing channels={changed}",
        frame.accelerated()
    );
}

#[test]
fn software_access_in_open_group_replays_before_restoring_corners() {
    let draw = |gpu| {
        let mut fb = Framebuffer::page_reusing(41, 37, Color::WHITE, vec![], gpu);
        let r = rect(2, 2, 32, 32);
        fb.fill_rect(r, Color::BLACK);
        assert!(fb.push_corners(r, 12.));
        fb.fill_round_rect(r, 4., Color::WHITE);
        fb.blit_rgba_with(r, &[9, 12, 20, 120], 1, 1, |c| c);
        fb.pop_corners();
        fb.finish_paint();
        fb.pixels
    };
    assert_eq!(draw(false), draw(true));
}

#[cfg(all(feature = "gpu", unix))]
#[test]
#[ignore = "requires a hardware adapter and an optimized build"]
fn repaint_timing() {
    use std::time::Instant;
    fn cpu_ms() -> f64 {
        let mut t = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime writes into a live, aligned timespec.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) },
            0
        );
        t.tv_sec as f64 * 1000. + t.tv_nsec as f64 / 1e6
    }
    let gpu = paint::GpuPainter::shared().expect("hardware GPU required");
    eprintln!("{}", gpu.adapter_name());
    let scene = Scene::new();
    let mut buffers = [vec![], vec![]];
    let mut samples = [vec![], vec![]];
    for pair in 0..110 {
        for j in 0..2 {
            let i = (pair + j) % 2;
            let start = Instant::now();
            let cpu = cpu_ms();
            let frame = scene.paint(i == 1, std::mem::take(&mut buffers[i]));
            std::hint::black_box(&frame.pixels);
            let elapsed = (cpu_ms() - cpu, start.elapsed().as_secs_f64() * 1000.);
            assert_eq!(frame.accelerated(), i == 1);
            buffers[i] = frame.pixels;
            if pair >= 10 {
                samples[i].push(elapsed);
            }
        }
    }
    let pairs = || samples[0].iter().zip(&samples[1]);
    eprintln!(
        "GPU paired wins out of 100: CPU {}, frame {}",
        pairs().filter(|(a, b)| b.0 < a.0).count(),
        pairs().filter(|(a, b)| b.1 < a.1).count()
    );
    for (i, times) in samples.iter_mut().enumerate() {
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        let cpu = (times[49].0 + times[50].0) / 2.;
        times.sort_by(|a, b| a.1.total_cmp(&b.1));
        eprintln!(
            "{} median CPU {cpu:.3} ms, frame {:.3} ms",
            ["software", "GPU"][i],
            (times[49].1 + times[50].1) / 2.
        );
    }
}

#[test]
fn clipped_images_and_masks_use_exact_integer_blending() {
    let paint = |prefer_gpu| {
        let mut fb = Framebuffer::page_reusing(
            67,
            41,
            translucent(119, 9, 128, 1),
            vec![99; 9999],
            prefer_gpu,
        );
        fb.clip = Some(rect(3, 1, 60, 38));
        fb.fill_rect(rect(-23, 0, 78, 30), translucent(125, 9, 71, 212));
        fb.blit_rgba(
            rect(-3, -7, 80, 43),
            &[
                210, 70, 23, 0, 8, 63, 248, 255, 25, 8, 127, 99, 68, 137, 220, 47,
            ],
            2,
            2,
        );
        fb.blit_rgba(rect(7, 8, 13, 7), &[255; 3], 1, 1);
        fb.draw_glyph(
            61,
            9,
            &GlyphBitmap {
                left: -1,
                top: -1,
                width: 5,
                height: 1,
                advance: 5.,
                coverage: vec![13, 238, 47, 85, 255],
            },
            translucent(239, 1, 77, 192),
        );
        fb.blend_coverage(4, 3, 119, Color::WHITE);
        fb.finish_paint();
        fb
    };
    let frame = paint(true);
    #[cfg(feature = "gpu")]
    assert_eq!(frame.accelerated(), paint::GpuPainter::shared().is_some());
    assert_eq!(paint(false).pixels, frame.pixels);
}

#[test]
fn deep_clip_fallback_preserves_all_parent_backdrops() {
    let paint = |gpu| {
        let mut fb = Framebuffer::page_reusing(61, 61, Color::WHITE, vec![], gpu);
        for n in 0..12 {
            let r = rect(n, n, 61 - 2 * n, 61 - 2 * n);
            fb.clip = Some(r);
            assert!(fb.push_corners(r, 17.5));
            fb.fill_rect(r, translucent(40, 90, 190, 101));
        }
        for _ in 0..12 {
            fb.pop_corners();
        }
        fb.finish_paint();
        fb.pixels
    };
    assert_eq!(paint(false), paint(true));
}
