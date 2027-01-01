use super::*;
use rune::render::{Gpu, Offscreen};
use std::time::Instant;

const FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

fn page(name: &str, w: u32, h: u32) -> engine::Engine {
    let mut e = engine::Engine::with_default_font(
        engine::SystemFont::from_bytes(crate::platform::bundled_font().to_vec()).unwrap(),
    );
    e.set_viewport(w, h, 1.);
    let path = std::env::temp_dir().join(format!("compositor-{name}-{}.html", std::process::id()));
    let rows = (0..200)
        .map(|i| {
            format!(
                "<div style='height:40px;background:rgb({},20,50)'></div>",
                i % 200
            )
        })
        .collect::<String>();
    std::fs::write(&path,format!(r#"<!doctype html><body style="margin:0">{rows}
    <header style="position:fixed;left:0;top:0;width:100%;height:40px;background:#00ff00;z-index:1"></header>
    <div id="moving" style="position:fixed;left:10px;top:20px;width:80px;height:80px;background:#0000ff;opacity:0.5;transform:translateX(0px);z-index:2"></div>
    <script>var moving=document.getElementById('moving')</script>"#)).unwrap();
    let file = path
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let file = file.strip_prefix("//?/").unwrap_or(&file);
    assert_eq!(
        e.load_url(&format!("file:///{}", file.trim_start_matches('/'))),
        0
    );
    std::fs::remove_file(path).unwrap();
    e
}

fn frame(e: &mut engine::Engine, sequence: u64, flat: bool) -> Frame {
    let (fb, layers) = if flat {
        (e.render_owned(), engine::PageLayers::default())
    } else {
        e.render_layers(Vec::new())
    };
    Frame {
        width: fb.width,
        height: fb.height,
        rgba: fb.pixels,
        layers: Some(layers),
        sequence,
    }
}

#[test]
fn animation_changes_geometry_without_changing_surface_pixels() {
    let mut e = page("geometry", 320, 240);
    let (base, first) = e.render_layers(vec![]);
    assert!(first.overlays.len() >= 2);
    let blue = |layers: &engine::PageLayers| {
        layers
            .overlays
            .iter()
            .position(|l| l.bitmap.pixels[..4] == [0, 0, 255, 255])
            .unwrap()
    };
    let a = &first.overlays[blue(&first)];
    assert_eq!(a.opacity, 0.5);
    assert_eq!(&a.matrix[4..], &[10., 20.]);
    e.console_eval(
        "moving.style.transform='translateX(50px) scale(1.25)';moving.style.opacity='0.25'",
    );
    let (next, second) = e.render_layers(vec![]);
    let b = &second.overlays[blue(&second)];
    assert_eq!(b.opacity, 0.25);
    assert_eq!(b.matrix[0], 1.25);
    assert_ne!(a.matrix[4], b.matrix[4]);
    assert_eq!(a.bitmap.pixels, b.bitmap.pixels);
    assert_eq!(base.pixels, next.pixels);
    e.scroll_by(70.);
    let (_, third) = e.render_layers(vec![]);
    assert_eq!(third.scroll, [0, 70]);
    assert_eq!(third.overlays[blue(&third)].matrix, b.matrix);
    assert!(e
        .render_owned()
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[3] == 255));
}

fn draw(
    gpu: &Gpu,
    cache: &mut Cache,
    target: &Offscreen,
    frame: &Frame,
    read: bool,
) -> (u64, Vec<u8>) {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let (w, h) = (target.width as f32, target.height as f32);
    let bytes = {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &target.view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        cache.draw(
            &gpu.device,
            &gpu.queue,
            &mut pass,
            frame,
            Slot {
                rect: [0., 0., w, h],
                clip: [0., 0., w, h],
                size: [w, h],
                radius: 0.,
            },
        )
    };
    if read {
        target.copy(&mut encoder)
    }
    gpu.queue.submit([encoder.finish()]);
    gpu.device.poll(PollType::wait_indefinitely()).unwrap();
    (
        bytes,
        if read {
            target.read(&gpu.device)
        } else {
            vec![]
        },
    )
}

#[test]
#[ignore = "requires a GPU adapter"]
fn gpu_page_readback() {
    let gpu = Gpu::headless();
    let mut cache = Cache::new(&gpu.device, FORMAT);
    let target = Offscreen::with_format(&gpu.device, 320, 240, FORMAT);
    let mut e = page("readback", 320, 240);
    let first = frame(&mut e, 1, false);
    let (_, pixels) = draw(&gpu, &mut cache, &target, &first, true);
    let sample = |p: &[u8], x: usize, y: usize| -> [u8; 4] {
        let i = (y * 320 + x) * 4;
        p[i..i + 4].try_into().unwrap()
    };
    assert_eq!(sample(&pixels, 2, 2), [0, 255, 0, 255]);
    let blend = sample(&pixels, 15, 25);
    assert!(
        blend[1].abs_diff(127) <= 1 && blend[2].abs_diff(128) <= 1,
        "{blend:?}"
    );
    e.console_eval("moving.style.transform='translateX(70px)';moving.style.opacity='0.25'");
    let mut second = frame(&mut e, 2, false);
    let (bytes, pixels) = draw(&gpu, &mut cache, &target, &second, true);
    assert_eq!(bytes, 0);
    assert_eq!(sample(&pixels, 15, 25), [0, 255, 0, 255]);
    assert!(sample(&pixels, 100, 25)[2].abs_diff(64) <= 1);
    second
        .layers
        .as_mut()
        .unwrap()
        .overlays
        .iter_mut()
        .find(|o| o.opacity == 0.25)
        .unwrap()
        .clip[2] = 95;
    let (bytes, pixels) = draw(&gpu, &mut cache, &target, &second, true);
    assert_eq!(bytes, 0);
    assert_eq!(sample(&pixels, 100, 25), [0, 255, 0, 255]);
    assert!(sample(&pixels, 90, 25)[2].abs_diff(64) <= 1);
    second.sequence = 3;
    second.layers.as_mut().unwrap().overlays.swap(0, 1);
    let (bytes, pixels) = draw(&gpu, &mut cache, &target, &second, true);
    assert_eq!(bytes, 0);
    assert_eq!(sample(&pixels, 90, 25), [0, 255, 0, 255]);
    for (n, dy) in [17., 91., 145., -40.].into_iter().enumerate() {
        e.scroll_by(dy);
        let next = frame(&mut e, 4 + n as u64, false);
        let (bytes, pixels) = draw(&gpu, &mut cache, &target, &next, true);
        assert!(bytes < 320 * 240 * 4, "{bytes}");
        let reference = e.render_owned();
        for y in 0..240 {
            assert_eq!(sample(&pixels, 200, y), sample(&reference.pixels, 200, y));
        }
    }
    e.set_viewport(384, 176, 1.);
    let resized = frame(&mut e, 11, false);
    let target = Offscreen::with_format(&gpu.device, 384, 176, FORMAT);
    let (bytes, pixels) = draw(&gpu, &mut cache, &target, &resized, true);
    assert!(bytes >= 384 * 176 * 4);
    let reference = e.render_owned();
    for (a, b) in pixels.iter().zip(&reference.pixels) {
        assert!(a.abs_diff(*b) <= 2, "{a} != {b}")
    }
}

// Exercise the former Pixels atlas and the retained effect in the same Rune
// renderer. Wait for GPU completion but keep readback and console I/O untimed.
#[test]
#[ignore = "requires a GPU adapter, run in release mode"]
fn gpu_page_benchmark() {
    const W: u32 = 1024;
    const H: u32 = 640;
    let gpu = Gpu::headless();
    eprintln!("adapter {:?}", gpu.adapter.get_info());
    let target = Offscreen::with_format(&gpu.device, W, H, FORMAT);
    let mut cache = Cache::new(&gpu.device, FORMAT);
    let mut ui = rune::render::Renderer::new(&gpu.device, FORMAT);
    ui.set_srgb_blend(true);
    let mut rt = rune::runtime::Runtime::new(
        (rune::Pixels::new(), false),
        |state, _| {
            let page = rune::el().size(W as f32, H as f32).clip_rounded(14.);
            if state.1 {
                page.effect(PAGE)
            } else {
                page.pixels(&state.0)
            }
        },
        (W as f32, H as f32),
        rune::Env::new(false, 1.),
    );
    let mut pages = [page("before", W, H), page("after", W, H)];
    println!("frame,before_bytes,after_bytes,before_us,after_us");
    for n in 0..65 {
        let mut bytes = [0u64; 2];
        let mut micros = [0u128; 2];
        for i in [n % 2, 1 - n % 2] {
            let e = &mut pages[i];
            let script = format!(
                "moving.style.transform='translateX({}px)';moving.style.opacity='{}'",
                n * 7,
                0.25 + (n % 10) as f32 * 0.05
            );
            e.scroll_by(13.);
            e.console_eval(&script);
            let start = Instant::now();
            let frame = frame(e, n as u64, i == 0);
            rt.state.1 = i == 1;
            if i == 0 {
                rt.state.0.set(W, H, frame.rgba.clone());
            }
            rt.invalidate();
            rt.frame(1. / 60.);
            bytes[i] = rt
                .images
                .pages
                .iter()
                .filter_map(|p| p.dirty.map(|(a, b)| u64::from((b - a) * p.width * 4)))
                .sum();
            ui.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
            ui.prepare(
                &gpu.device,
                &gpu.queue,
                &mut rt.text.atlas,
                &rt.instances,
                (W, H),
            );
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let mut effects = 0;
            ui.draw_with(&mut encoder, &target.view, [1.; 4], &mut |pass, site| {
                assert_eq!(site.mark, PAGE);
                effects += 1;
                assert_eq!(Slot::from_site(site).radius, 14.);
                bytes[i] +=
                    cache.draw(&gpu.device, &gpu.queue, pass, &frame, Slot::from_site(site));
            });
            assert_eq!(effects, i);
            gpu.queue.submit([encoder.finish()]);
            gpu.device.poll(PollType::wait_indefinitely()).unwrap();
            micros[i] = start.elapsed().as_micros();
        }
        if n >= 5 {
            println!("{n},{},{},{},{}", bytes[0], bytes[1], micros[0], micros[1]);
            assert!(bytes[0] >= u64::from(W * H * 4));
            assert!(bytes[1] < u64::from(W * H * 4));
        }
    }
}

#[test]
fn ring_tracks_skipped_frames_wraps_and_interior_edits() {
    let mut damage = damage::Damage::default();
    let (w, h) = (71usize, 65usize);
    let mut gpu = vec![0; w * h * 4];
    for (n, (sx, sy)) in [
        (2, 3),
        (2, 3),
        (6, 3),
        (6, 11),
        (68, 63),
        (75, 68),
        (0, 0),
        (0, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.extend_from_slice(&[(x + sx) as u8, (y + sy) as u8, 0, 255]);
            }
        }
        if n == 7 {
            pixels[120] = 255;
        }
        let origin = [sx % w, sy % h];
        let mut total = 0;
        damage.update(
            [w as u32, h as u32],
            origin.map(|v| v as u32),
            &pixels,
            |[x, y], [width, height], data| {
                total += width * height;
                for row in 0..height as usize {
                    let dst = ((row + y as usize) * w + x as usize) * 4;
                    let src = row * w * 4;
                    gpu[dst..dst + width as usize * 4]
                        .copy_from_slice(&data[src..src + width as usize * 4]);
                }
            },
        );
        match n {
            1 => assert_eq!(total, 0),
            2 => assert_eq!(total, 4 * h as u32),
            3 => assert_eq!(total, 8 * w as u32),
            7 => assert_eq!(total, 1),
            _ => {}
        }
        for y in 0..h {
            for x in 0..w {
                let dst = (((y + sy) % h) * w + (x + sx) % w) * 4;
                let src = (y * w + x) * 4;
                assert_eq!(gpu[dst..dst + 4], pixels[src..src + 4]);
            }
        }
    }
}

