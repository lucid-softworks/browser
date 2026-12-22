//! Chrome packages, per-extension background sessions and tab bindings.
pub(crate) mod archive;
mod language;
pub(crate) mod network;
mod package;
mod runtime;
mod store;
use js::{ContentScript, RunAt};
pub use runtime::{
    register_native_host, register_system_metrics, Appearance, CaptureFrame, DesktopSource,
    KeywordInput, MenuItem, NativePort, Notice, SystemMetric, TabOperation, TabRequest,
};
use runtime::{Broker, Role};
use serde::Deserialize;
#[cfg(test)]
use std::fs;
use std::{path::Path, sync::Arc};
pub use store::StoreOffer;

#[derive(Clone)]
pub struct Extension {
    rules: Arc<[Rule]>,
    network: Arc<[network::Rule]>,
    broker: Arc<Broker>,
    _background: Option<Arc<js::Session>>,
    _owner: Arc<()>,
    action: bool,
    popup: Option<Arc<Popup>>,
}

struct Rule {
    user_world: Option<String>,
    matches: Vec<Pattern>,
    exclude: Vec<Pattern>,
    include_globs: Vec<String>,
    exclude_globs: Vec<String>,
    css: Vec<String>,
    js: Vec<Arc<str>>,
    main: bool,
    all_frames: bool,
    match_about_blank: bool,
    match_origin_as_fallback: bool,
    at: RunAt,
}

#[derive(Deserialize)]
struct Manifest {
    manifest_version: u32,
    name: String,
    version: String,
    #[serde(default)]
    content_scripts: Vec<Declaration>,
    #[serde(default)]
    web_accessible_resources: Vec<serde_json::Value>,
    background: Option<Background>,
    devtools_page: Option<String>,
    side_panel: Option<SidePanel>,
    options_page: Option<String>,
    options_ui: Option<OptionsUi>,
    declarative_net_request: Option<network::Rulesets>,
    #[serde(alias = "browser_action")]
    action: Option<Action>,
}
#[derive(Deserialize)]
struct OptionsUi {
    page: String,
}
#[derive(Deserialize)]
struct SidePanel {
    default_path: String,
}
#[derive(Deserialize)]
struct Action {
    default_popup: Option<String>,
}
#[derive(Deserialize)]
struct Background {
    page: Option<String>,
    service_worker: Option<String>,
    #[serde(default)]
    scripts: Vec<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Declaration {
    matches: Vec<String>,
    #[serde(default, alias = "allFrames")]
    all_frames: bool,
    #[serde(default, alias = "matchAboutBlank")]
    match_about_blank: bool,
    #[serde(default, alias = "matchOriginAsFallback")]
    match_origin_as_fallback: bool,
    #[serde(default, alias = "excludeMatches")]
    exclude_matches: Vec<String>,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    js: Vec<String>,
    #[serde(default, alias = "runAt")]
    run_at: Option<String>,
    #[serde(default)]
    world: Option<String>,
    #[serde(default, alias = "includeGlobs")]
    include_globs: Vec<String>,
    #[serde(default, alias = "excludeGlobs")]
    exclude_globs: Vec<String>,
}

fn compile_scripts(
    declarations: Vec<Declaration>,
    read: &mut impl FnMut(&str) -> Result<String, String>,
) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for d in declarations {
        if d.matches.is_empty() || (d.js.is_empty() && d.css.is_empty()) {
            return Err("content_scripts requires matches and js or css".into());
        }
        if d.match_origin_as_fallback
            && d.matches.iter().any(|pattern| {
                pattern != "<all_urls>"
                    && !pattern
                        .split_once("://")
                        .and_then(|(_, rest)| rest.split_once('/'))
                        .is_some_and(|(_, path)| path == "*")
            })
        {
            return Err("Origin fallback requires a wildcard path".into());
        }
        rules.push(Rule {
            user_world: None,
            match_about_blank: d.match_about_blank,
            match_origin_as_fallback: d.match_origin_as_fallback,
            include_globs: d.include_globs,
            exclude_globs: d.exclude_globs,
            all_frames: d.all_frames,
            matches: d
                .matches
                .iter()
                .map(|s| Pattern::parse(s))
                .collect::<Result<_, _>>()?,
            exclude: d
                .exclude_matches
                .iter()
                .map(|s| Pattern::parse(s))
                .collect::<Result<_, _>>()?,
            main: match d.world.as_deref().unwrap_or("ISOLATED") {
                "MAIN" => true,
                "ISOLATED" => false,
                _ => return Err("invalid content script world".into()),
            },
            at: match d.run_at.as_deref().unwrap_or("document_idle") {
                "document_start" => RunAt::Start,
                "document_end" => RunAt::End,
                "document_idle" => RunAt::Idle,
                _ => return Err("invalid run_at".into()),
            },
            css: d.css.iter().map(|s| read(s)).collect::<Result<_, _>>()?,
            js: d
                .js
                .iter()
                .map(|s| read(s).map(Arc::from))
                .collect::<Result<_, _>>()?,
        });
    }
    Ok(rules)
}

