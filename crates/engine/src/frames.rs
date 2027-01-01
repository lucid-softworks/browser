//! Child documents use the same layout and paint pipeline as the top-level page. Each child is
//! rasterized to its viewport, then composited as replaced content at the iframe's stacking slot.
use crate::*;
use std::hash::{Hash, Hasher};

pub(crate) struct FrameRenderer {
    generation: u64,
    version: Option<u64>,
    resource_key: u64,
    engine: Box<Engine>,
}

fn image_key(doc: &dom::Document) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for i in 0..doc.len() {
        if let dom::NodeData::Element(el) = &doc.get(dom::NodeId(i)).data {
            if matches!(el.tag.as_str(), "img" | "object" | "embed") || el.is_image_input() {
                i.hash(&mut hash);
                el.attrs.get("src").hash(&mut hash);
                el.attrs.get("data").hash(&mut hash);
            }
        }
    }
    hash.finish()
}

impl Engine {
    pub(crate) fn scroll_frame(&mut self, id: dom::NodeId, delta: f32, horizontal: bool) -> bool {
        let Some(frame) = self.frame_renderers.get_mut(&id) else {
            return false;
        };
        let child = &mut frame.engine;
        let Some(cache) = &child.layout_cache else {
            return false;
        };
        if horizontal {
            let next = cache.clamp_scroll_x(child.scroll_x + delta);
            if cache.viewport_x_hidden || next == child.scroll_x {
                return false;
            }
            child.scroll_x = next;
            let _host = child.js_context.enter();
            js::set_pending_scroll_x(next / child.scale);
            return true;
        }
        if cache.viewport_scroll_hidden {
            return false;
        }
        let next = cache.clamp_scroll_y((child.scroll_y + delta).max(0.));
        if next == child.scroll_y {
            return false;
        }
        child.scroll_y = next;
        let _host = child.js_context.enter();
        js::set_pending_scroll(next / child.scale);
        true
    }

    /// Map a frame-local WebDriver client rectangle into the window viewport for hit testing.
    pub fn webdriver_rect_in(&self, frames: &[u64], handle: usize) -> Option<layout::Rect> {
        let rect = self
            .session
            .as_ref()?
            .webdriver_rect_in(frames.last().copied(), handle)?;
        self.window_rect(frames, rect)
    }

    fn window_rect(&self, frames: &[u64], rect: layout::Rect) -> Option<layout::Rect> {
        let Some((&generation, remaining)) = frames.split_first() else {
            return Some(rect);
        };
        let (node, frame) = self
            .frame_renderers
            .iter()
            .find(|(_, f)| f.generation == generation)?;
        let child = &frame.engine;
        let local = child.window_rect(remaining, rect)?;
        let mut boxes = HashMap::new();
        collect_content_rects(&self.layout_cache.as_ref()?.root, &mut boxes);
        let content = boxes.get(&node.0)?;
        let sx = content.width / child.vp_w as f32 / self.scale;
        let sy = content.height / child.vp_h as f32 / self.scale;
        Some(layout::Rect {
            x: (content.x - self.scroll_x) / self.scale + local.x * sx,
            y: (content.y - self.scroll_y) / self.scale + local.y * sy,
            width: local.width * sx,
            height: local.height * sy,
        })
    }

    /// Descend through the painted content boxes. Border and padding still
    /// belong to the embedding document. Return viewport CSS pixels in the
    /// innermost frame, whose bitmap may be scaled to fit the replaced box.
    pub(crate) fn frame_mouse_target(
        &self,
        x: f32,
        y: f32,
    ) -> Option<(u64, dom::NodeId, f64, f64)> {
        if self.frame_renderers.is_empty() {
            return None;
        }
        let hit = deepest_box_at(
            &self.layout_cache.as_ref()?.root,
            x + self.scroll_x,
            y + self.scroll_y,
        )?;
        let frame = self.frame_renderers.get(&hit.node?)?;
        let rect = hit.dimensions.content;
        let dx = x + self.scroll_x - rect.x;
        let dy = y + self.scroll_y - rect.y;
        if dx < 0. || dy < 0. || dx >= rect.width || dy >= rect.height {
            return None;
        }
        let child = &frame.engine;
        let x = dx * child.vp_w as f32 / rect.width;
        let y = dy * child.vp_h as f32 / rect.height;
        let px = x * child.scale;
        let py = y * child.scale;
        child.frame_mouse_target(px, py).or_else(|| {
            let target = child.mouse_target(px, py)?;
            Some((frame.generation, target, x.into(), y.into()))
        })
    }