#[test]
fn rounded_overflow_keeps_transformed_children_in_the_clipped_buffer() {
    let mut e = page("rounded-clip", 320, 240);
    e.console_eval(r#"document.body.innerHTML =
        '<div style="overflow:hidden;border-radius:20px;width:60px;height:50px"><div style="width:100px;height:80px;transform:translateX(-10px);background:blue"></div></div>'"#);
    let (fb, layers) = e.render_layers(Vec::new());
    assert!(layers.overlays.is_empty());
    assert_eq!(fb.pixels, e.render_owned().pixels);
    let center = 25 * fb.stride as usize + 30 * 4;
    assert_eq!(&fb.pixels[center..center + 4], &[0, 0, 255, 255]);
    assert_ne!(&fb.pixels[..4], &[0, 0, 255, 255]);
}

#[test]
fn ancestor_clips_and_backdrop_dependent_paint_stay_in_order() {
    let mut e = page("clip", 320, 240);
    e.console_eval(r#"document.body.innerHTML =
        '<div style="overflow:hidden;width:60px;height:50px"><div style="width:100px;height:80px;transform:translateX(10px);background:blue"></div></div>' +
        '<div style="height:50px;background:red"></div>' +
        '<div style="height:40px;background:lime;opacity:.5"></div>'"#);
    let (_, layers) = e.render_layers(Vec::new());
    assert_eq!(layers.overlays.len(), 3);
    let [blue, red, green] = layers.overlays.as_slice() else {
        unreachable!()
    };
    assert_eq!(blue.clip, [0, 0, 60, 50]);
    assert_eq!(blue.matrix[4], 10.);
    assert_eq!(blue.bitmap.width, 100);
    assert_eq!(&red.bitmap.pixels[..4], &[255, 0, 0, 255]);
    assert_eq!(&green.bitmap.pixels[..4], &[0, 255, 0, 255]);
    e.console_eval("document.body.lastElementChild.style.backdropFilter='blur(2px)'");
    let (fb, layers) = e.render_layers(Vec::new());
    assert!(layers.overlays.is_empty());
    assert_eq!(fb.pixels, e.render_owned().pixels);
}