impl Extension {
    pub fn load_installed(path: &Path, id: &str, profile: &Path) -> Result<Self, String> {
        let package = package::Package::open(path)?;
        if package.id != id || !package.signed {
            return Err("CRX developer signature does not match the requested extension ID".into());
        }
        Self::from_package(package, Some(profile), true)
    }

    /// Load a trusted unpacked, ZIP or CRX3 extension with in-memory storage.
    pub fn load(root: &Path) -> Result<Self, String> {
        Self::load_with_profile(root, None)
    }

    pub fn load_with_profile(root: &Path, profile: Option<&Path>) -> Result<Self, String> {
        let package = package::Package::open(root)?;
        Self::from_package(package, profile, true)
    }
    fn from_package(
        package: package::Package,
        profile: Option<&Path>,
        start: bool,
    ) -> Result<Self, String> {
        let mut remaining = 32 * 1024 * 1024;
        let mut read =
            |name: &str| package.text(name.strip_prefix('/').unwrap_or(name), &mut remaining);
        let raw = read("manifest.json")?;
        let raw = raw.trim_start_matches('\u{feff}');
        let manifest: Manifest =
            serde_json::from_str(raw).map_err(|e| format!("manifest.json: {e}"))?;
        if !matches!(manifest.manifest_version, 2 | 3)
            || manifest.name.trim().is_empty()
            || manifest.version.is_empty()
            || (manifest.content_scripts.is_empty()
                && manifest.web_accessible_resources.is_empty()
                && manifest.background.is_none()
                && manifest.devtools_page.is_none()
                && manifest.side_panel.is_none()
                && manifest.options_page.is_none()
                && manifest.options_ui.is_none()
                && manifest.action.is_none()
                && manifest.declarative_net_request.is_none())
        {
            return Err(
                "expected a named, versioned MV2 or MV3 extension with a supported entry point or web-accessible resources".into(),
            );
        }
        let rules = compile_scripts(manifest.content_scripts, &mut read)?;

        let popup = manifest
            .action
            .as_ref()
            .and_then(|a| a.default_popup.as_deref())
            .filter(|p| !p.is_empty())
            .map(|path| Popup::load(path, &mut read).map(Arc::new))
            .transpose()?;
        let background = if let Some(bg) = manifest.background {
            if let Some(page) = bg.page {
                if manifest.manifest_version != 2
                    || bg.service_worker.is_some()
                    || !bg.scripts.is_empty()
                {
                    return Err("Expected an MV2 background page without separate scripts".into());
                }
                Some(Popup::load(&page, &mut read)?)
            } else {
                let module = bg.kind.as_deref() == Some("module");
                let mut scripts = Vec::new();
                for path in bg.scripts.into_iter().chain(bg.service_worker) {
                    scripts.push(ExtensionScript {
                        node: None,
                        source: read(&path)?,
                        path,
                        module,
                    });
                }
                let path = scripts
                    .first()
                    .ok_or("Missing background entry point")?
                    .path
                    .clone();
                Some(Popup {
                    path,
                    doc: html::parse("<html></html>"),
                    scripts,
                })
            }
        } else {
            None
        };
        let options = manifest
            .options_ui
            .map(|o| o.page)
            .or(manifest.options_page);
        if let Some(path) = &options {
            Popup::load(path, &mut read)?;
        }
        let owner = Arc::new(());
        let broker = Broker::new(
            package,
            serde_json::from_str(raw).map_err(|e| e.to_string())?,
            profile,
            Arc::downgrade(&owner),
        )?;
        if let Some(side) = &manifest.side_panel {
            if !broker.has("sidePanel") {
                return Err("Side panel requires sidePanel permission".into());
            }
            broker.read_popup(&side.default_path)?;
            if manifest.action.is_none() {
                broker.enable_panel_action();
            }
        }
        let network = if let Some(sets) = manifest.declarative_net_request {
            let (enabled, disabled) = broker.enabled_rules(&sets)?;
            sets.load(&enabled, &disabled, &mut |path| {
                broker.package.text(path, &mut remaining)
            })?
        } else {
            Arc::from([])
        };
        if !network.is_empty() && !broker.has_network_rules() {
            return Err("Network rules require declarativeNetRequest permission".into());
        }
        broker.changes.write().unwrap().packaged = Some(network.clone());
        let service = if let Some(page) = background.filter(|_| start) {
            let host = js::HostContext::default();
            let _guard = host.enter();
            let url = format!(
                "chrome-extension://{}/{}",
                broker.package.id,
                page.path.trim_start_matches('/')
            );
            let (session, _, outputs) = extension_session(
                page.doc,
                page.scripts,
                &url,
                broker.clone(),
                Role::Background,
            );
            if let Some(err) = outputs.into_iter().find_map(|o| o.error) {
                return Err(format!("Background script: {err}"));
            }
            broker.startup()?;
            session.tick();
            Some(Arc::new(session))
        } else {
            None
        };
        if start {
            broker.register_receiver();
        }
        Ok(Self {
            rules: rules.into(),
            network,
            broker,
            _background: service,
            _owner: owner,
            action: manifest.action.is_some() || manifest.side_panel.is_some() || options.is_some(),
            popup,
        })
    }
}

