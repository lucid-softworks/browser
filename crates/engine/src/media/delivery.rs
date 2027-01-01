//! One decoder owner per document. The page publishes the latest desired
//! sources and consumes only the most recent complete set of pictures.
use super::*;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Exchange {
    request: Option<Vec<Source>>,
    ready: Option<(PageImages, HashMap<NodeId, Arc<str>>)>,
    audio: bool,
    pub(super) feed: Option<super::layer::Feed>,
}

pub(super) struct Worker {
    direct: HashMap<NodeId, Arc<str>>,
    sources: Vec<Source>,
    pub(super) exchange: Arc<Mutex<Exchange>>,
    wake: mpsc::SyncSender<()>,
    starting: bool,
    pub(super) resized: bool,
}

impl Worker {
    pub(super) fn new(open: Option<audio::AudioFactory>) -> Option<Self> {
        let (wake, events) = mpsc::sync_channel(1);
        let exchange = Arc::new(Mutex::new(Exchange::default()));
        let shared = exchange.clone();
        let observer = net::NetworkObserver::current();
        std::thread::Builder::new()
            .name("browser-media".into())
            .spawn(move || {
                let _scope = observer.enter();
                run(events, shared, open);
            })
            .ok()?;
        Some(Self {
            direct: HashMap::new(),
            sources: vec![],
            exchange,
            wake,
            starting: false,
            resized: false,
        })
    }

    pub(super) fn sync(&mut self, sources: Vec<Source>, presented: &mut PageImages) {
        self.resized = false;
        if self.sources.len() == sources.len()
            && self
                .sources
                .iter()
                .zip(&sources)
                .all(|(old, new)| old.playing == new.playing && old.same_media(new))
        {
            return;
        }
        // Retain the last frame on pause, but never paint a previous source
        // over its replacement, even if the old fetch is still running.
        presented.retain(|id, _| {
            self.sources
                .iter()
                .any(|old| old.id == *id && sources.iter().any(|s| s.same_media(old)))
        });
        self.sources = sources;
        self.starting = true;
        let mut slot = self.exchange.lock().unwrap();
        slot.feed = None;
        slot.request = Some(self.sources.clone());
        slot.ready = None;
        slot.audio = false;
        drop(slot);
        let _ = self.wake.try_send(());
    }

    pub(super) fn poll(&mut self, presented: &mut PageImages) -> bool {
        let Some((next, direct)) = self.exchange.lock().unwrap().ready.take() else {
            return false;
        };
        self.direct = direct;
        let starting = self.starting;
        self.starting = false;
        let changed = next.len() != presented.len()
            || next
                .iter()
                .any(|(id, f)| presented.get(id).is_none_or(|old| !Arc::ptr_eq(old, f)));
        self.resized |= next.len() != presented.len()
            || next.iter().any(|(id, image)| {
                presented
                    .get(id)
                    .is_none_or(|old| (old.w, old.h) != (image.w, image.h))
            });
        *presented = next;
        changed || starting
    }

    pub(super) fn direct_url(&self, id: NodeId) -> Option<&str> {
        self.direct.get(&id).map(AsRef::as_ref)
    }
    pub(super) fn contains(&self, id: NodeId) -> bool {
        self.sources.iter().any(|s| s.id == id)
    }

    pub(super) fn pending(&self, id: NodeId) -> bool {
        self.sources
            .iter()
            .any(|s| s.id == id && s.playing && (self.starting || s.stream.is_some()))
    }
    pub(super) fn audio_active(&self) -> bool {
        self.exchange.lock().unwrap().audio
    }
}

