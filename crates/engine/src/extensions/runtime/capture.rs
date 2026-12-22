//! A visible-tab capture is rendered on the owning tab thread. It never
//! includes the operating system desktop, browser chrome or other tabs.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::ImageEncoder;

pub(super) struct Job {
    pub(super) tab: u64,
    token: Value,
    client: u64,
    queue: Weak<Queue>,
    png: bool,
    quality: u8,
    archive: bool,
}
impl Job {
    fn complete(mut self, result: Result<String, String>) {
        if let Some(q) = self.queue.upgrade() {
            let mut reply = json!({"type":"response","token":self.token});
            match result {
                Ok(value) => reply["value"] = Value::String(value),
                Err(error) => reply["error"] = Value::String(error),
            }
            let _ = q.push(reply);
        }
        self.queue = Weak::new();
    }
}
pub(super) fn encode(
    engine: &mut crate::Engine,
    png: bool,
    quality: u8,
) -> Result<(&'static str, String), String> {
    encode_frame(
        engine.render(),
        if png { "png" } else { "jpeg" },
        quality,
        None,
        1.,
        0.,
    )
}

pub(super) fn screenshot(engine: &mut crate::Engine, p: &Value) -> Result<Value, String> {
    let format = p["format"].as_str().unwrap_or("png");
    if !matches!(format, "webp" | "png" | "jpeg") {
        return Err("Unsupported screenshot format".into());
    }
    let quality = p
        .get("quality")
        .map_or(Some(92), Value::as_u64)
        .filter(|v| *v <= 100)
        .ok_or("Invalid quality")? as u8;
    let scale = engine.scale;
    let clip = p.get("clip");
    let (_, data) = if p["captureBeyondViewport"] == true {
        encode_frame(
            &engine.document_surface()?,
            format,
            quality,
            clip,
            scale,
            0.,
        )?
    } else {
        let scroll = engine.scroll_y;
        encode_frame(engine.render(), format, quality, clip, scale, scroll)?
    };
    Ok(json!({"data":data}))
}