impl super::Engine {
    /// Assign the shell's stable tab ID before the first navigation.
    pub fn bind_extension_tab(&mut self, id: u64) {
        self.extension_tab = id;
    }
    pub fn take_extension_requests(&self) -> Vec<TabRequest> {
        self.extensions
            .iter()
            .flat_map(|ext| ext.broker.drain_requests())
            .collect()
    }

    /// Enable an unpacked extension for subsequent top-level navigations.
    pub fn add_extension(&mut self, extension: Extension) {
        self.extensions.push(extension);
    }
}

struct Pattern {
    scheme: String,
    host: String,
    path: String,
}

impl Pattern {
    fn parse(input: &str) -> Result<Self, String> {
        let invalid = || format!("unsupported match pattern: {input}");
        let input = if input == "<all_urls>" {
            "*://*/*"
        } else {
            input
        };
        let (scheme, rest) = input.split_once("://").ok_or_else(invalid)?;
        let slash = rest.find('/').ok_or_else(invalid)?;
        let (host, path) = rest.split_at(slash);
        if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if !matches!(scheme, "http" | "https" | "*") {
                return Err(invalid());
            }
            let ip = ip.parse::<std::net::Ipv6Addr>().map_err(|_| invalid())?;
            let host = wurl::Url::parse(&format!("https://[{ip}]/"))
                .map_err(|_| invalid())?
                .hostname();
            return Ok(Self {
                scheme: scheme.into(),
                host,
                path: path.into(),
            });
        }
        let domain = host.strip_prefix("*.").unwrap_or(host);
        if !matches!(scheme, "http" | "https" | "*")
            || (host != "*"
                && (domain.is_empty()
                    || domain.starts_with('.')
                    || !domain
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))))
        {
            return Err(invalid());
        }
        Ok(Self {
            scheme: scheme.into(),
            host: host.to_ascii_lowercase(),
            path: path.into(),
        })
    }

    fn matches(&self, scheme: &str, host: &str, path: &str) -> bool {
        (self.scheme == "*" || self.scheme == scheme)
            && (self.host == "*"
                || self.host == host
                || self.host.strip_prefix("*.").is_some_and(|suffix| {
                    host == suffix
                        || host
                            .strip_suffix(suffix)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                }))
            && wildcard(&self.path, path)
    }
}