// The sender belongs only to the page. Navigation drops it without waiting
// for an outstanding fetch. No page or decoder lock is held during decoding.
fn run(
    events: mpsc::Receiver<()>,
    exchange: Arc<Mutex<Exchange>>,
    open: Option<audio::AudioFactory>,
) {
    let mut players = Players::default();
    let mut playing = false;
    let mut last = Instant::now();
    loop {
        if playing {
            let delay = players
                .0
                .values()
                .filter(|player| player.last.is_some())
                .filter_map(|player| player.live.as_ref()?.next_picture())
                .min()
                .unwrap_or(Duration::from_millis(8));
            if let Err(mpsc::RecvTimeoutError::Disconnected) =
                events.recv_timeout(delay.saturating_sub(last.elapsed()))
            {
                break;
            }
        } else if events.recv().is_err() {
            break;
        }
        last = Instant::now();
        let request = exchange.lock().unwrap().request.take();
        let sync = request.is_some();
        if let Some(sources) = request {
            players.sync(sources, open.clone());
        }
        let changed = players.advance(Instant::now());
        playing = players.0.values().any(|p| {
            p.last.is_some()
                && (p.live.as_ref().is_some_and(|l| l.running()) || p.index + 1 < p.frames.len())
        });
        let mut slot = exchange.lock().unwrap();
        if slot.request.is_some() {
            continue;
        }
        slot.audio = players
            .0
            .values()
            .any(|p| p.last.is_some() && p.live.as_ref().is_some_and(|l| l.audio.active()));
        if changed || sync {
            let frames: PageImages = players.frames().map(|(id, f)| (id, f.clone())).collect();
            let wake = slot.feed.as_mut().and_then(|feed| feed.update(&frames));
            let direct = players
                .0
                .iter()
                .filter(|(_, p)| p.direct)
                .map(|(&id, p)| (id, p.url.clone()))
                .collect();
            slot.ready = Some((frames, direct));
            drop(slot);
            if let Some(wake) = wake {
                wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_until(mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "media worker timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn background_player_advances_live_clock_without_page_ticks() {
        let stream = Arc::new(Mutex::new(dom::stream::Stream {
            ranges: vec![(0., 5.)],
            ..Default::default()
        }));
        let mut worker = Worker::new(None).unwrap();
        let mut images = PageImages::new();
        let mut source = Source {
            id: NodeId(1),
            playing: true,
            url: "blob:test".into(),
            stream: Some(stream.clone()),
        };
        worker.sync(vec![source.clone()], &mut images);
        wait_until(|| stream.lock().unwrap().position > 0.02);
        source.playing = false;
        worker.sync(vec![source], &mut images);
        wait_until(|| {
            worker.poll(&mut images);
            !worker.starting
        });
        let paused = stream.lock().unwrap().position;
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(paused, stream.lock().unwrap().position);
        drop(worker);
        wait_until(|| Arc::strong_count(&stream) == 1);
    }

    #[test]
    fn background_player_presents_pauses_replaces_and_retires() {
        let mut worker = Worker::new(None).unwrap();
        let id = NodeId(1);
        let mut url = "data:video/mp4;base64,".to_string();
        crate::append_base64(
            include_bytes!("../../tests/fixtures/red-blue.mp4"),
            &mut url,
        );
        let mut source = Source {
            id,
            playing: true,
            url: url.into(),
            stream: None,
        };
        let mut images = PageImages::new();
        worker.sync(vec![source.clone()], &mut images);
        assert!(images.is_empty());
        wait_until(|| worker.poll(&mut images));
        assert!(images[&id].rgba[0] > 245);
        source.playing = false;
        worker.sync(vec![source.clone()], &mut images);
        wait_until(|| {
            worker.poll(&mut images);
            !worker.starting
        });
        let paused = images[&id].clone();
        assert!(paused.rgba[0] > 245);
        assert!(!worker.poll(&mut images));
        source.playing = true;
        worker.sync(vec![source.clone()], &mut images);
        wait_until(|| {
            worker.poll(&mut images);
            images[&id].rgba[2] > 245
        });
        source.url = "data:video/mp4,broken".into();
        worker.sync(vec![source], &mut images);
        assert!(images.is_empty());
        wait_until(|| {
            worker.poll(&mut images);
            !worker.starting
        });
        assert!(images.is_empty());
        let state = Arc::downgrade(&worker.exchange);
        drop(worker);
        wait_until(|| state.upgrade().is_none());
    }
}
