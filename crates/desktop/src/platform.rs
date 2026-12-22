//! Resources supplied by the desktop shell rather than discovered by the shared engine.

/// A known default page font, available independently of the operating system's font paths.
/// Its SIL Open Font License is distributed beside the source asset.
pub fn bundled_font() -> &'static [u8] {
    include_bytes!("../assets/Inter-Regular.ttf")
}

fn extension_profile() -> Option<std::path::PathBuf> {
    use std::{env, path::PathBuf};
    let base = if cfg!(target_os = "windows") {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support"))
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
    };
    base.filter(|p| p.is_absolute())
        .map(|p| p.join("lucid-browser/extensions"))
}

fn store_id(input: &str) -> Option<&str> {
    let id = if let Some(path) = input.strip_prefix("https://chromewebstore.google.com/detail/") {
        path.split(['?', '#'])
            .next()?
            .trim_end_matches('/')
            .rsplit('/')
            .next()?
    } else {
        input
    };
    (id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))).then_some(id)
}

fn process_extensions(
    args: &[String],
    profile: Option<&std::path::Path>,
) -> Vec<engine::Extension> {
    if args.iter().any(|arg| arg == "--disable-extensions") {
        return Vec::new();
    }
    let mut loaded = Vec::new();
    let mut local = Vec::new();
    let mut requests = std::collections::BTreeMap::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        if flag == "--url" && value.is_none() {
            args.next();
            continue;
        }

        if !matches!(
            flag,
            "--native-host" | "--load-extension" | "--install-extension" | "--uninstall-extension"
        ) {
            continue;
        }
        let Some(value) = value
            .or_else(|| args.next().map(String::as_str))
            .filter(|v| !v.is_empty())
        else {
            eprintln!("{flag} needs a value");
            continue;
        };
        if flag == "--native-host" {
            if let Err(error) = crate::native::register(std::path::Path::new(value)) {
                eprintln!("Native host registration failed — {error}")
            }
            continue;
        }
        if flag == "--load-extension" {
            local.push(value);
            continue;
        }
        let (Some(id), Some(profile)) = (store_id(value), profile) else {
            eprintln!(
                "{flag} requires a Chrome Web Store ID or listing URL and a writable profile"
            );
            continue;
        };
        if flag == "--uninstall-extension" {
            match engine::StoreOffer::uninstall(id, profile) {
                Err(e) => eprintln!("Could not uninstall {id}: {e}"),
                Ok(Some(url)) => {
                    if let Some((sender, wake)) = STORE.get() {
                        let _ = sender.send(StoreEvent::Uninstalled(url));
                        wake();
                    }
                }
                Ok(None) => {}
            }
            requests.remove(id);
        } else {
            requests.insert(id.to_string(), true);
        }
    }
    if let Some(profile) = profile {
        if let Ok(dir) = std::fs::read_dir(profile.join("packages")) {
            let mut files = dir.flatten().map(|e| e.path()).collect::<Vec<_>>();
            files.sort();
            for path in files {
                if path.extension().is_none_or(|s| s != "crx") {
                    continue;
                }
                let Some(id) = path.file_stem().and_then(|s| s.to_str()).and_then(store_id) else {
                    continue;
                };
                let stamp = path.with_extension("checked");
                if stamp
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_none_or(|age| age.as_secs() >= 86400)
                {
                    requests.entry(id.to_owned()).or_insert(false);
                }
                match engine::Extension::load_installed(&path, id, profile) {
                    Ok(e) => loaded.push(e),
                    Err(error) => eprintln!("Could not load installed extension {id}: {error}"),
                }
            }
        }
    }
    for path in local {
        match engine::Extension::load_with_profile(std::path::Path::new(path), profile) {
            Ok(extension) if !loaded.iter().any(|e| e.id() == extension.id()) => {
                loaded.push(extension)
            }
            Ok(_) => eprintln!("Duplicate extension {path}"),
            Err(error) => eprintln!("Could not load extension {path}: {error}"),
        }
    }
    if let (Some(profile), Some((sender, wake))) = (profile, STORE.get()) {
        let profile = profile.to_owned();
        std::thread::spawn(move || {
            let notify = |event| {
                let sent = sender.send(event).is_ok();
                wake();
                sent
            };
            for (id, explicit) in requests {
                let result = engine::StoreOffer::download(&id, &profile);
                if result.is_ok() {
                    let _ =
                        std::fs::write(profile.join("packages").join(format!("{id}.checked")), []);
                }
                match result {
                    Ok(Some(offer)) => {
                        let (reply, answer) = std::sync::mpsc::channel();
                        if !notify(StoreEvent::Review(Review::new(offer.details(), reply))) {
                            break;
                        }
                        match answer.recv() {
                            Ok(true) => match offer.approve() {
                                Ok(Some(extension)) => {
                                    notify(StoreEvent::Enabled(extension));
                                }
                                Ok(None) => {
                                    notify(StoreEvent::Status(
                                        "Extension updated. Restart to activate it.".into(),
                                    ));
                                }
                                Err(error) => {
                                    notify(StoreEvent::Status(error));
                                }
                            },
                            Ok(false) => continue,
                            Err(_) => break,
                        }
                    }
                    Ok(None) if explicit => {
                        notify(StoreEvent::Status(
                            "Extension is already up to date.".into(),
                        ));
                    }
                    Err(error) if explicit => {
                        notify(StoreEvent::Status(format!(
                            "Could not install {id} — {error}"
                        )));
                    }
                    Err(error) => eprintln!("Could not check {id} for updates — {error}"),
                    Ok(None) => {}
                }
            }
        });
    }
    loaded
}

