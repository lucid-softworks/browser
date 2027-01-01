//! Shared tab icons. Only anonymous HTTP(S) results enter the profile cache.
//! Disk and network work run off the tab thread, outside the shared lock.
use crate::{
    decode_favicon, fetch_favicon, DecodedImage, Favicon, SystemFont, FAVICON_PX, MAX_FAVICON_BYTES,
};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    path::PathBuf,
    sync::{mpsc, Arc, LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const DAY: u64 = 86400;
const RETRY: u64 = 300;
const MAX_STALE: u64 = 7 * DAY;
type Icon = Arc<Favicon>;
type IconSender = mpsc::Sender<Icon>;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl From<DecodedImage> for Favicon {
    fn from(image: DecodedImage) -> Self {
        Self {
            width: image.w,
            height: image.h,
            rgba: image.rgba,
        }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    origin: String,
    url: String,
}

struct Entry {
    icon: Option<Icon>,
    expires: u64,
    lifetime: u64,
    strict: bool,
    etag: Option<String>,
    modified: Option<String>,
}

impl Entry {
    fn missing() -> Self {
        Self {
            icon: None,
            expires: now() + RETRY,
            lifetime: RETRY,
            strict: true,
            etag: None,
            modified: None,
        }
    }
}

#[derive(Default)]
struct State {
    recent: VecDeque<(Key, Entry)>,
    // Late subscribers also get the stale preview while the request is pending.
    pending: HashMap<Key, (Option<Icon>, Vec<IconSender>)>,
}

#[derive(Default)]
struct Cache {
    dir: Option<PathBuf>,
    state: Mutex<State>,
}
static CACHE: LazyLock<Arc<Cache>> = LazyLock::new(|| {
    Arc::new(Cache {
        dir: net::favicon_cache_dir(),
        ..Cache::default()
    })
});

pub(crate) fn request(page: &str, url: String, font: Option<SystemFont>) -> mpsc::Receiver<Icon> {
    let (send, receive) = mpsc::channel();
    if url.starts_with("https://") || url.starts_with("http://") {
        // Do not store or send credentials embedded in an icon URL.
        if !wurl::Url::parse(&url).is_ok_and(|u| u.username().is_empty() && u.password().is_empty())
        {
            return receive;
        }
        let origin = wurl::Url::parse(page)
            .map(|p| p.origin())
            .unwrap_or_default();
        CACHE.subscribe(Key { origin, url }, send, font);
    } else {
        let observer = net::NetworkObserver::current();
        let _ = std::thread::Builder::new()
            .name("favicon".into())
            .spawn(move || {
                let _scope = observer.enter();
                if let Some(image) = fetch_favicon(&url, font.as_ref()) {
                    let _ = send.send(Arc::new(image.into()));
                }
            });
    }
    receive
}

impl Cache {
    fn subscribe(self: &Arc<Self>, key: Key, send: IconSender, font: Option<SystemFont>) {
        let mut state = self.state.lock().unwrap();
        if let Some((preview, waiters)) = state.pending.get_mut(&key) {
            if let Some(icon) = preview {
                let _ = send.send(icon.clone());
            }
            waiters.push(send);
            return;
        }
        let cached = match state
            .recent
            .iter()
            .position(|(k, _)| *k == key)
            .and_then(|i| state.recent.remove(i))
        {
            Some((k, entry)) if entry.expires > now() => {
                if let Some(icon) = &entry.icon {
                    let _ = send.send(icon.clone());
                }
                state.recent.push_back((k, entry));
                return;
            }
            stale => stale.map(|(_, entry)| entry),
        };
        state.pending.insert(key.clone(), (None, vec![send]));
        drop(state);
        let flight = Flight {
            cache: self.clone(),
            key,
        };
        let observer = net::NetworkObserver::current();
        let _ = std::thread::Builder::new()
            .name("favicon".into())
            .spawn(move || {
                let _scope = observer.enter();
                flight.run(cached, font.as_ref());
            });
    }
}

// Removing a failed task also disconnects subscribers on thread creation failure or panic.
struct Flight {
    cache: Arc<Cache>,
    key: Key,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.cache.state.lock().unwrap().pending.remove(&self.key);
    }
}

impl Flight {
    fn run(&self, cached: Option<Entry>, font: Option<&SystemFont>) {
        let old = cached.or_else(|| self.read()).filter(|e| e.icon.is_some());
        let fresh = old.as_ref().is_some_and(|e| e.expires > now());
        if let Some(entry) = &old {
            if fresh || (!entry.strict && now() < entry.expires.saturating_add(MAX_STALE)) {
                self.publish(entry);
            }
        }
        let result = if fresh {
            old.unwrap()
        } else {
            let response = net::fetch_icon(
                &self.key.url,
                MAX_FAVICON_BYTES,
                old.as_ref().and_then(|e| e.etag.as_deref()),
                old.as_ref().and_then(|e| e.modified.as_deref()),
            );
            let missing = response
                .as_ref()
                .is_some_and(|r| matches!(r.status, 404 | 410));
            let (entry, store) = self.refresh(response, old.as_ref(), font);
            if store && entry.icon.is_some() {
                self.write(&entry);
            } else if old.is_some() && (!store || missing) {
                if let Some(path) = self.path() {
                    let _ = fs::remove_file(path);
                }
            }
            self.publish(&entry);
            if !store {
                return;
            }
            entry
        };
        // A disabled cache still coalesces simultaneous requests.
        if self.cache.dir.is_none() || self.key.url.len() > 8192 {
            return;
        }
        let mut state = self.cache.state.lock().unwrap();
        if state.recent.len() >= 256 {
            state.recent.pop_front();
        }
        state.recent.push_back((self.key.clone(), result));
    }

    fn publish(&self, entry: &Entry) {
        let mut state = self.cache.state.lock().unwrap();
        let (preview, waiters) = state.pending.get_mut(&self.key).unwrap();
        if let Some(icon) = &entry.icon {
            if preview.as_ref().is_none_or(|p| !Arc::ptr_eq(p, icon)) {
                for sender in waiters {
                    let _ = sender.send(icon.clone());
                }
            }
        }
        *preview = entry.icon.clone();
    }

    fn refresh(
        &self,
        response: Option<net::Response>,
        old: Option<&Entry>,
        font: Option<&SystemFont>,
    ) -> (Entry, bool) {
        let Some(resp) = response else {
            return (Entry::missing(), true);
        };
        let header = |name: &str| {
            resp.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let directives = header("cache-control").unwrap_or("").to_ascii_lowercase();
        let has = |name| {
            directives
                .split(',')
                .any(|s| s.split('=').next().unwrap().trim() == name)
        };
        let store = !has("no-store")
            && header("vary").is_none_or(|v| {
                v.split(',').all(|s| {
                    matches!(
                        s.trim().to_ascii_lowercase().as_str(),
                        "accept-encoding" | "accept" | "accept-language"
                    )
                })
            });
        let prior =
            old.filter(|e| resp.status == 304 && (e.etag.is_some() || e.modified.is_some()));
        let icon = if let Some(e) = prior {
            e.icon.clone()
        } else if resp.status == 200 {
            decode_favicon(
                &self.key.url,
                resp.body,
                &resp.content_type.to_ascii_lowercase(),
                font,
            )
            .map(|i| Arc::new(i.into()))
        } else {
            None
        };
        let time = now();
        let date = header("date")
            .and_then(net::http_date_seconds)
            .unwrap_or(time);
        let age = header("age")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            .max(time.saturating_sub(date));
        let lifetime = if has("no-cache") {
            0
        } else {
            directives
                .split(',')
                .find_map(|s| {
                    let (name, value) = s.split_once('=')?;
                    (name.trim() == "max-age")
                        .then(|| value.trim().trim_matches('"').parse().unwrap_or(0))
                })
                .or_else(|| {
                    header("expires")
                        .map(|s| net::http_date_seconds(s).unwrap_or(0).saturating_sub(date))
                })
                .or_else(|| prior.map(|e| e.lifetime))
                .unwrap_or(DAY)
                .min(30 * DAY)
        };
        let Some(icon) = icon else {
            let mut miss = Entry::missing();
            miss.expires = miss.expires.min(time + lifetime.saturating_sub(age));
            let cacheable = store && miss.expires > time;
            return (miss, cacheable);
        };
        let strict = has("no-cache")
            || has("must-revalidate")
            || (directives.is_empty() && prior.is_some_and(|e| e.strict));
        let validator = |name, prev: Option<&String>| {
            if resp.final_url != self.key.url {
                return None;
            }
            header(name)
                .map(str::to_owned)
                .or_else(|| prev.cloned())
                .filter(|s| valid_header(s))
        };
        (
            Entry {
                icon: Some(icon),
                expires: time + lifetime.saturating_sub(age),
                lifetime,
                strict,
                etag: validator("etag", prior.and_then(|e| e.etag.as_ref())),
                modified: validator("last-modified", prior.and_then(|e| e.modified.as_ref())),
            },
            store,
        )
    }

    // Direct-mapped slots bound disk use without scanning a profile. Check the
    // full key on read, so a collision is only an eviction.
    fn path(&self) -> Option<PathBuf> {
        let mut hash = DefaultHasher::new();
        self.key.hash(&mut hash);
        Some(
            self.cache
                .dir
                .as_ref()?
                .join(format!("{:03x}", hash.finish() % 1024)),
        )
    }

    fn read(&self) -> Option<Entry> {
        let mut bytes = Vec::new();
        fs::File::open(self.path()?)
            .ok()?
            .take(16385)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 16384 {
            return None;
        }
        let end = bytes.iter().position(|b| *b == b'\n')?;
        let meta: serde_json::Value = serde_json::from_slice(&bytes[..end]).ok()?;
        if meta["origin"] != self.key.origin || meta["url"] != self.key.url {
            return None;
        }
        let size = |name: &str| {
            u32::try_from(meta[name].as_u64()?)
                .ok()
                .filter(|n| (1..=FAVICON_PX).contains(n))
        };
        let width = size("width")?;
        let height = size("height")?;
        let rgba = bytes.split_off(end + 1);
        if rgba.len() != (width * height * 4) as usize {
            return None;
        }
        let validator = |name: &str| {
            meta[name]
                .as_str()
                .filter(|v| valid_header(v))
                .map(str::to_owned)
        };
        Some(Entry {
            icon: Some(Arc::new(Favicon {
                width,
                height,
                rgba,
            })),
            expires: meta["expires"].as_u64()?.min(now() + 30 * DAY),
            lifetime: meta["lifetime"].as_u64()?,
            strict: meta["strict"].as_bool()?,
            etag: validator("etag"),
            modified: validator("modified"),
        })
    }

    fn write(&self, entry: &Entry) {
        let (Some(path), Some(icon)) = (self.path(), &entry.icon) else {
            return;
        };
        let meta = serde_json::json!({
            "origin": self.key.origin, "url": self.key.url,
            "width": icon.width, "height": icon.height, "expires": entry.expires,
            "lifetime": entry.lifetime, "strict": entry.strict,
            "etag": entry.etag, "modified": entry.modified,
        });
        let mut bytes = meta.to_string().into_bytes();
        bytes.push(b'\n');
        bytes.extend_from_slice(&icon.rgba);
        if bytes.len() > 16384 || fs::create_dir_all(path.parent().unwrap()).is_err() {
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}-{id}.tmp", std::process::id()));
        if fs::write(&tmp, bytes)
            .and_then(|_| fs::rename(&tmp, path))
            .is_err()
        {
            let _ = fs::remove_file(tmp);
        }
    }
}

fn valid_header(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.bytes().any(|b| b.is_ascii_control())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
        time::Duration,
    };

    const WAIT: Duration = Duration::from_secs(15);
    struct Site {
        key: Key,
        dir: PathBuf,
        requests: mpsc::Receiver<(String, TcpStream)>,
    }

    impl Site {
        fn new() -> Self {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = server.local_addr().unwrap();
            let origin = format!("http://{addr}");
            let key = Key {
                url: format!("{origin}/favicon.ico"),
                origin,
            };
            let dir =
                std::env::temp_dir().join(format!("icons-{}-{}", std::process::id(), addr.port()));
            let (tx, requests) = mpsc::channel();
            std::thread::spawn(move || {
                for socket in server.incoming().flatten() {
                    let headers = BufReader::new(&socket)
                        .lines()
                        .map_while(Result::ok)
                        .take_while(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if headers.is_empty() || tx.send((headers, socket)).is_err() {
                        break;
                    }
                }
            });
            Self { key, dir, requests }
        }
        fn cache(&self) -> Arc<Cache> {
            Arc::new(Cache {
                dir: Some(self.dir.clone()),
                ..Cache::default()
            })
        }
        fn load(&self, cache: &Arc<Cache>) -> mpsc::Receiver<Icon> {
            let (send, receive) = mpsc::channel();
            cache.subscribe(self.key.clone(), send, None);
            receive
        }
        fn respond(&self, status: &str, headers: &str, color: &str) -> String {
            let (request, mut socket) = self.requests.recv_timeout(WAIT).unwrap();
            let body = if color.is_empty() {
                String::new()
            } else {
                format!("<svg viewBox='0 0 1 1'><rect width='1' height='1' fill='{color}'/></svg>")
            };
            write!(socket,"HTTP/1.1 {status}\r\nContent-Type: image/svg+xml\r\n{headers}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            request.to_ascii_lowercase()
        }
    }
    impl Drop for Site {
        fn drop(&mut self) {
            let _ = TcpStream::connect(self.key.origin.trim_start_matches("http://"));
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn done(rx: &mpsc::Receiver<Icon>) {
        assert!(matches!(
            rx.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn favicon_shares_one_fetch_and_reopens_from_disk() {
        let site = Site::new();
        let cache = site.cache();
        let a = site.load(&cache);
        let b = site.load(&cache);
        site.respond("200 OK", "Cache-Control: max-age=3600", "red");
        let icon = a.recv_timeout(WAIT).unwrap();
        assert!(Arc::ptr_eq(&icon, &b.recv_timeout(WAIT).unwrap()));
        done(&a);
        assert!(Arc::ptr_eq(
            &icon,
            &site.load(&cache).recv_timeout(WAIT).unwrap()
        ));
        let reopened = site.load(&site.cache());
        assert_eq!(icon.rgba, reopened.recv_timeout(WAIT).unwrap().rgba);
        done(&reopened);
        assert!(site.requests.try_recv().is_err());
    }

    #[test]
    fn favicon_revalidates_stale_pixels_then_replaces_them() {
        let site = Site::new();
        let cache = site.cache();
        let first = site.load(&cache);
        site.respond("200 OK", "Cache-Control: max-age=0\r\nETag: \"red\"", "red");
        let red = first.recv_timeout(WAIT).unwrap();
        done(&first);
        let check = site.load(&cache);
        assert!(Arc::ptr_eq(&red, &check.recv_timeout(WAIT).unwrap()));
        let headers = site.respond("304 Not Modified", "Cache-Control: max-age=0", "");
        assert!(headers.contains("if-none-match: \"red\""));
        done(&check);
        let update = site.load(&site.cache());
        assert_eq!(red.rgba, update.recv_timeout(WAIT).unwrap().rgba);
        let headers = site.respond("200 OK", "Cache-Control: max-age=60", "blue");
        assert!(headers.contains("if-none-match: \"red\""));
        let blue = update.recv_timeout(WAIT).unwrap();
        assert_ne!(red.rgba, blue.rgba);
        done(&update);
        assert_eq!(
            blue.rgba,
            site.load(&site.cache()).recv_timeout(WAIT).unwrap().rgba
        );
    }

    #[test]
    fn favicon_no_cache_waits_for_last_modified_confirmation() {
        let site = Site::new();
        let cache = site.cache();
        let first = site.load(&cache);
        site.respond(
            "200 OK",
            "Cache-Control: no-cache\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT",
            "red",
        );
        let red = first.recv_timeout(WAIT).unwrap();
        done(&first);
        let check = site.load(&cache);
        let headers = site.respond("304 Not Modified", "Cache-Control: no-store", "");
        assert!(headers.contains("if-modified-since: wed, 21 oct 2015 07:28:00 gmt"));
        assert!(Arc::ptr_eq(&red, &check.recv_timeout(WAIT).unwrap()));
        done(&check);
        assert!(cache.state.lock().unwrap().recent.is_empty());
        assert_eq!(fs::read_dir(&site.dir).unwrap().count(), 0);
    }

    #[test]
    fn favicon_retries_misses_after_backoff_and_respects_no_store() {
        let site = Site::new();
        let cache = site.cache();
        let miss = site.load(&cache);
        site.respond("404 Not Found", "Cache-Control: max-age=3600", "");
        done(&miss);
        done(&site.load(&cache));
        cache.state.lock().unwrap().recent[0].1.expires = 0;
        let retry = site.load(&cache);
        site.respond("200 OK", "Cache-Control: no-store", "red");
        retry.recv_timeout(WAIT).unwrap();
        done(&retry);
        assert!(cache.state.lock().unwrap().recent.is_empty());
        assert!(!site.dir.exists());
    }
}