fn glob(pattern: &str, value: &str) -> bool {
    if !pattern.contains('?') {
        return wildcard(pattern, value);
    }
    let (p, v) = (pattern.as_bytes(), value.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut retry = None;
    while j < v.len() {
        if p.get(i) == Some(&b'*') {
            i += 1;
            retry = Some((i, j));
        } else if p.get(i) == Some(&b'?') || p.get(i) == Some(&v[j]) {
            i += 1;
            j += 1;
        } else if let Some((start, offset)) = retry {
            i = start;
            j = offset + 1;
            retry = Some((i, j));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|b| *b == b'*')
}

fn wildcard(pattern: &str, value: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == value;
    };
    let Some(mut tail) = value.strip_prefix(first) else {
        return false;
    };
    let mut pieces = rest.split('*');
    let last = pieces.next_back().unwrap();
    for piece in pieces {
        let Some((_, next)) = tail.split_once(piece) else {
            return false;
        };
        tail = next;
    }
    tail.ends_with(last)
}

pub(super) fn prepare(
    tab_id: u64,
    extensions: &[Extension],
    url: &str,
    doc: &mut dom::Document,
) -> js::ContentPlan {
    let scripts = matching_scripts(tab_id, 0, 0, extensions, url, None, doc);
    let mut plan = js::ContentPlan {
        scripts,
        frames: None,
    };
    if extensions.iter().any(|e| {
        e.broker.has("scripting")
            || e.broker.has("webNavigation")
            || e.broker.has("userScripts")
            || e.rules.iter().any(|r| r.all_frames)
            || e.broker.registered().iter().any(|r| r.all_frames)
    }) {
        let extensions = extensions.to_vec();
        let listeners = extensions
            .iter()
            .map(|e| e.broker.clone())
            .collect::<Vec<_>>();
        plan.frames = Some(js::FrameScripts {
            prepare: Arc::new(move |frame, parent_id, url, parent, doc| {
                matching_scripts(tab_id, frame, parent_id, &extensions, url, parent, doc)
            }),
            notify: Arc::new(move |frame, parent, url, event| {
                for broker in &listeners {
                    broker.frame_navigation(tab_id, frame, parent, url, event)
                }
            }),
        });
    }
    plan
}

fn matching_scripts(
    tab_id: u64,
    frame_id: u64,
    parent_frame: u64,
    extensions: &[Extension],
    address: &str,
    inherited: Option<&str>,
    doc: &mut dom::Document,
) -> Vec<ContentScript> {
    let mut scripts = Vec::new();
    if extensions.is_empty() {
        return scripts;
    }
    let Ok(url) = wurl::Url::parse(inherited.unwrap_or(address)) else {
        return scripts;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return scripts;
    }
    let page_url: Arc<str> = address.into();
    let parent_url = url.href();
    let origin = format!("{}/", url.origin());
    let host = url.hostname();
    let path = url.path_str() + &url.query_str();
    let mut language = None;

    for (id, extension) in extensions.iter().enumerate() {
        let can_inject = if frame_id == 0 {
            let lang = if extension.broker.has("tabs")
                || extension.broker.has("activeTab")
                || extension.broker.permits(&url)
            {
                *language.get_or_insert_with(|| language::page(doc))
            } else {
                "und"
            };
            extension.broker.navigate_with_language(tab_id, &url, lang)
                || extension.broker.has("webNavigation")
        } else {
            (extension.broker.has("scripting") || extension.broker.has("userScripts"))
                && extension.broker.permits(&url)
                || extension.broker.has("webNavigation")
        };
        let mut world = None;
        let mut isolated = || {
            world
                .get_or_insert_with(|| js::ContentWorld {
                    id,
                    block_connections: false,
                    bridge: Some(extension.broker.frame_endpoint(
                        tab_id,
                        frame_id,
                        parent_frame,
                        &page_url,
                    )),
                    page_url: page_url.clone(),
                })
                .clone()
        };
        if extension.broker.has("userScripts")
            && extension.broker.permits(&url)
            && inherited.is_none()
        {
            for user in extension
                .broker
                .messaging_worlds(tab_id, frame_id, parent_frame, address)
            {
                scripts.push(ContentScript {
                    world: Some(user),
                    at: RunAt::Idle,
                    source: "".into(),
                });
            }
        }
        let registered = extension.broker.registered();
        let users = extension.broker.users();
        let allowed =
            (!registered.is_empty() || !users.is_empty()) && extension.broker.permits(&url);
        for rule in extension
            .rules
            .iter()
            .chain(registered.iter().filter(|_| allowed))
            .chain(users.iter().filter(|_| allowed))
        {
            if frame_id != 0 && !rule.all_frames {
                continue;
            }
            let fallback = inherited.is_some() && rule.match_origin_as_fallback;
            if inherited.is_some() && !fallback && !rule.match_about_blank {
                continue;
            }
            let effective = if fallback { &origin } else { &parent_url };
            let matches =
                |p: &Pattern| p.matches(url.scheme(), &host, if fallback { "/" } else { &path });
            if !rule.matches.iter().any(matches)
                || rule.exclude.iter().any(matches)
                || (!rule.include_globs.is_empty()
                    && !rule.include_globs.iter().any(|g| glob(g, effective)))
                || rule.exclude_globs.iter().any(|g| glob(g, effective))
            {
                continue;
            }
            for css in &rule.css {
                let parent = super::find_tag(doc, doc.root(), "head").unwrap_or(doc.root());
                let style = doc.append_element(parent, "style");
                doc.append_child(style, dom::NodeData::Text(css.clone()));
            }
            for source in &rule.js {
                scripts.push(ContentScript {
                    world: if let Some(name) = &rule.user_world {
                        let Some(world_id) = extension.broker.world_id(name) else {
                            continue;
                        };
                        Some(js::ContentWorld {
                            id: world_id,
                            block_connections: extension.broker.block_connections(name),
                            bridge: None,
                            page_url: page_url.clone(),
                        })
                    } else {
                        (!rule.main).then(&mut isolated)
                    },
                    at: rule.at,
                    source: source.clone(),
                });
            }
        }
        if can_inject && world.is_none() {
            scripts.push(ContentScript {
                world: Some(js::ContentWorld {
                    id,
                    block_connections: false,
                    bridge: Some(extension.broker.frame_endpoint(
                        tab_id,
                        frame_id,
                        parent_frame,
                        &page_url,
                    )),
                    page_url: page_url.clone(),
                }),
                source: "".into(),
                at: RunAt::Idle,
            });
        }
    }
    scripts
}

#[cfg(test)]
mod tests;

pub(super) fn tab_id() -> u64 {
    runtime::next_id()
}

#[derive(Clone)]
struct ExtensionScript {
    node: Option<usize>,
    path: String,
    source: String,
    module: bool,
}

struct Popup {
    path: String,
    doc: dom::Document,
    scripts: Vec<ExtensionScript>,
}

impl Popup {
    fn load(
        path: &str,
        read: &mut impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let path = path.trim_start_matches('/');
        let mut doc = html::parse(&read(path)?);
        let mut scripts = Vec::new();
        let resolve = |file: &str| {
            if file.starts_with('/') {
                file.trim_start_matches('/').to_string()
            } else if let Some((dir, _)) = path.rsplit_once('/') {
                format!("{dir}/{file}")
            } else {
                file.to_string()
            }
        };
        for n in 0..doc.len() {
            let id = dom::NodeId(n);
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                continue;
            };
            match el.tag.as_str() {
                "script" => {
                    if let Some(src) = el.attrs.get("src") {
                        let path = resolve(src);
                        let source = read(&path)?;
                        scripts.push(ExtensionScript {
                            node: Some(n),
                            path,
                            source,
                            module: el.attrs.get("type").is_some_and(|t| t == "module"),
                        });
                    } else if !crate::raw_text_content(&doc, id).trim().is_empty() {
                        return Err("Inline popup scripts are unsupported".into());
                    }
                }
                "link" if el.attrs.get("rel").is_some_and(|rel| rel == "stylesheet") => {
                    if let Some(href) = el.attrs.get("href") {
                        let css = read(&resolve(href))?;
                        if let dom::NodeData::Element(el) = &mut doc.get_mut(id).data {
                            el.tag = "style".into();
                        }
                        doc.append_child(id, dom::NodeData::Text(css));
                    }
                }
                _ => {}
            }
        }
        Ok(Self {
            path: path.into(),
            doc,
            scripts,
        })
    }
}

