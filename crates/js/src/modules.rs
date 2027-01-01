use crate::*;
use std::sync::{mpsc, Arc, Mutex};

type Preload = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
struct Downloads {
    requests: mpsc::Sender<String>,
    completed: mpsc::Receiver<(String, Option<String>)>,
}

enum Pending {
    Fetching { imported: bool },
    Ready(Option<String>),
}

/// A page shares a bounded worker pool across its module hints. Dropping the
/// registry disconnects the workers and discards any unstarted requests.
struct Preloads {
    fetch: Preload,
    static_dependencies: Option<fn(&str) -> Vec<String>>,
    active: Arc<()>,
    queue: std::cell::OnceCell<Downloads>,
    pending: RefCell<HashMap<String, Pending>>,
    recent: Cell<Option<std::time::Instant>>,
}

impl Preloads {
    fn start(&self) -> Downloads {
        let (requests, rx) = mpsc::channel::<String>();
        let (tx, completed) = mpsc::channel();
        let rx = Arc::new(Mutex::new(rx));
        // Keep unused hints from retaining a page full of large responses.
        let remaining = Arc::new(Mutex::new(64usize * 1024 * 1024));
        for _ in 0..8 {
            let fetch = self.fetch.clone();
            let send = tx.clone();
            let active = Arc::downgrade(&self.active);
            let remaining = remaining.clone();
            let rx = rx.clone();
            // A failed worker spawn simply leaves fewer consumers. If none
            // start, sends fail and imports use the ordinary fetcher.
            let _ = std::thread::Builder::new().spawn(move || loop {
                let job = rx.lock().unwrap().recv();
                let Ok(url) = job else {
                    break;
                };
                if active.strong_count() == 0 || *remaining.lock().unwrap() == 0 {
                    break;
                }
                let source = fetch(&url).filter(|s| {
                    let mut bytes = remaining.lock().unwrap();
                    if *bytes < s.len() {
                        return false;
                    }
                    *bytes -= s.len();
                    true
                });
                let _ = send.send((url, source));
            });
        }
        Downloads {
            requests,
            completed,
        }
    }
}

pub(crate) fn loading_modules(ctx: &mut Ctx, idle_budget: std::time::Duration) -> bool {
    ctx.realm_resource_for_host::<ModuleRegistry>(&ctx.global_this())
        .and_then(|r| r.preloads.as_ref()?.recent.get())
        .is_some_and(|at| at.elapsed() < idle_budget)
}

pub(crate) fn preload_inserted(ctx: &mut Ctx, doc: &dom::Document, id: dom::NodeId) {
    if let Some(registry) = ctx.realm_resource_for_host::<ModuleRegistry>(&ctx.global_this()) {
        registry.preload(doc, id);
    }
}

/// Bound on distinct fetched modules, shared by static and dynamic imports.
pub(crate) const MODULE_CAP: usize = 800;

/// Prefetched source text and the page's resolver for imports discovered by Lumen.
pub struct ModuleSources {
    pub sources: HashMap<String, String>,
    pub preload: Option<Preload>,
    pub static_dependencies: Option<fn(&str) -> Vec<String>>,
    pub resolve_import: Option<ImportResolver>,
}

type ImportResolver = Box<dyn Fn(&str, &str) -> Option<String> + Send>;

impl From<HashMap<String, String>> for ModuleSources {
    fn from(sources: HashMap<String, String>) -> Self {
        Self {
            sources,
            preload: None,
            static_dependencies: None,
            resolve_import: None,
        }
    }
}

/// URL source cache; Lumen owns parsing, module identities, linking and evaluation.
pub(crate) struct ModuleRegistry {
    sources: RefCell<HashMap<String, String>>,
    resolve_import: Option<ImportResolver>,
    fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>>,
    base_url: String,
    origin: String,
    preloads: Option<Preloads>,
}

impl ModuleRegistry {
    fn resolve_specifier(specifier: &str, base: &str) -> String {
        wurl::resolve(specifier, base).unwrap_or_else(|| specifier.to_string())
    }

