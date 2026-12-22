//! The shell supplies screen or window pixels only after a native chooser decision.
//! Tab rendering stays local to the engine. Each token belongs to one broker.
use super::*;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use ring::rand::{SecureRandom, SystemRandom};

pub use paint::Framebuffer as CaptureFrame;
pub struct DesktopSource {
    pub kind: &'static str,
    pub read: Arc<dyn Fn() -> Option<CaptureFrame> + Send + Sync>,
}
pub(super) struct Stream {
    source: Option<DesktopSource>,
    tab: u64,
    key: String,
    consumer: Option<u64>,
    started: Instant,
    last: Option<Instant>,
    pending: Option<Value>,
    audio_allowed: bool,
    video_enabled: bool,
    fps: u64,
    width: usize,
    height: usize,
    audio: Option<Audio>,
}
#[derive(Default)]
struct Audio {
    tap: Option<js::AudioTap>,
    pending: Option<Value>,
    start: Option<Instant>,
    sent: u64,
    encoders: HashMap<u64, Box<recording::AudioEncoder>>,
}
impl Audio {
    fn tick(&mut self, session: Option<&js::Session>) -> Option<Value> {
        if self.start.is_none() {
            self.start = Some(Instant::now());
            self.tap = session.map(js::Session::capture_audio);
        }
        let elapsed = self.start?.elapsed().as_millis() as u64 / 20;
        if elapsed <= self.sent {
            return None;
        }
        // The device and tab timer run on separate clocks. Allow up to 100 ms
        // of scheduling jitter before filling missing packets with silence.
        let ready = self.tap.as_ref().map_or(0, js::AudioTap::ready_packets) as u64;
        let due = elapsed.min((self.sent + ready).max(elapsed.saturating_sub(5)));
        if due <= self.sent {
            return None;
        }
        let token = self.pending.take()?;
        self.sent = self.sent.max(due.saturating_sub(10));
        let timestamp = self.sent * 20_000;
        let mut pcm = Vec::with_capacity(19200);
        while self.sent < due {
            let samples = self.tap.as_ref().map_or([0i16; 960], js::AudioTap::read);
            pcm.extend(samples.into_iter().flat_map(i16::to_le_bytes));
            self.sent += 1;
        }
        Some(
            json!({"type":"response","token":token,"value":{"timestamp":timestamp,"pcm":STANDARD.encode(pcm)}}),
        )
    }
}
impl State {
    fn reserve_video(
        &mut self,
        tab: u64,
        source: Option<DesktopSource>,
        audio_allowed: bool,
    ) -> Result<Value, String> {
        let mut bytes = [0; 24];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "No stream ID available")?;
        let key = URL_SAFE_NO_PAD.encode(bytes);
        self.video = Some(Stream {
            source,
            tab,
            key: key.clone(),
            consumer: None,
            started: Instant::now(),
            last: None,
            pending: None,
            audio_allowed,
            video_enabled: true,
            audio: None,
            fps: 10,
            width: 320,
            height: 180,
        });
        self.video_event(tab, "pending");
        Ok(json!(key))
    }
    fn video_event(&self, tab: u64, status: &str) {
        let event =
            json!({"type":"video","details":{"status":status,"tabId":tab,"fullscreen":false}});
        for client in self
            .clients
            .values()
            .filter(|c| !matches!(c.role, Role::Content(..) | Role::User(..)))
        {
            if let Some(q) = client.queue.upgrade() {
                let _ = q.push(event.clone());
            }
        }
    }
    pub(super) fn stop_video(&mut self, tab: u64) {
        if self.chooser.as_ref().is_some_and(|c| c.tab == tab) {
            self.chooser = None;
        }
        if self.video_grant.is_some_and(|(id, _)| id == tab) {
            self.video_grant = None
        }
        if self.video.as_ref().is_some_and(|v| v.tab == tab) {
            let v = self.video.take().unwrap();
            if let Some(q) = v
                .consumer
                .and_then(|id| self.clients.get(&id))
                .and_then(|c| c.queue.upgrade())
            {
                for token in [v.pending, v.audio.and_then(|a| a.pending)]
                    .into_iter()
                    .flatten()
                {
                    let _ =
                        q.push(json!({"type":"response","token":token,"error":"Capture ended"}));
                }
            }
            self.video_event(tab, "stopped");
        }
    }
    pub(super) fn close_consumer(&mut self, id: u64) {
        if self.chooser.as_ref().is_some_and(|c| c.owner == id) {
            self.chooser = None;
        }
        if let Some(tab) = self
            .video
            .as_ref()
            .filter(|v| v.consumer == Some(id))
            .map(|v| v.tab)
        {
            self.stop_video(tab)
        }
    }
    pub(super) fn video_call(
        &mut self,
        id: u64,
        privileged: bool,
        a: &Value,
    ) -> Result<Value, String> {
        let op = a["method"].as_str().ok_or("Missing video operation")?;
        if op == "list" && privileged {
            return Ok(match &self.video {
                Some(v) => {
                    json!([{"tabId":v.tab,"status":if v.consumer.is_some(){"active"}else{"pending"},"fullscreen":false}])
                }
                None => json!([]),
            });
        }
        if op == "reserve" && privileged {
            let (tab, time) = self
                .video_grant
                .take()
                .ok_or("Tab capture requires a toolbar action or shortcut")?;
            if time.elapsed() > Duration::from_secs(5)
                || self.active != tab
                || self.video.is_some()
                || self.chooser.is_some()
                || a.get("targetTabId").is_some_and(|v| v != tab)
                || a.get("consumerTabId").is_some()
                || !self
                    .tabs
                    .get(&tab)
                    .is_some_and(|t| t.url.starts_with("https://") || t.url.starts_with("http://"))
            {
                return Err("Tab capture unavailable".into());
            }
            return self.reserve_video(tab, None, true);
        }
        let v = self
            .video
            .as_mut()
            .filter(|v| a["streamId"] == v.key)
            .ok_or("Unknown or expired stream")?;
        let tab = v.tab;
        let start =
            op == "consume" && v.consumer.is_none() && v.started.elapsed() < Duration::from_secs(5);
        if op == "canAudio" {
            return Ok(json!(v.audio_allowed));
        }
        if start {
            if a["audio"] == true {
                if !v.audio_allowed {
                    return Err("Audio was not approved for this source".into());
                }
                v.audio = Some(Audio::default());
            }
            v.video_enabled = a["video"] != false;
            if !v.video_enabled && v.audio.is_none() {
                return Err("Expected audio or video".into());
            }
        }
        if start || (op == "constraints" && v.consumer == Some(id)) {
            v.width = a["width"].as_u64().unwrap_or(320).clamp(1, 640) as usize;
            v.height = a["height"].as_u64().unwrap_or(180).clamp(1, 360) as usize;
            v.fps = a["fps"].as_u64().unwrap_or(10).clamp(1, 10);
            let surface = match v.source.as_ref().map(|src| src.kind) {
                Some("screen") => "monitor",
                Some("window") => "window",
                _ => "browser",
            };
            let result = json!({"tab":tab,"displaySurface":surface,"frameRate":v.fps});
            if start {
                v.consumer = Some(id);
                self.video_event(tab, "active");
            }
            return Ok(result);
        }
        if v.consumer != Some(id) {
            return Err("Invalid stream consumer".into());
        }
        match op {
            "audio" => {
                let audio = v.audio.as_mut().ok_or("No audio track")?;
                if audio.pending.is_some() {
                    return Err("Outstanding audio request".into());
                }
                audio.pending = Some(a["token"].clone());
            }
            "encodeAudio" | "releaseAudio" => {
                let audio = v.audio.as_mut().ok_or("No audio track")?;
                let recorder = a["recorder"].as_u64().ok_or("Missing recorder ID")?;
                if op == "releaseAudio" {
                    audio.encoders.remove(&recorder);
                    return Ok(Value::Null);
                }
                if a["first"] == true {
                    if audio.encoders.len() >= 4 {
                        return Err("Too many audio recorders".into());
                    }
                    audio
                        .encoders
                        .insert(recorder, Box::new(recording::AudioEncoder::new()?));
                }
                return audio
                    .encoders
                    .get_mut(&recorder)
                    .ok_or("Recorder not started")?
                    .encode(a);
            }
            "frame" if v.video_enabled && v.pending.is_none() => {
                v.pending = Some(a["token"].clone())
            }
            "stopTrack" => {
                let pending = match a["kind"].as_str() {
                    Some("audio") => v.audio.take().and_then(|audio| audio.pending),
                    Some("video") => {
                        v.video_enabled = false;
                        v.pending.take()
                    }
                    _ => return Err("Invalid track kind".into()),
                };
                let ended = v.audio.is_none() && !v.video_enabled;
                if let Some(token) = pending {
                    if let Some(q) = self.clients.get(&id).and_then(|c| c.queue.upgrade()) {
                        let _ =
                            q.push(json!({"type":"response","token":token,"error":"Track ended"}));
                    }
                }
                if ended {
                    self.stop_video(tab)
                }
            }
            "stop" => self.stop_video(tab),
            _ => return Err("Invalid or outstanding video request".into()),
        }
        Ok(Value::Null)
    }
}
impl crate::Engine {
    pub fn extension_recording(&self) -> bool {
        self.extensions.iter().any(|ext| {
            ext.broker
                .state
                .lock()
                .unwrap()
                .video
                .as_ref()
                .is_some_and(|v| v.tab == self.extension_tab)
        })
    }
    pub fn stop_extension_recording(&self) {
        for ext in &self.extensions {
            ext.broker
                .state
                .lock()
                .unwrap()
                .stop_video(self.extension_tab)
        }
    }
    pub(super) fn tick_video(&mut self, visible: bool) {
        let tab = self.extension_tab;
        for i in 0..self.extensions.len() {
            let broker = self.extensions[i].broker.clone();
            let mut s = broker.state.lock().unwrap();
            let Some(v) = s.video.as_ref().filter(|v| v.tab == tab) else {
                continue;
            };
            if !visible
                || !s
                    .tabs
                    .get(&tab)
                    .is_some_and(|t| Some(t.url.as_str()) == self.current_url())
                || (v.consumer.is_none() && v.started.elapsed() >= Duration::from_secs(5))
            {
                s.stop_video(tab);
                continue;
            }
            let Some(owner) = v.consumer else { continue };
            if let Some(event) = s
                .video
                .as_mut()
                .and_then(|v| v.audio.as_mut())
                .and_then(|a| a.tick(self.session.as_ref()))
            {
                if let Some(q) = s.clients.get(&owner).and_then(|c| c.queue.upgrade()) {
                    let _ = q.push(event);
                }
            }
            let v = s.video.as_ref().unwrap();
            if v.last
                .is_some_and(|last| last.elapsed() < Duration::from_secs_f64(1.0 / v.fps as f64))
            {
                continue;
            }

            let v = s.video.as_mut().unwrap();
            let Some(token) = v.pending.take() else {
                continue;
            };
            v.last = Some(Instant::now());
            let (width, height, time) = (v.width, v.height, v.started.elapsed().as_micros() as u64);
            let source = v.source.as_ref().map(|source| source.read.clone());
            let key = v.key.clone();
            drop(s);
            let captured;
            let frame = if let Some(source) = source {
                let Some(image) = source() else {
                    let mut s = broker.state.lock().unwrap();
                    if s.video.as_ref().is_some_and(|v| v.key == key) {
                        s.stop_video(tab);
                    }
                    if let Some(q) = s.clients.get(&owner).and_then(|c| c.queue.upgrade()) {
                        let _=q.push(json!({"type":"response","token":token,"error":"Display source unavailable"}));
                    }
                    continue;
                };
                captured = image;
                &captured
            } else {
                self.render()
            };
            let (w, h) = (frame.width as usize, frame.height as usize);
            if w == 0
                || h == 0
                || (frame.stride as usize) < w.saturating_mul(4)
                || frame.pixels.len() < h.saturating_mul(frame.stride as usize)
            {
                let mut s = broker.state.lock().unwrap();
                if s.video.as_ref().is_some_and(|v| v.key == key) {
                    s.stop_video(tab);
                }
                if let Some(q) = s.clients.get(&owner).and_then(|c| c.queue.upgrade()) {
                    let _ = q.push(
                        json!({"type":"response","token":token,"error":"Invalid video frame"}),
                    );
                }
                continue;
            }
            let scale = (width as f64 / w as f64)
                .min(height as f64 / h as f64)
                .min(1.);
            let width = ((w as f64 * scale).round() as usize).max(1);
            let height = ((h as f64 * scale).round() as usize).max(1);
            let mut bytes = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                let offset = (y * h / height) * frame.stride as usize;
                for x in 0..width {
                    let p = offset + (x * w / width) * 4;
                    bytes.extend_from_slice(&frame.pixels[p..p + 4]);
                }
            }
            let s = broker.state.lock().unwrap();
            if let Some(q) = s.clients.get(&owner).and_then(|c| c.queue.upgrade()) {
                if !s.video.as_ref().is_some_and(|v| v.key == key) {
                    let _ =
                        q.push(json!({"type":"response","token":token,"error":"Capture ended"}));
                    continue;
                }
                let _=q.push(json!({"type":"response","token":token,"value":{"width":width,"height":height,"timestamp":time,"rgba":STANDARD.encode(bytes)}}));
            }
        }
    }
}