// Only these explicitly constructed documents receive APIs in their main realm.
// Navigation to an extension-looking URL cannot create a privileged context.
fn extension_session(
    doc: dom::Document,
    scripts: Vec<ExtensionScript>,
    url: &str,
    broker: Arc<Broker>,
    role: Role,
) -> (js::Session, dom::Document, Vec<js::EvalOutput>) {
    let mut entries = Vec::new();
    let mut modules = std::collections::HashMap::new();
    let mut classic = Vec::new();
    let origin = format!("chrome-extension://{}/", broker.package.id);
    let bridge = broker.bind_endpoint(role, 0, Some(url.to_owned()));
    let sockets = broker.socket_connector();
    let context = match role {
        Role::Background if broker.event_background() => broker.worker_context(),
        Role::Background => js::ExtensionContext::BackgroundPage,
        _ => js::ExtensionContext::Document,
    };
    for script in scripts {
        if script.module {
            let key = format!("{origin}{}", script.path.trim_start_matches('/'));
            entries.push(key.clone());
            modules.insert(key, script.source);
        } else {
            classic.push((script.node, script.source))
        }
    }
    js::Session::new_with_content_scripts(
        doc,
        classic,
        entries,
        modules,
        url,
        Box::new(move |url| {
            let path = url.strip_prefix(&origin)?;
            let mut remaining = 16 * 1024 * 1024;
            let text = broker.package.text(path, &mut remaining).ok()?;
            Some((text, "text/javascript".into()))
        }),
        Arc::new(|_, _, _, _| None),
        sockets,
        Arc::new(|_| String::new()),
        Arc::new(|_, _| false),
        None,
        js::ContentPlan::default(),
        Some((bridge, context)),
    )
}