    fn preload(&self, doc: &dom::Document, id: dom::NodeId) {
        let Some(p) = &self.preloads else { return };
        let dom::NodeData::Element(el) = &doc.get(id).data else {
            return;
        };
        if el.tag != "link"
            || !el.attrs.get("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace()
                    .any(|r| r.eq_ignore_ascii_case("modulepreload"))
            })
            || el.attrs.contains_key("integrity")
            || el
                .attrs
                .get("as")
                .is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("script"))
        {
            return;
        }
        let Some(url) = el
            .attrs
            .get("href")
            .filter(|s| !s.trim().is_empty())
            .and_then(|href| wurl::resolve(href, &self.base_url))
        else {
            return;
        };
        let mut root = id;
        while let Some(parent) = doc.get(root).parent {
            root = parent;
        }
        if root != doc.root() {
            return;
        }
        self.queue(p, url, false);
    }

    fn queue(&self, p: &Preloads, url: String, imported: bool) {
        let mut pending = p.pending.borrow_mut();
        if let Some(state) = pending.get_mut(&url) {
            if let Pending::Fetching { imported: demanded } = state {
                *demanded |= imported;
            }
            return;
        }
        if pending.len() + self.sources.borrow().len() >= MODULE_CAP
            || self.sources.borrow().contains_key(&url)
            || !url.starts_with("https://") && !url.starts_with("http://")
            || !wurl::Url::parse(&url).is_ok_and(|u| u.origin() == self.origin)
        {
            return;
        }
        if p.queue
            .get_or_init(|| p.start())
            .requests
            .send(url.clone())
            .is_ok()
        {
            pending.insert(url, Pending::Fetching { imported });
            p.recent.set(Some(std::time::Instant::now()));
        }
    }

    fn source_for(&self, url: &str) -> Option<String> {
        if let Some(source) = self.sources.borrow().get(url) {
            return Some(source.clone());
        }
        if self.sources.borrow().len() >= MODULE_CAP {
            return None;
        }
        let prefetched = self.preloads.as_ref().and_then(|p| {
            if let Pending::Ready(source) = p.pending.borrow_mut().get_mut(url)? {
                return source.take();
            }
            // An earlier import can be waiting on a slow response. Discover
            // static children of other demanded imports as they arrive, without
            // linking or evaluating them. Leave unused preload hints passive.
            let completed = &p.queue.get()?.completed;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            let source = loop {
                let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
                let (key, result) = completed.recv_timeout(remaining).ok()?;
                if key == url {
                    break result;
                }
                let Some(other) = p.pending.borrow_mut().remove(&key) else {
                    continue;
                };
                if matches!(other, Pending::Fetching { imported: true }) {
                    if let Some(text) = result {
                        self.record_source(&key, &text);
                        continue;
                    }
                }
                p.pending.borrow_mut().insert(key, Pending::Ready(result));
            };
            p.recent.set(Some(std::time::Instant::now()));
            source
        });
        if let Some(pool) = &self.preloads {
            pool.pending.borrow_mut().remove(url);
        }
        let source = prefetched.or_else(|| (self.fetcher)(url).map(|r| r.0))?;
        self.record_source(url, &source);
        Some(source)
    }

    fn record_source(&self, url: &str, source: &str) {
        self.sources
            .borrow_mut()
            .insert(url.to_owned(), source.to_owned());
        // Lumen asks for dependencies synchronously while linking. Start
        // sibling downloads before returning the parent, leaving evaluation
        // and any missed or failed fetches to the normal loader.
        if let Some(pool) = &self.preloads {
            if let Some(scan) = pool.static_dependencies {
                for name in scan(source) {
                    if let Some(child) = self.resolve(&name, url) {
                        self.queue(pool, child, false);
                    }
                }
            }
        }
    }

    fn resolve(&self, specifier: &str, referrer: &str) -> Option<String> {
        let base = if referrer.is_empty() {
            &self.base_url
        } else {
            referrer
        };
        match &self.resolve_import {
            Some(resolve) => resolve(specifier, base),
            None => Some(Self::resolve_specifier(specifier, base)),
        }
    }

    fn load(&self, specifier: &str, referrer: &str) -> Option<(String, String)> {
        let key = self.resolve(specifier, referrer)?;
        self.source_for(&key).map(|source| (key, source))
    }
}

/// Lumen captures the original module URL for each native resolver. Use the
/// same conversions as new URL(specifier, base) without consulting page globals.
pub(crate) fn resolve_meta(ctx: &mut Ctx, base: &str, args: &[Value]) -> Result<Value, Value> {
    let input = args.first().cloned().unwrap_or(Value::Undefined);
    let url = url::parse(ctx, &[input, Value::str(base)], false)?
        .ok_or_else(|| ctx.make_error("TypeError", "Invalid URL"))?;
    Ok(js_str(ctx, &url.href()))
}