    pub(crate) fn child_needs_audio_ticks(&self) -> bool {
        self.frame_renderers
            .values()
            .any(|frame| frame.engine.needs_audio_ticks())
    }

    pub(crate) fn advance_videos(&mut self, now: Instant) -> bool {
        let mut dirty = self.videos.advance(now);
        if dirty {
            self.publish_video_frames();
        }
        if let LoadState::Loaded { images, .. } = &mut self.state {
            for image in images.values_mut() {
                dirty |= gif::advance(image, now);
            }
        }
        for frame in self.frame_renderers.values_mut() {
            dirty |= frame.engine.advance_videos(now);
        }
        dirty
    }

    fn frame_pixels(&self, out: &mut Vec<js::FramePixels>) {
        for frame in self.frame_renderers.values() {
            out.push(js::FramePixels {
                generation: frame.generation,
                images: match &frame.engine.state {
                    LoadState::Loaded {
                        doc: Some(doc),
                        images,
                        ..
                    } => images
                        .iter()
                        .filter_map(|(&id, image)| {
                            matches!(&doc.get(id).data, dom::NodeData::Element(el) if el.tag=="img")
                                .then_some((id.0, image.w as f32, image.h as f32))
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                canvases: frame
                    .engine
                    .canvas_bitmaps
                    .iter()
                    .map(|(id, image)| (id.0, image.w, image.h, image.rgba.clone()))
                    .collect(),
            });
            frame.engine.frame_pixels(out);
        }
    }

    pub(crate) fn has_frame_content(&self) -> bool {
        !self.frame_renderers.is_empty()
            || matches!(&self.state, LoadState::Loaded { doc: Some(doc), .. }
            if !doc.embedded_documents.is_empty()
                || (0..doc.len()).any(|i| matches!(&doc.get(dom::NodeId(i)).data, dom::NodeData::Element(el) if matches!(el.tag.as_str(), "iframe" | "frame"))))
    }

    pub(crate) fn invalidate_frame_layouts(&mut self) {
        for frame in self.frame_renderers.values_mut() {
            frame.engine.layout_cache = None;
            frame.engine.invalidate_frame_layouts();
        }
    }

    pub(crate) fn update_frame_bitmaps(&mut self) {
        if !self.has_frame_content() && self.frame_snapshots.is_none() {
            return;
        }
        let snapshots = if let Some(session) = &self.session {
            session.frame_snapshots()
        } else {
            self.frame_snapshots.take().unwrap_or_default()
        };
        // A successfully decoded SVG object already paints from its vector
        // data. Replacing it with the nested viewport bitmap would discard
        // its intrinsic dimensions and include document scrollbars.
        let mut snapshots = snapshots;
        if let LoadState::Loaded { images, .. } = &self.state {
            snapshots.retain(|snapshot| {
                !images
                    .get(&dom::NodeId(snapshot.node_id))
                    .is_some_and(|image| image.svg_bytes.is_some() || image.vector_size.is_some())
            });
        }
        let live: std::collections::HashSet<_> =
            snapshots.iter().map(|s| dom::NodeId(s.node_id)).collect();
        if let LoadState::Loaded { images, .. } = &mut self.state {
            for id in self.frame_renderers.keys() {
                if images
                    .get(id)
                    .is_some_and(|image| image.svg_bytes.is_none() && image.vector_size.is_none())
                {
                    images.remove(id);
                }
            }
        }
        self.frame_renderers.retain(|id, _| live.contains(id));
        for snapshot in snapshots {
            let id = dom::NodeId(snapshot.node_id);
            let font = self.font.clone();
            // Match the raster-image allocation bound; CSS can request unbounded iframe sizes.
            let pixels = (snapshot.width as f64 * self.scale as f64)
                * (snapshot.height as f64 * self.scale as f64);
            if pixels > MAX_IMAGE_PIXELS as f64 {
                continue;
            }
            let renderer = self
                .frame_renderers
                .entry(id)
                .or_insert_with(|| FrameRenderer {
                    generation: snapshot.generation,
                    version: None,
                    resource_key: 0,
                    engine: Box::new(Engine::with_font(font.clone())),
                });
            if renderer.generation != snapshot.generation {
                *renderer = FrameRenderer {
                    generation: snapshot.generation,
                    version: None,
                    resource_key: 0,
                    engine: Box::new(Engine::with_font(font.clone())),
                };
            }
            let child = &mut renderer.engine;
            child.transparent_canvas = matches!(&self.state, LoadState::Loaded {doc:Some(doc), ..}
                if matches!(&doc.get(id).data,dom::NodeData::Element(e) if e.tag=="object"));
            child.js_context = snapshot.host;
            child.open_audio = self.open_audio.clone();
            child.background_media = self.background_media;
            if child.is_dark != self.is_dark
                || child.reduced_motion != self.reduced_motion
                || child.contrast != self.contrast
                || child.forced_colors != self.forced_colors
            {
                child.layout_cache = None;
            }
            child.is_dark = self.is_dark;
            child.reduced_motion = self.reduced_motion;
            child.contrast = self.contrast;
            child.forced_colors = self.forced_colors;
            child.set_viewport(snapshot.width, snapshot.height, self.scale);
            if renderer.version != Some(snapshot.version) {
                let key = image_key(&snapshot.doc);
                let images = if renderer.version.is_none() || key != renderer.resource_key {
                    collect_images(&snapshot.doc, &snapshot.url, &mut Vec::new())
                } else if let LoadState::Loaded { images, .. } = &mut child.state {
                    std::mem::take(images)
                } else {
                    HashMap::new()
                };
                renderer.resource_key = key;
                child.load_web_fonts(&snapshot.styles, &snapshot.url, &snapshot.doc);
                child.videos.sync(
                    &snapshot.doc,
                    &base_url(&snapshot.doc, &snapshot.url),
                    child.open_audio.clone(),
                    child.background_media,
                );
                child.state = LoadState::Loaded {
                    url: snapshot.url,
                    doc: Some(snapshot.doc),
                    styles: snapshot.styles,
                    console: Vec::new(),
                    images,
                    image_sources: None,
                };
                child.layout_cache = None;
                renderer.version = Some(snapshot.version);
            }
            child.scroll_x = snapshot.scroll_x * self.scale;
            child.scroll_y = snapshot.scroll_y * self.scale;
            child.frame_canvas_lists = Some(snapshot.canvas_lists);
            child.frame_scroll_offsets = Some(snapshot.element_scroll_offsets);
            child.frame_snapshots = Some(snapshot.children);
            let frame = child.render();
            let bitmap = DecodedImage {
                half: Default::default(),
                vector_size: None,
                svg_bytes: None,
                animation: None,
                w: frame.width,
                h: frame.height,
                rgba: frame.pixels.clone(),
            };
            if let LoadState::Loaded { images, .. } = &mut self.state {
                images.insert(id, bitmap.into());
            }
        }
        if let Some(session) = &self.session {
            let mut pixels = Vec::new();
            self.frame_pixels(&mut pixels);
            if !pixels.is_empty() {
                session.set_frame_pixels(pixels);
            }
        }
        style::set_viewport_metrics(self.vp_w as f32, self.vp_h as f32, self.scale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn escape(value: &str) -> String {
        value.replace('&', "&amp;").replace('"', "&quot;")
    }
    fn page(html: &str) -> Engine {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "browser-frame-{}-{}.html",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&path, html).unwrap();
        let mut engine = Engine::new();
        engine.set_viewport(200, 160, 1.0);
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        std::fs::remove_file(path).unwrap();
        engine
    }
    fn pixel(fb: &Framebuffer, x: usize, y: usize) -> [u8; 3] {
        let i = y * fb.stride as usize + x * 4;
        [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
    }
    #[test]
    fn wheel_scrolls_the_frame_under_the_pointer() {
        let mut e = page(
            r#"<frameset cols="50,*"><frame srcdoc="left"><frame srcdoc="<body style='margin:0'><div style='height:900px'>top</div>"></frameset>"#,
        );
        e.render();
        e.scroll_at(100., 50., 80.);
        e.scroll_at(100., 50., 20.);
        e.render();
        assert_eq!(
            e.console_eval("[scrollY,frames[0].scrollY,frames[1].scrollY].join()"),
            "0,0,100"
        );
    }

    #[test]
    fn nested_frameset_paints_and_targets_the_top_from_a_map() {
        let child = r##"<body style="margin:0;background:red"><img width="100" height="80" usemap="#nav" src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='100'%20height='80'/%3E"><map name="nav"><area shape="rect" coords="10,10,40,40" href="https://example.org/notes" target="_top"></map>"##;
        let mut e = page(&format!(
            r#"<html><head><title>Frames</title></head><frameset rows="40,*"><noframes>fallback</noframes>
            <frameset cols="50,*"><frame srcdoc="left"><frame srcdoc="right"></frameset>
            <frame srcdoc="{}"></frameset></html>"#,
            escape(child)
        ));
        assert_eq!(pixel(e.render(), 155, 112), [255, 0, 0]);
        assert_eq!(
            e.console_eval("document.body.tagName + ',' + window.length"),
            "FRAMESET,3"
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('frame'),f=>{let r=f.getBoundingClientRect();return [r.x,r.y,r.width,r.height]}).join('|')"),"0,0,50,40|56,0,144,40|0,46,200,114");
        e.dispatch_click(60., 66.);
        assert!(e.take_navigation_request().is_none());
        e.render();
        e.dispatch_click(20., 66.);
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://example.org/notes".into(), false))
        );
    }

    #[test]
    fn iframe_pointer_sequence_uses_child_coordinates_and_bubbles_only_inside() {
        let child = r#"<body style="margin:0"><button style="width:80px;height:60px">Go</button>
            <script>
                const seen = [];
                for (const kind of ['mousemove', 'mousedown', 'mouseup', 'click']) {
                    document.body.addEventListener(kind, e => {
                        seen.push(e.type);
                        if (kind === 'click') parent.postMessage([seen.join('/'), e.target.tagName, e.clientX, e.clientY].join(), '*');
                    });
                }
            </script>"#;
        let mut e = page(&format!(
            r#"<body style="margin:0">
            <iframe style="position:absolute;left:10px;top:20px;border:4px solid;width:80px;height:60px" srcdoc="{}"></iframe>
            <script>var clicks=0; document.onclick=()=>clicks++; onmessage=e=>document.title=e.data;</script>"#,
            escape(child)
        ));
        e.set_viewport(200, 160, 2.);
        e.render();
        assert!(e.frame_mouse_target(22., 60.).is_none(), "frame border");
        e.dispatch_move(68., 88.);
        e.dispatch_mouse("mousedown", 68., 88.);
        e.dispatch_mouse("mouseup", 68., 88.);
        e.dispatch_click(68., 88.);
        e.tick();
        assert_eq!(
            e.console_eval("document.title + ':' + clicks"),
            "mousemove/mousedown/mouseup/click,BUTTON,20,20:0"
        );
    }

    #[test]
    fn nested_frame_click_respects_parent_overlay() {
        let inner = r#"<body style="margin:0"><button style="width:60px;height:40px" onclick="parent.postMessage('hit','*')">Go</button>"#;
        let child = format!(
            r#"<body style="margin:0"><iframe style="border:0;width:60px;height:40px" srcdoc="{}"></iframe>
            <script>addEventListener('message', e=>parent.postMessage(e.data,'*'))</script>"#,
            escape(inner)
        );
        let mut e = page(&format!(
            r#"<body style="margin:0"><iframe style="border:0;width:100px;height:80px" srcdoc="{}"></iframe>
            <div style="position:absolute;top:0;left:0;width:20px;height:20px;z-index:1"></div>
            <script>addEventListener('message', e=>document.title=e.data)</script>"#,
            escape(&child)
        ));
        e.render();
        assert!(e.frame_mouse_target(10., 10.).is_none());
        e.dispatch_click(30., 20.);
        for _ in 0..3 {
            e.tick();
        }
        assert_eq!(e.console_eval("document.title"), "hit");
    }

    #[test]
    fn iframe_paints_live_content_clipped_in_parent_stacking_order() {
        let child = "<body style='margin:0;background:red'><div style='width:300px;height:300px;background:red'></div></body>";
        let mut e = page(&format!("<body style='margin:0;background:blue'><iframe id=f style='position:absolute;left:10px;top:10px;width:80px;height:60px;border:4px solid green' srcdoc=\"{}\"></iframe><div style='position:absolute;left:30px;top:30px;width:10px;height:10px;background:lime;z-index:1'></div></body>", escape(child)));
        let fb = e.render();
        assert_eq!(pixel(fb, 15, 15), [255, 0, 0]);
        assert_eq!(pixel(fb, 11, 11), [0, 128, 0]);
        assert_eq!(pixel(fb, 32, 32), [0, 255, 0]);
        assert_eq!(pixel(fb, 100, 40), [0, 0, 255]);
        e.console_eval("f.contentDocument.body.style.background='yellow'; f.contentDocument.body.firstChild.style.background='yellow'");
        assert_eq!(pixel(e.render(), 15, 15), [255, 255, 0]);
        e.console_eval("f.remove()");
        assert_eq!(pixel(e.render(), 15, 15), [0, 0, 255]);
        assert!(e.frame_renderers.is_empty());
    }
    #[test]
    fn written_blank_frame_paints_on_close_and_discards_superseded_writes() {
        let mut e = page(
            r#"<body style="margin:0"><iframe id=f style="width:80px;height:60px;border:0"></iframe>"#,
        );
        e.console_eval(r#"var d=f.contentDocument; d.open(); d.write('<style>body{background:lime}</style>'); d.writeln('<body>'); d.close()"#);
        assert_eq!(pixel(e.render(), 30, 30), [0, 255, 0]);
        e.console_eval(r#"d.open(); d.write('<body style="background:red">'); d.open(); d.write('<body style="background:blue">'); d.close()"#);
        assert_eq!(pixel(e.render(), 30, 30), [0, 0, 255]);
        e.console_eval(r#"d.open(); d.write('<body style="background:red">'); f.srcdoc='<body style="background:lime">'; d.close()"#);
        assert_eq!(pixel(e.render(), 30, 30), [0, 255, 0]);
    }

    #[test]
    fn iframe_resizes_navigates_and_renders_nested_documents() {
        let inner = "<body style='margin:0;background:lime'></body>";
        let child = format!("<body style='margin:0;background:red'><iframe style='width:30px;height:20px;border:0' srcdoc=\"{}\"></iframe></body>", escape(inner));
        let mut e = page(&format!("<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' srcdoc=\"{}\"></iframe></body>",escape(&child)));
        assert_eq!(pixel(e.render(), 10, 10), [0, 255, 0]);
        assert_eq!(pixel(e.render(), 50, 40), [255, 0, 0]);
        e.console_eval("f.style.width='120px'; f.style.height='90px'");
        e.render();
        assert_eq!(
            e.console_eval("f.contentWindow.innerWidth + 'x' + f.contentWindow.innerHeight"),
            "120x90"
        );
        e.console_eval("f.srcdoc=\"<body style='margin:0;background:yellow'></body>\"");
        assert_eq!(pixel(e.render(), 10, 10), [255, 255, 0]);
        assert!(e
            .frame_renderers
            .values()
            .next()
            .unwrap()
            .engine
            .frame_renderers
            .is_empty());
    }
    #[test]
    fn iframe_canvas_is_rasterized_at_device_scale() {
        let child = "<body style='margin:0'><canvas id=c width=40 height=30></canvas><script>var ctx=c.getContext('2d');ctx.fillStyle='red';ctx.fillRect(0,0,40,30)</script></body>";
        let mut e = page(&format!("<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' srcdoc=\"{}\"></iframe></body>",escape(child)));
        e.set_viewport(200, 160, 2.0);
        assert_eq!(pixel(e.render(), 50, 30), [255, 0, 0]);
        assert_eq!(pixel(e.render(), 100, 30), [255, 255, 255]);
        assert_eq!(e.console_eval("f.contentWindow.devicePixelRatio"), "2");
        assert_eq!(
            e.console_eval("Array.from(f.contentWindow.ctx.getImageData(1,1,1,1).data).join(',')"),
            "255,0,0,255"
        );
    }
    #[test]
    fn lazy_iframe_waits_for_scroll_then_loads_once() {
        let mut e = page(
            r#"<body style="margin:0"><div style="height:900px"></div>
            <iframe loading="LaZy" style="width:80px;height:60px;border:0" srcdoc="<body style='margin:0;background:lime'>"
                onload="document.body.setAttribute('data-loaded', (document.body.getAttribute('data-loaded') || '') + 'x')"></iframe>"#,
        );
        e.render();
        e.tick();
        assert_eq!(e.body_attr("data-loaded"), None);
        assert!(e.frame_renderers.is_empty());
        e.scroll_by(900.);
        for _ in 0..4 {
            e.render();
            e.tick();
        }
        assert_eq!(e.body_attr("data-loaded").as_deref(), Some("x"));
        assert_eq!(pixel(e.render(), 30, 130), [0, 255, 0]);
    }

    #[test]
    fn deferred_frame_exposes_initial_document_before_intersection() {
        let mut e = page(
            r#"<body><div style="height:900px"></div>
            <iframe id="f" loading="lazy" srcdoc="loaded"></iframe>"#,
        );
        e.render();
        assert_eq!(e.console_eval("var d = f.contentDocument; d.defaultView === f.contentWindow && d === f.contentDocument && d.body.textContent === ''"), "true");
        e.scroll_by(900.);
        for _ in 0..4 {
            e.render();
            e.tick();
        }
        assert_eq!(
            e.console_eval("f.contentDocument.body.textContent"),
            "loaded"
        );
    }

    #[test]
    fn lazy_iframe_switching_to_eager_loads_the_latest_source_offscreen() {
        let mut e = page(
            r#"<body><div style="height:900px"></div>
            <iframe loading="lazy" srcdoc="old"></iframe>
            <script>
            const f = document.querySelector('iframe');
            f.onload = () => document.body.setAttribute('data-loaded', f.contentDocument.body.textContent);
            f.srcdoc = '<body>new</body>';
            f.loading = 'eager';
            </script>"#,
        );
        e.render();
        e.tick();
        assert_eq!(e.body_attr("data-loaded").as_deref(), Some("new"));
    }

    #[test]
    fn iframe_lazy_image_loads_once_after_intersection() {
        let child = r#"<body style="margin:0;background:red">
            <img id="photo" width="10" height="10">
            <script>
            let count = 0;
            const img = document.querySelector('#photo');
            img.addEventListener('load', () => {
                document.body.style.background = ++count === 1 && img.naturalWidth === 1 ? 'lime' : 'blue';
            });
            new IntersectionObserver(([entry]) => {
                if (entry.isIntersecting) img.src='data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC';
            }).observe(img);
            </script>"#;
        let mut e = page(&format!(
            r#"<body style='margin:0'><iframe style='width:80px;height:60px;border:0' srcdoc="{}"></iframe>"#,
            escape(child)
        ));
        for _ in 0..4 {
            e.render();
            e.tick();
        }
        assert_eq!(pixel(e.render(), 30, 30), [0, 255, 0]);
    }

    #[test]
    fn iframe_observes_visibility_changes_in_its_own_viewport() {
        let child = r#"<body style="margin:0;background:red">
            <div id="target" style="position:absolute;top:70px;width:20px;height:10px"></div>
            <script>
            let calls = 0;
            new IntersectionObserver(entries => {
                const e = entries[0];
                document.body.style.background = ++calls === 1 && !e.isIntersecting ? "blue" :
                    calls === 2 && e.intersectionRatio === 1 ? "lime" : "red";
            }).observe(document.querySelector('#target'));
            </script>"#;
        let mut e = page(&format!(
            r#"<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' srcdoc="{}"></iframe>"#,
            escape(child)
        ));
        e.render();
        e.tick();
        assert_eq!(pixel(e.render(), 30, 30), [0, 0, 255]);
        e.console_eval("f.contentDocument.querySelector('#target').style.top='5px'");
        e.tick();
        assert_eq!(pixel(e.render(), 30, 30), [0, 255, 0]);
        e.tick();
        assert_eq!(pixel(e.render(), 30, 30), [0, 255, 0]);
    }

    #[test]
    fn iframe_tasks_have_paint_opportunities_between_them() {
        let mut e = page(
            r#"<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' srcdoc="<body style='margin:0;background:white'></body>"></iframe></body>"#,
        );
        e.console_eval("setTimeout(function(){f.contentDocument.body.style.background='red';setTimeout(function(){f.contentDocument.body.style.background='blue'},0)},0)");
        assert_eq!(pixel(e.framebuffer.as_ref().unwrap(), 10, 10), [255, 0, 0]);
        e.tick();
        assert_eq!(pixel(e.framebuffer.as_ref().unwrap(), 10, 10), [0, 0, 255]);
    }
    #[test]
    fn cross_origin_iframe_paints_without_exposing_its_dom() {
        let mut e = page(
            r#"<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' src="data:text/html,%3Cbody%20style='margin:0;background:lime'%3E%3C/body%3E"></iframe></body>"#,
        );
        assert_eq!(pixel(e.render(), 10, 10), [0, 255, 0]);
        assert_eq!(e.console_eval("f.contentDocument === null"), "true");
    }
    #[test]
    fn iframe_document_scroll_uses_its_own_viewport() {
        let child = "<body style='margin:0'><div style='height:60px;background:red'></div><div style='height:100px;background:blue'></div></body>";
        let mut e = page(&format!(
            r#"<body style='margin:0;background:lime'><iframe id=f style='width:80px;height:50px;border:0' srcdoc="{}"></iframe></body>"#,
            escape(child)
        ));
        assert_eq!(pixel(e.render(), 10, 10), [255, 0, 0]);
        e.console_eval("f.contentWindow.scrollTo(0,60)");
        assert_eq!(pixel(e.render(), 10, 10), [0, 0, 255]);
        assert_eq!(pixel(e.render(), 100, 10), [0, 255, 0]);
    }
    #[test]
    fn iframe_element_scroll_tracks_reset_detach_and_reattach() {
        let child = "<body style='margin:0'><div id=s style='height:40px;width:60px;overflow:auto'><div style='height:50px;background:red'></div><div style='height:100px;background:blue'></div></div></body>";
        let mut e = page(&format!(
            r#"<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' srcdoc="{}"></iframe></body>"#,
            escape(child)
        ));
        assert_eq!(pixel(e.render(), 10, 10), [255, 0, 0]);
        e.console_eval("var s=f.contentDocument.getElementById('s'); s.scrollTop=50");
        assert_eq!(pixel(e.render(), 10, 10), [0, 0, 255]);
        e.console_eval("s.scrollTop=0");
        assert_eq!(pixel(e.render(), 10, 10), [255, 0, 0]);
        e.console_eval("s.scrollTop=50; s.remove()");
        assert_eq!(pixel(e.render(), 10, 10), [255, 255, 255]);
        e.console_eval("f.contentDocument.body.appendChild(s)");
        assert_eq!(pixel(e.render(), 10, 10), [0, 0, 255]);
    }
    #[test]
    fn iframe_percentage_width_does_not_change_auto_height() {
        let mut e = page(
            r#"<body style='margin:0'><div id=p style='width:120px'><iframe id=f style='width:100%;border:0' srcdoc="<body style='margin:0;background:lime'></body>"></iframe></div></body>"#,
        );
        e.render();
        assert_eq!(
            e.console_eval("f.contentWindow.innerWidth + 'x' + f.contentWindow.innerHeight"),
            "120x150"
        );
        e.console_eval("p.style.width='180px'");
        assert_eq!(
            e.console_eval("f.contentWindow.innerWidth + 'x' + f.contentWindow.innerHeight"),
            "180x150"
        );
        assert_eq!(pixel(e.render(), 170, 10), [0, 255, 0]);
    }

    #[test]
    fn iframe_propagates_media_preferences_and_live_toggles() {
        let child = r#"<!doctype html><head><style>
            body { margin: 0; background: rgb(220, 0, 0); }
            @media (prefers-reduced-motion: reduce) and (prefers-contrast: more) {
                body { background: rgb(0, 180, 0); }
            }
        </style></head><body><script>
            window.__changes = 0;
            window.__mql = window.matchMedia('(prefers-reduced-motion: reduce)');
            window.__mql.addEventListener('change', function() { window.__changes++; });
        </script></body>"#;
        let mut e = page(&format!(
            r#"<body style='margin:0'><iframe id=f style='width:80px;height:60px;border:0' srcdoc="{}"></iframe></body>"#,
            escape(child)
        ));

        // Before live toggle: default preferences apply in both iframe CSS and matchMedia.
        assert_eq!(pixel(e.render(), 10, 10), [220, 0, 0]);
        assert_eq!(
            e.console_eval(
                "f.contentWindow.matchMedia('(prefers-reduced-motion: reduce)').matches + ',' + \
                 f.contentWindow.matchMedia('(prefers-contrast: more)').matches + ',' + \
                 f.contentWindow.matchMedia('(forced-colors: active)').matches + ',' + \
                 f.contentWindow.__changes"
            ),
            "false,false,false,0"
        );

        // Live toggle propagates to child HostContext, MediaQueryList listeners, and child CSS paint.
        e.set_media_preferences(true, style::ContrastPreference::More, false);
        assert_eq!(pixel(e.render(), 10, 10), [0, 180, 0]);
        assert_eq!(
            e.console_eval(
                "f.contentWindow.matchMedia('(prefers-reduced-motion: reduce)').matches + ',' + \
                 f.contentWindow.matchMedia('(prefers-contrast: more)').matches + ',' + \
                 f.contentWindow.matchMedia('(forced-colors: active)').matches + ',' + \
                 f.contentWindow.__changes"
            ),
            "true,true,false,1"
        );

        // Toggle forced-colors on as well and verify iframe matchMedia reflects it.
        e.set_media_preferences(true, style::ContrastPreference::NoPreference, true);
        assert_eq!(
            e.console_eval(
                "f.contentWindow.matchMedia('(forced-colors: active)').matches + ',' + \
                 f.contentWindow.matchMedia('(prefers-contrast: custom)').matches"
            ),
            "true,true"
        );
    }
}