impl Extension {
    pub fn id(&self) -> &str {
        &self.broker.package.id
    }
    pub fn publish_window(
        &self,
        id: u64,
        info: serde_json::Value,
        tabs: &[u64],
        active: u64,
        moved: Option<(u64, usize)>,
    ) {
        self.broker.publish_window(id, info, tabs, active, moved)
    }
    pub fn tab_transferred(&self, tab: u64, old: u64, index: usize) {
        self.broker.transferred(tab, old, index)
    }
    pub fn window_closed(&self, id: u64) {
        self.broker.window_closed(id)
    }
    pub fn publish_groups(
        &self,
        window: u64,
        groups: &std::collections::BTreeMap<u64, serde_json::Value>,
        members: &[(u64, Option<u64>)],
        moved: Option<u64>,
    ) {
        self.broker.groups(window, groups, members, moved)
    }
    pub fn tab_presentation(&self, id: u64, pinned: bool, zoom: f32, title: &str) {
        self.broker.presentation(id, pinned, zoom, title)
    }
    pub fn action_label(&self) -> Option<String> {
        self.action.then(|| self.broker.label())
    }
}

impl crate::Engine {
    pub(super) fn begin_extension_navigation(&self) {
        for extension in &self.extensions {
            extension.broker.begin_navigation(self.extension_tab)
        }
    }
    pub(super) fn detach_extensions(&self) {
        for extension in &self.extensions {
            extension.broker.forget(self.extension_tab)
        }
    }
    pub(super) fn record_extension_history(&self) {
        let Some(url) = self.current_url() else {
            return;
        };
        let mut profiles = std::collections::HashSet::new();
        for history in self
            .extensions
            .iter()
            .filter_map(|e| e.broker.history.as_ref())
        {
            if !profiles.insert(Arc::as_ptr(history)) {
                continue;
            }
            let Ok(parsed) = wurl::Url::parse(url) else {
                return;
            };
            if !matches!(parsed.scheme(), "http" | "https")
                || !parsed.username().is_empty()
                || !parsed.password().is_empty()
            {
                return;
            }
            if let Err(error) = history.lock().unwrap().record(
                parsed.href(),
                self.title().unwrap_or_default(),
                "link",
            ) {
                eprintln!("Could not save extension history — {error}");
            }
        }
    }
    pub(super) fn extension_same_document(&self, url: &wurl::Url, fragment: bool) {
        for ext in &self.extensions {
            ext.broker.same_document(self.extension_tab, url, fragment)
        }
    }
    pub(super) fn extension_navigation(&self, url: &str, event: &str, error: Option<&str>) {
        for extension in &self.extensions {
            extension
                .broker
                .navigation(self.extension_tab, url, event, error);
        }
    }
    pub fn extension_commands(&self) -> Vec<(usize, String, String)> {
        self.extensions
            .iter()
            .enumerate()
            .flat_map(|(i, e)| {
                e.broker
                    .commands()
                    .into_iter()
                    .filter(|(_, key, _)| !key.is_empty())
                    .map(move |(name, key, _)| (i, name, key))
            })
            .collect()
    }
    pub fn extension_command(&self, index: usize, name: &str) {
        if let Some(e) = self.extensions.get(index) {
            e.broker.command(self.extension_tab, name);
        }
    }