/// Start same-origin imports when import() is called, before waiting for
/// their bodies. Sibling calls in one turn can then use the existing module
/// pool concurrently. Link and evaluate only on the owning realm's thread.
fn install_import_jobs(ctx: &mut Ctx, registry: &Rc<ModuleRegistry>) -> Result<(), Value> {
    // Capture the pristine scheduling primitives before running page scripts.
    let global = ctx.global_this();
    let promise = ctx.member_get(&global, "Promise")?;
    let resolve = ctx.member_get(&promise, "resolve")?;
    let ready = ctx.invoke(resolve, promise, &[])?;
    let then = ctx.member_get(&ready, "then")?;
    ctx.set_realm_value_for_host(&global, "modules.ready", ready);
    ctx.set_realm_value_for_host(&global, "modules.then", then);
    let registry = Rc::downgrade(registry);
    let hook = ctx.new_native_fn(
        "",
        3,
        Rc::new(move |ctx, _, args| {
            let [Value::Str(spec), Value::Str(parent), attrs, ..] = args else {
                return Err(ctx.make_error("TypeError", "Invalid import"));
            };
            let kind = match ctx.member_get(attrs, "type")? {
                Value::Str(s) => Some(s.to_string()),
                _ => None,
            };
            let registry = registry.upgrade();
            let url = registry
                .as_ref()
                .and_then(|r| r.resolve(spec.as_str(), parent.as_str()));
            let spec = spec.to_string();
            let parent = parent.to_string();
            let finish = move |ctx: &mut Ctx| {
                let kind = kind.as_deref();
                let (url, source) = ctx.fetch_typed_import_source(&spec, &parent, kind)?;
                Ok(ctx.import_typed_source(url, source, kind))
            };
            let global = ctx.global_this();
            let Some((ready, then)) = ctx
                .realm_value_for_host(&global, "modules.ready")
                .zip(ctx.realm_value_for_host(&global, "modules.then"))
            else {
                return finish(ctx);
            };
            let (Some(registry), Some(url)) = (registry, url) else {
                return finish(ctx);
            };
            let Some(pool) = &registry.preloads else {
                return finish(ctx);
            };
            registry.queue(pool, url.clone(), true);
            if !pool.pending.borrow().contains_key(&url) {
                return finish(ctx);
            }
            let job = ctx.new_native_fn("", 0, Rc::new(move |ctx, _, _| finish(ctx)));
            ctx.invoke(then, ready, &[job])
        }),
    );
    ctx.set_dynamic_import_hook(hook);
    Ok(())
}

/// Install one loader for static dependencies and later dynamic imports.
pub(crate) fn install_module_loader(
    engine: &mut Engine,
    modules: ModuleSources,
    fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>>,
    base_url: &str,
    page_url: &str,
    doc: &dom::Document,
) -> Rc<ModuleRegistry> {
    let read_blob = crate::worker::module_blob_reader(engine.ctx());
    let origin = wurl::Url::parse(page_url)
        .map(|u| u.origin())
        .unwrap_or_default();
    let blob_origin = origin.clone();
    let fetcher = Rc::new(move |url: &str| {
        if url.starts_with("blob:") {
            return read_blob(&blob_origin, url).map(|source| (source, "text/javascript".into()));
        }
        fetcher(url)
    });
    let registry = Rc::new(ModuleRegistry {
        origin,
        preloads: modules.preload.map(|fetch| Preloads {
            fetch,
            static_dependencies: modules.static_dependencies,
            active: Default::default(),
            queue: Default::default(),
            pending: Default::default(),
            recent: Default::default(),
        }),
        sources: RefCell::new(modules.sources),
        resolve_import: modules.resolve_import,
        fetcher,
        base_url: base_url.to_string(),
    });
    let mut links = Vec::new();
    collect_by_tag(doc, doc.root(), "link", &mut links);
    for id in links {
        registry.preload(doc, id);
    }
    let ctx = engine.ctx();
    if registry.preloads.is_some() {
        let _ = install_import_jobs(ctx, &registry);
    }
    ctx.set_realm_resource_for_host(&ctx.global_this(), registry.clone());
    let loader = registry.clone();
    engine.set_import_base(base_url);
    engine.set_module_loader(move |specifier, referrer| loader.load(specifier, referrer));
    registry
}