fn encode_frame(
    frame: &paint::Framebuffer,
    format: &str,
    quality: u8,
    clip: Option<&Value>,
    scale: f32,
    scroll: f32,
) -> Result<(&'static str, String), String> {
    let (width, height) = (frame.width, frame.height);
    if width == 0 || height == 0 || width as u64 * height as u64 > 16_777_216 {
        return Err("Unsupported capture size".into());
    }
    let (x, y, w, h, zoom) = if let Some(c) = clip {
        let coord = |key: &str| {
            c[key]
                .as_f64()
                .map(|v| v * scale as f64)
                .ok_or("Invalid clip coordinate")
        };
        let x = coord("x")?.round();
        let y = (coord("y")? - scroll as f64).round();
        let w = coord("width")?.round();
        let h = coord("height")?.round();
        let zoom = c["scale"].as_f64().ok_or("Missing clip scale")?;
        if x < 0.
            || y < 0.
            || w < 1.
            || h < 1.
            || x + w > width as f64
            || y + h > height as f64
            || zoom <= 0.
        {
            return Err("Clip outside captured surface".into());
        }
        (x as u32, y as u32, w as u32, h as u32, zoom)
    } else {
        (0, 0, width, height, 1.)
    };
    let (width, height) = (
        (w as f64 * zoom).round() as u32,
        (h as f64 * zoom).round() as u32,
    );
    if width == 0 || height == 0 || width as u64 * height as u64 > 16_777_216 {
        return Err("Unsupported scaled capture size".into());
    }
    let pixels = frame
        .pixels
        .chunks(frame.stride as usize)
        .skip(y as usize)
        .take(h as usize)
        .flat_map(|row| row[x as usize * 4..(x + w) as usize * 4].iter().copied())
        .collect();
    let image = image::RgbaImage::from_raw(w, h, pixels).ok_or("Incomplete framebuffer")?;
    let image = if (w, h) == (width, height) {
        image
    } else {
        image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle)
    };
    let mut bytes = vec![];
    let mime = match format {
        "webp" => {
            image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
                .write_image(&image, width, height, image::ExtendedColorType::Rgba8)
                .map_err(|e| e.to_string())?;
            "image/webp"
        }
        "png" => {
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&image, width, height, image::ExtendedColorType::Rgba8)
                .map_err(|e| e.to_string())?;
            "image/png"
        }
        _ => {
            let rgb = image::DynamicImage::ImageRgba8(image).into_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())?;
            "image/jpeg"
        }
    };
    if bytes.len() > 11 * 1024 * 1024 {
        return Err("Capture too large".into());
    }
    Ok((mime, STANDARD.encode(bytes)))
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Some(q) = self.queue.upgrade() {
            let _ = q.push(
                json!({"type":"response","token":self.token,"error":"Tab capture cancelled"}),
            );
        }
    }
}
impl Broker {
    fn can_capture(&self, s: &State, id: u64) -> bool {
        s.windows.active(s.windows.owner(id), s.active) == id
            && s.tabs.get(&id).is_some_and(|t| {
                !t.url.is_empty()
                    && (t.granted
                        || t.host
                            && (self.has("<all_urls>")
                                || self.manifest["host_permissions"]
                                    .as_array()
                                    .is_some_and(|hosts| hosts.iter().any(|h| h == "<all_urls>"))))
            })
    }
    pub(super) fn capture(
        &self,
        s: &mut State,
        id: u64,
        args: &Value,
        archive: bool,
    ) -> Result<Value, String> {
        let window = s.windows.resolve(&args["windowId"])?;
        let tab = if archive {
            args["tabId"].as_u64().ok_or("Missing tab ID")?
        } else {
            s.windows.active(window, s.active)
        };
        if archive && !s.tabs.get(&tab).is_some_and(|t| t.host || t.granted) {
            return Err("Missing page access".into());
        }
        if !archive && !self.can_capture(s, tab) {
            return Err("Missing activeTab or <all_urls> access".into());
        }
        let png = match args["format"].as_str() {
            None | Some("jpeg") => false,
            Some("png") => true,
            _ => return Err("Unsupported image format".into()),
        };
        let quality = args
            .get("quality")
            .map_or(Some(92), Value::as_u64)
            .filter(|q| *q <= 100)
            .ok_or("Invalid image quality")? as u8;
        if s.capture.is_some()
            || s.last_capture
                .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return Err("Capture rate exceeded".into());
        }
        s.capture = Some(Job {
            tab,
            client: id,
            token: args["token"].clone(),
            queue: s.clients[&id].queue.clone(),
            png,
            quality,
            archive,
        });
        s.last_capture = Some(Instant::now());
        Ok(Value::Null)
    }
}
impl crate::Engine {
    pub fn set_extension_mute(&self, change: (bool, String)) {
        self.js_context.set_audio_muted(change.0);
        let tab = self.extension_tab;
        for ext in &self.extensions {
            let broker = &ext.broker;
            let mut s = broker.state.lock().unwrap();
            let audio = s.audio.entry(tab).or_default();
            if audio.mute.as_ref() != Some(&change) {
                audio.mute = Some(change.clone());
                s.broadcast(Role::Background,json!({"type":"updated","tab":broker.tab(&s,tab),"changes":{"mutedInfo":mute_info(Some(&change))}}));
            }
        }
    }
    pub fn tick_extension_captures(&mut self, visible: bool) {
        self.tick_video(visible);
        let audible = self
            .session
            .as_ref()
            .and_then(js::Session::last_audible)
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        let tab = self.extension_tab;
        for i in 0..self.extensions.len() {
            let broker = &self.extensions[i].broker;
            let mut s = broker.state.lock().unwrap();
            let audio = s.audio.entry(tab).or_default();
            if audible != audio.audible {
                audio.audible = audible;
                s.broadcast(Role::Background,json!({"type":"updated","tab":broker.tab(&s,tab),"changes":{"audible":audible}}));
            }
            if s.capture.as_ref().is_none_or(|job| job.tab != tab) {
                continue;
            }
            let job = s.capture.take().unwrap();
            let permitted = if job.archive {
                s.tabs.get(&tab).is_some_and(|t| t.host || t.granted)
            } else {
                visible && broker.can_capture(&s, tab)
            };
            if !permitted
                || !s.clients.contains_key(&job.client)
                || s.tabs[&tab].url != self.current_url().unwrap_or_default()
            {
                continue;
            }
            drop(s);
            if job.archive {
                job.complete(self.page_archive());
                continue;
            }
            let result = encode(self, job.png, job.quality)
                .map(|(mime, data)| format!("data:{mime};base64,{data}"));
            job.complete(result);
        }
    }
}

#[test]
fn debugger_captures_scaled_clips_and_full_document_without_scrolling() {
    let path =
        std::env::temp_dir().join(format!("capture-{}-{}.html", std::process::id(), next_id()));
    fs::write(&path,"<style>body{margin:0}div{height:300px;background:red}section{height:300px;background:blue}</style><div>top</div><section>bottom</section>").unwrap();
    let mut engine = crate::Engine::with_font(None);
    assert!(engine.ensure_default_font(include_bytes!(
        "../../../../desktop/assets/Inter-Regular.ttf"
    )));
    engine.set_viewport(120, 100, 1.);
    assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
    fs::remove_file(path).unwrap();
    engine.scroll_by(80.);
    let before = engine.render().pixels.clone();
    let decode = |reply: Value| {
        image::load_from_memory(&STANDARD.decode(reply["data"].as_str().unwrap()).unwrap())
            .unwrap()
            .into_rgba8()
    };
    let full = decode(screenshot(&mut engine, &json!({"captureBeyondViewport":true})).unwrap());
    assert!(full.height() >= 600);
    assert_eq!(full.get_pixel(60, 450).0, [0, 0, 255, 255]);
    let clip=decode(screenshot(&mut engine,&json!({"format":"webp","captureBeyondViewport":true,"clip":{"x":20,"y":350,"width":40,"height":20,"scale":1.5}})).unwrap());
    assert_eq!(clip.dimensions(), (60, 30));
    assert_eq!(clip.get_pixel(15, 15).0, [0, 0, 255, 255]);
    assert_eq!(engine.scroll_y, 80.);
    assert_eq!(engine.framebuffer().unwrap().pixels, before);
    assert!(screenshot(
        &mut engine,
        &json!({"clip":{"x":0,"y":80,"width":40,"height":20,"scale":1e10}})
    )
    .is_err());
}