    pub fn extension_actions(&self) -> Vec<(usize, String, Appearance)> {
        self.extensions
            .iter()
            .enumerate()
            .filter(|(_, e)| e.broker.enabled(self.extension_tab))
            .filter_map(|(i, e)| {
                e.action
                    .then(|| e.broker.label_for(Some(self.extension_tab)))
                    .map(|label| (i, label, e.broker.appearance(self.extension_tab)))
            })
            .collect()
    }

    pub fn activate_extension_tab(&self) {
        for extension in &self.extensions {
            extension.broker.activate(self.extension_tab)
        }
    }
    pub fn extension_menu(&self, x: f32, y: f32) -> Vec<MenuItem> {
        let link = self.link_at(x, y);
        let selection = self.selected_text();
        self.extensions
            .iter()
            .flat_map(|e| {
                e.broker
                    .menu_items(self.extension_tab, link.as_deref(), &selection)
            })
            .collect()
    }
    pub fn extension_tools(&self) -> ExtensionTools {
        let mut sessions = vec![];
        for ext in &self.extensions {
            if let Some(path) = ext.broker.tools_page() {
                if let Ok(page) = ext.broker.read_popup(path) {
                    let host = js::HostContext::default();
                    let _guard = host.enter();
                    let url = format!("chrome-extension://{}/{}", ext.id(), page.path);
                    let (session, _, _) = extension_session(
                        page.doc,
                        page.scripts,
                        &url,
                        ext.broker.clone(),
                        Role::Devtools(self.extension_tab),
                    );
                    sessions.push(session);
                }
            }
        }
        ExtensionTools(sessions)
    }
    pub fn extension_panels(&self) -> Vec<(usize, usize, String)> {
        self.extensions
            .iter()
            .enumerate()
            .flat_map(|(i, e)| {
                e.broker
                    .panels(self.extension_tab)
                    .into_iter()
                    .enumerate()
                    .map(move |(n, (title, _))| (i, n, title))
            })
            .collect()
    }
    pub fn extension_panel(&self, index: usize, panel: usize) -> Option<Self> {
        let ext = self.extensions.get(index)?;
        let path = ext.broker.panels(self.extension_tab).get(panel)?.1.clone();
        let page = ext.broker.read_popup(&path).ok()?;
        let result = self.extension_document(ext, &page, Role::Panel(self.extension_tab));
        ext.broker.panel_visibility(self.extension_tab, panel, true);
        Some(result)
    }
    pub fn hide_extension_panel(&self, index: usize, panel: usize) {
        if let Some(ext) = self.extensions.get(index) {
            ext.broker
                .panel_visibility(self.extension_tab, panel, false)
        }
    }
    pub fn take_extension_popup(&self) -> Option<Self> {
        for ext in &self.extensions {
            if let Some(path) = ext.broker.take_popup(self.extension_tab) {
                let page = ext.broker.read_popup(&path).ok()?;
                return Some(self.extension_document(ext, &page, Role::Popup(self.extension_tab)));
            }
        }
        None
    }
    /// A trusted toolbar activation may grant activeTab until the next navigation.
    pub fn extension_action(&self, index: usize) -> Option<Self> {
        let extension = self.extensions.get(index)?;
        if !extension.action || !extension.broker.enabled(self.extension_tab) {
            return None;
        }
        if extension.broker.action_panel(self.extension_tab) {
            extension.broker.action(self.extension_tab, true);
            return None;
        }
        let path = extension.broker.popup(self.extension_tab);
        extension
            .broker
            .action(self.extension_tab, !path.is_empty());
        if path.is_empty() {
            return None;
        }
        let popup = extension
            .popup
            .clone()
            .filter(|p| p.path == path)
            .or_else(|| extension.broker.read_popup(&path).ok().map(Arc::new))?;
        Some(self.extension_document(extension, &popup, Role::Popup(self.extension_tab)))
    }
    fn extension_document(&self, extension: &Extension, popup: &Popup, role: Role) -> Self {
        let mut engine = Self::with_font(None);
        let _host = engine.js_context.enter();
        let url = format!("chrome-extension://{}/{}", extension.id(), popup.path);
        let (session, doc, outputs) = extension_session(
            popup.doc.clone(),
            popup.scripts.clone(),
            &url,
            extension.broker.clone(),
            role,
        );
        let styles = crate::collect_inline_stylesheets(&doc, &url);
        let console = outputs
            .into_iter()
            .flat_map(|o| o.console.into_iter().chain(o.error))
            .collect();
        engine.session = Some(session);
        engine.state = crate::LoadState::Loaded {
            url,
            doc: Some(doc),
            styles,
            console,
            images: Default::default(),
        };
        engine
    }
}
pub struct ExtensionTools(Vec<js::Session>);
impl ExtensionTools {
    pub fn tick(&self) {
        for session in &self.0 {
            session.tick();
        }
    }
}

impl Drop for crate::Engine {
    fn drop(&mut self) {
        self.detach_extensions();
    }
}

// Programmatic styles can change between ticks. Rebuild this small part of
// the cascade without fetching external stylesheets again.
pub(super) fn append_injected_styles(doc: &dom::Document, out: &mut Vec<css::Stylesheet>) {
    let mut stack = vec![doc.root()];
    while let Some(id) = stack.pop() {
        let node = doc.get(id);
        if let dom::NodeData::Element(e) = &node.data {
            if e.tag == "style" && e.attrs.contains_key("data-lucid-injected-css") {
                out.push(css::parse(&crate::raw_text_content(doc, id)));
            }
        }
        stack.extend(node.children.iter().rev().copied());
    }
}