/// Evaluate one entry with Lumen's native module implementation, including top-level await.
pub(crate) fn run_one_entry(
    engine: &mut Engine,
    registry: &Rc<ModuleRegistry>,
    entry: &str,
) -> EvalOutput {
    let state = host_state(engine.ctx());
    state.console.borrow_mut().clear();
    let error = match registry.source_for(entry) {
        None => Some(format!("entry module not found: {entry}")),
        Some(source) => {
            let loader = registry.clone();
            match engine.eval_module(&source, entry, move |specifier, referrer| {
                loader.load(specifier, referrer)
            }) {
                Ok(lumen::Completion::Value(_)) => None,
                Ok(lumen::Completion::Throw { name, message }) => Some(if name.is_empty() {
                    message
                } else {
                    format!("{name}: {message}")
                }),
                Err(error) => Some(format!(
                    "SyntaxError: {} (line {})",
                    error.message, error.line
                )),
            }
        }
    };
    let console = std::mem::take(&mut *state.console.borrow_mut());
    EvalOutput {
        value: None,
        console,
        error,
    }
}

/// Run a page's module graph in the same browser environment used by persistent sessions.
pub fn run_modules(
    doc: dom::Document,
    url: &str,
    entries: Vec<String>,
    modules: impl Into<ModuleSources>,
    fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send>,
    request_fetcher: crate::RequestFetcher,
    cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
    cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
) -> (dom::Document, Vec<EvalOutput>) {
    let (session, snapshot, outputs) = Session::new(
        doc,
        Vec::new(),
        entries,
        modules,
        url,
        fetcher,
        request_fetcher,
        Arc::new(|_, _, _, _| Err("no WebSocket connector".to_string())),
        cookie_getter,
        cookie_setter,
        None,
    );
    drop(session);
    (snapshot, outputs)
}

#[cfg(test)]
mod tests {
    fn module_source(name: &str) -> Option<(String, String)> {
        let source = match name {
            // b completes registration through the cycle before a's other branch fails.
            "a" => "import 'b'; import 'tail'; globalThis.executed = true;",
            "b" => "import 'a'; export const b = 1;",
            "tail" => "import 'missing';",
            "second" => "import 'b';",
            _ => return None,
        };
        Some((name.into(), source.into()))
    }

    fn assert_missing_module(completion: lumen::Completion) {
        match completion {
            lumen::Completion::Throw { name, message } => {
                assert_eq!(name, "TypeError");
                assert!(message.contains("missing"), "{message}");
            }
            lumen::Completion::Value(value) => panic!("expected failed import, got value {value}"),
        }
    }

    #[test]
    fn failed_module_graph_cannot_poison_later_static_or_dynamic_imports() {
        let mut engine = lumen::Engine::new();
        for name in ["a", "second", "b", "a", "second"] {
            let source = module_source(name).unwrap().1;
            assert_missing_module(
                engine
                    .eval_module(&source, name, |name, _| module_source(name))
                    .unwrap(),
            );
        }
        engine.eval("var result = 'pending'; import('b').then(() => result = 'resolved', error => result = error.name);", false).unwrap();
        assert!(
            matches!(engine.eval("result", false).unwrap(), lumen::Completion::Value(value) if value == "TypeError")
        );
        assert!(
            matches!(engine.eval("typeof executed", false).unwrap(), lumen::Completion::Value(value) if value == "undefined")
        );
        assert!(matches!(
            engine
                .eval_module("globalThis.recovered = 42;", "valid", |_, _| None)
                .unwrap(),
            lumen::Completion::Value(_)
        ));
        assert!(
            matches!(engine.eval("recovered", false).unwrap(), lumen::Completion::Value(value) if value == "42")
        );
    }

    #[test]
    fn failed_link_in_cycle_stays_failed_when_imported_through_another_member() {
        fn source(name: &str) -> Option<(String, String)> {
            Some((
                name.into(),
                match name {
                    "a" => "import 'b'; export { absent } from 'b'; globalThis.executed = true;",
                    "b" => "import 'a'; export const present = 1;",
                    _ => return None,
                }
                .into(),
            ))
        }
        let mut engine = lumen::Engine::new();
        for name in ["a", "b", "a", "b"] {
            let result = engine
                .eval_module(&source(name).unwrap().1, name, |name, _| source(name))
                .unwrap();
            assert!(
                matches!(result, lumen::Completion::Throw { name, .. } if name == "SyntaxError")
            );
        }
        assert!(
            matches!(engine.eval("typeof executed", false).unwrap(), lumen::Completion::Value(value) if value == "undefined")
        );
    }
}