pub(super) struct Chooser {
    audio: bool,
    sources: Vec<&'static str>,
    owner: u64,
    request: u64,
    tab: u64,
    url: String,
    started: Instant,
}
impl Broker {
    pub(super) fn choose_media(
        self: &Arc<Self>,
        s: &mut State,
        id: u64,
        args: &Value,
    ) -> Result<Value, String> {
        let request = args["request"].as_u64().ok_or("Missing chooser ID")?;
        if args["cancel"] == true {
            if s.chooser
                .as_ref()
                .is_some_and(|c| c.owner == id && c.request == request)
            {
                s.chooser = None;
            }
            return Ok(Value::Null);
        }
        let sources: Vec<_> = ["tab", "window", "screen"]
            .into_iter()
            .filter(|kind| {
                args["sources"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|v| v == kind))
            })
            .collect();
        if sources.is_empty()
            || args.get("targetTab").is_some()
            || s.chooser.is_some()
            || s.video.is_some()
        {
            return Err("Unsupported or busy sharing request".into());
        }
        let (tab, time) = s
            .video_grant
            .take()
            .ok_or("Share from a toolbar action or shortcut")?;
        let url = s
            .tabs
            .get(&tab)
            .map(|t| t.url.clone())
            .ok_or("Tab closed")?;
        if time.elapsed() > Duration::from_secs(5)
            || s.active != tab
            || !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err("Tab sharing unavailable".into());
        }
        let audio = args["sources"]
            .as_array()
            .is_some_and(|list| list.iter().any(|v| v == "audio"));
        let lines = vec![
            if audio {
                "Tab sharing includes tab audio. Window and screen share video only."
            } else {
                "Choose what to share. Sharing ends on tab switch, navigation or Stop sharing."
            }
            .to_string(),
            format!("Extension ID  {}", self.package.id),
            format!(
                "Tab  {}",
                url.split(['?', '#'])
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(240)
                    .collect::<String>()
            ),
            format!(
                "Requested by  {}",
                self.manifest["name"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(80)
                    .collect::<String>()
            ),
        ];
        let chooser = Arc::new(Chooser {
            audio,
            sources,
            owner: id,
            request,
            tab,
            url,
            started: Instant::now(),
        });
        s.chooser = Some(chooser.clone());
        s.requests.push_back(TabRequest {
            window_id: s.windows.owner(tab),
            operation: TabOperation::Permission(lines),
            reply: s.clients[&id].queue.clone(),
            token: args["token"].clone(),
            grant: Some((Arc::downgrade(self), Grant::Share(chooser))),
        });
        Ok(Value::Null)
    }
}
impl State {
    pub(super) fn approve_share(
        &mut self,
        chooser: &Arc<Chooser>,
        allow: bool,
        source: Option<DesktopSource>,
    ) -> Result<Value, String> {
        if !self
            .chooser
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(c, chooser))
        {
            return Ok(json!(""));
        }
        self.chooser = None;
        if !allow
            || !chooser
                .sources
                .contains(&source.as_ref().map_or("tab", |s| s.kind))
            || chooser.started.elapsed() > Duration::from_secs(60)
            || self.video.is_some()
            || self.active != chooser.tab
            || !self
                .tabs
                .get(&chooser.tab)
                .is_some_and(|t| t.url == chooser.url)
        {
            return Ok(json!(""));
        }
        let audio = chooser.audio && source.is_none();
        self.reserve_video(chooser.tab, source, audio)
    }
}
impl TabRequest {
    pub fn share_choices(&self) -> Vec<&'static str> {
        match &self.grant {
            Some((_, Grant::Share(chooser))) => chooser.sources.clone(),
            _ => vec![],
        }
    }
    pub fn cancellation_check(&self) -> Option<Box<dyn Fn() -> bool + Send>> {
        let (broker, Grant::Share(chooser)) = self.grant.as_ref()? else {
            return None;
        };
        let broker = broker.clone();
        let chooser = chooser.clone();
        Some(Box::new(move || {
            chooser.started.elapsed() > Duration::from_secs(60)
                || broker.upgrade().is_none_or(|b| {
                    !b.state
                        .lock()
                        .unwrap()
                        .chooser
                        .as_ref()
                        .is_some_and(|c| Arc::ptr_eq(c, &chooser))
                })
        }))
    }
}