pub struct Review {
    pub choices: Vec<&'static str>,
    pub cancelled: Option<Box<dyn Fn() -> bool + Send>>,
    pub lines: Vec<String>,
    pub page: usize,
    reply: Box<dyn FnOnce(bool, Option<engine::DesktopSource>) + Send>,
    pub install: bool,
}
impl Review {
    pub fn new(details: &[String], reply: std::sync::mpsc::Sender<bool>) -> Self {
        Self::build(
            details,
            true,
            Box::new(move |allow, _| {
                let _ = reply.send(allow);
            }),
        )
    }
    pub fn access(request: engine::TabRequest) -> Self {
        let engine::TabOperation::Permission(details) = &request.operation else {
            unreachable!()
        };
        let cancelled = request.cancellation_check();
        let choices = request.share_choices();
        let mut review = Self::build(
            &details.clone(),
            false,
            Box::new(move |allow, source| request.decide_media(allow, source)),
        );
        review.cancelled = cancelled;
        review.choices = choices;
        review
    }
    fn build(
        details: &[String],
        install: bool,
        reply: Box<dyn FnOnce(bool, Option<engine::DesktopSource>) + Send>,
    ) -> Self {
        let lines = details
            .iter()
            .flat_map(|detail| {
                let safe = detail
                    .chars()
                    .flat_map(char::escape_debug)
                    .collect::<Vec<_>>();
                safe.chunks(46)
                    .map(|c| c.iter().collect())
                    .collect::<Vec<String>>()
            })
            .collect();
        Self {
            cancelled: None,
            choices: vec![],
            lines,
            page: 0,
            install,
            reply,
        }
    }
    pub fn respond(self, allow: bool) {
        (self.reply)(allow, None);
    }
    pub fn share(self, source: Option<engine::DesktopSource>) {
        (self.reply)(source.is_some(), source);
    }
}
pub enum StoreEvent {
    Review(Review),
    Enabled(engine::Extension),
    Uninstalled(String),
    Status(String),
}
static STORE: std::sync::OnceLock<(std::sync::mpsc::Sender<StoreEvent>, rune::Waker)> =
    std::sync::OnceLock::new();
pub fn store_events(wake: rune::Waker) -> std::sync::mpsc::Receiver<StoreEvent> {
    let (send, recv) = std::sync::mpsc::channel();
    if !cfg!(test) {
        let _ = STORE.set((send, wake));
    }
    recv
}

/// Initialize once, on the first tab worker. Only explicit process flags
/// install packages. Visiting a store listing in a page cannot do so.
pub fn loaded_extensions() -> &'static [engine::Extension] {
    EXTENSIONS.get().map_or(&[], Vec::as_slice)
}
static EXTENSIONS: std::sync::OnceLock<Vec<engine::Extension>> = std::sync::OnceLock::new();
pub fn extensions() -> &'static [engine::Extension] {
    if cfg!(test) {
        return &[];
    }

    EXTENSIONS
        .get_or_init(|| process_extensions(rune::extra_args(), extension_profile().as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn store_arguments_require_an_explicit_install_flag() {
        let id = "abcdefghijklmnopabcdefghijklmnop";
        assert_eq!(
            store_id(&format!(
                "https://chromewebstore.google.com/detail/demo/{id}?hl=en"
            )),
            Some(id)
        );
        assert_eq!(store_id(&format!("https://example.com/{id}")), None);
        assert!(store_id("../directory").is_none());
        assert!(
            process_extensions(&["--url".into(), format!("--install-extension={id}")], None)
                .is_empty()
        );
        assert!(process_extensions(
            &["--load-extension=.".into(), "--disable-extensions".into()],
            None
        )
        .is_empty());
    }

    #[test]
    fn bundled_font_is_accepted_and_invalid_replacement_preserves_rendering() {
        let mut engine = engine::Engine::new();
        assert!(engine.set_font_data(bundled_font().to_vec()));
        engine.set_viewport(320, 200, 1.0);
        assert_eq!(engine.load_url("about:blank"), 0);
        let blank = engine.render().pixels.clone();
        engine.console_eval("document.body.textContent = 'Portable browser text';");
        let before = engine.render().pixels.clone();
        assert_ne!(before, blank, "the bundled font paints page text");
        assert!(!engine.set_font_data(vec![0, 1, 2, 3]));
        assert_eq!(engine.render().pixels, before);
        assert!(engine.set_font_data(bundled_font().to_vec()));
        assert!(
            engine.framebuffer().is_none(),
            "valid replacement invalidates pixels"
        );
        assert_eq!(engine.render().pixels, before);
    }
}
