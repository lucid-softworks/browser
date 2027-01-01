use crate::*;

/// One executable script slot in document order: an inline `<script>` body, or an external
/// `<script src>` whose `src` resolved to an absolute URL. Pure classification, no fetching.
#[derive(Debug, PartialEq, Eq)]
pub enum ScriptSource {
    Inline(String),
    External(String),
}

/// Walk the DOM in document order, classifying each *runnable* `<script>` element. Inline
/// scripts contribute their text body; `<script src>` contribute the resolved absolute URL.
/// Scripts with a non-JS `type` (e.g. `application/json`, `application/ld+json`) are omitted.
/// `<script type="module">` is also skipped here — modules are collected separately by
/// [`collect_module_entries`] and run (deferred) via [`run_modules`]. Pure: unit-testable
/// without network.
pub fn collect_script_sources(doc: &dom::Document, base: &str) -> Vec<ScriptSource> {
    collect_script_slots(doc, base)
        .into_iter()
        .map(|slot| slot.source)
        .collect()
}

pub(crate) struct ClassicSlot {
    node: dom::NodeId,
    source: ScriptSource,
    ordered_network: bool,
}

fn collect_script_slots(doc: &dom::Document, base: &str) -> Vec<ClassicSlot> {
    fn walk(doc: &dom::Document, id: dom::NodeId, base: &str, out: &mut Vec<ClassicSlot>) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if e.tag == "script" {
                if e.script_type() == dom::ScriptType::Classic {
                    // External: HTML `src`, or SVG `href` / `xlink:href` (SVG script elements).
                    let ext = e
                        .attrs
                        .get("src")
                        .or_else(|| e.attrs.get("href"))
                        .or_else(|| e.attrs.get("xlink:href"));
                    if let Some(src) = ext {
                        let src = src.trim_ascii();
                        let url = if src
                            .get(..5)
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
                        {
                            // An embedded script is still an external script:
                            // preserve currentScript, ordering and byte limits.
                            Some(format!("data:{}", &src[5..]))
                        } else {
                            resolve_url(base, src)
                        };
                        if let Some(abs) = url {
                            out.push(ClassicSlot {
                                node: id,
                                ordered_network: (abs.starts_with("https://")
                                    || abs.starts_with("http://"))
                                    && !e.attrs.contains_key("async"),
                                source: ScriptSource::External(abs),
                            });
                        }
                    } else {
                        // The script body is text (HTML) or a CDATA section (XML/SVG).
                        let mut source = String::new();
                        for &child in &doc.get(id).children {
                            match &doc.get(child).data {
                                dom::NodeData::Text(t) | dom::NodeData::Cdata(t) => {
                                    source.push_str(t)
                                }
                                _ => {}
                            }
                        }
                        out.push(ClassicSlot {
                            node: id,
                            source: ScriptSource::Inline(source),
                            ordered_network: false,
                        });
                    }
                }
                // Don't descend into a script's children (its text body isn't markup).
                return;
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, base, out);
        }
    }
    let mut out = Vec::new();
    walk(doc, doc.root(), base, &mut out);
    out
}

/// Maximum number of modules fetched per page's module graph (across all entries).
pub(crate) const MAX_MODULES: usize = 400;
/// Skip module sources larger than this (Vue's runtime is ~400 KiB; 16 MiB is generous).
pub(crate) const MAX_MODULE_BYTES: usize = 16 * 1024 * 1024;

/// One ES-module entry point in document order: an inline `<script type=module>` body (with the
/// page URL as its base), or an external `<script type=module src>` whose `src` resolved to an
/// absolute URL. Pure classification, no fetching.
#[derive(Debug, PartialEq, Eq)]
pub enum ModuleEntry {
    /// Inline module source. The base URL for resolving its imports is the page URL.
    Inline(String),
    /// External module URL (already resolved to an absolute `http(s)`/`file` URL).
    External(String),
}

/// Walk the DOM in document order, collecting `<script type="module">` elements (the ones
/// [`collect_script_sources`] deliberately skips). Inline modules contribute their text body;
/// external `<script type=module src>` contribute the resolved absolute URL. Pure: unit-testable
/// without network.
pub fn collect_module_entries(doc: &dom::Document, base: &str) -> Vec<ModuleEntry> {
    collect_module_scripts(doc, base).0
}

/// Exact bare names and normalized URL keys in top-level imports. Record the first entry that can see each
/// mapping so a later script cannot change an earlier module graph.
#[derive(Default)]
struct ImportMap {
    imports: HashMap<String, (usize, Option<String>)>,
}

impl ImportMap {
    fn register(&mut self, source: &str, base: &str, first_entry: usize) {
        let Ok(map) = serde_json::from_str::<serde_json::Value>(source) else {
            return;
        };
        let Some(imports) = map.get("imports").and_then(|v| v.as_object()) else {
            return;
        };
        for (name, value) in imports {
            if name.is_empty() {
                continue;
            }
            let key = if is_bare_specifier(name) {
                name.clone()
            } else if let Some(url) = wurl::resolve(name, base) {
                url
            } else {
                continue;
            };
            let target = value
                .as_str()
                .filter(|s| !is_bare_specifier(s))
                .and_then(|s| resolve_url(base, s))
                .filter(|url| !url.starts_with("file:") || base.starts_with("file:"))
                .filter(|url| !name.ends_with('/') || url.ends_with('/'));
            // An invalid address blocks the name, including in subsequent maps.
            self.imports.entry(key).or_insert((first_entry, target));
        }
    }

    // Normalize the module specifier against its importing module. Map keys
    // themselves were normalized against the document when registered.
    fn resolve_url(&self, name: &str, referrer: &str, entry: usize) -> Option<String> {
        let url = wurl::resolve(name.trim(), referrer)?;
        match self.imports.get(&url) {
            Some((first, target)) if entry >= *first => target.clone(),
            _ => Some(url),
        }
    }

    fn resolve(&self, name: &str, entry: usize) -> Option<&str> {
        let (first, target) = self.imports.get(name)?;
        if entry < *first {
            return None;
        }
        target.as_deref()
    }
}

fn collect_module_scripts(doc: &dom::Document, base: &str) -> (Vec<ModuleEntry>, ImportMap) {
    let mut entries = Vec::new();
    let mut maps = ImportMap::default();
    let mut stack = vec![doc.root()];
    while let Some(id) = stack.pop() {
        let node = doc.get(id);
        let e = match &node.data {
            dom::NodeData::Element(e) if e.tag == "script" => e,
            _ => {
                stack.extend(node.children.iter().rev().copied());
                continue;
            }
        };
        let module = match e.script_type() {
            dom::ScriptType::Module => true,
            dom::ScriptType::ImportMap => false,
            _ => continue,
        };
        if let Some(src) = e.attrs.get("src") {
            if module {
                if let Some(url) = resolve_url(base, src) {
                    entries.push(ModuleEntry::External(url));
                }
            }
            continue;
        }
        let mut source = String::new();
        for &child in &node.children {
            if let dom::NodeData::Text(t) = &doc.get(child).data {
                source.push_str(t);
            }
        }
        if module {
            entries.push(ModuleEntry::Inline(source));
        } else {
            maps.register(&source, base, entries.len());
        }
    }
    (entries, maps)
}

/// One import/export specifier found in a module's source: the byte range of the *quoted* string
/// literal (including its quotes) plus the unquoted specifier text. Used to both resolve and
/// rewrite specifiers in place.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SpecifierRef {
    /// Byte offset of the opening quote in the source.
    pub(crate) start: usize,
    /// Byte offset just past the closing quote.
    pub(crate) end: usize,
    /// The specifier string between the quotes (no quotes).
    pub(crate) spec: String,
}

/// Tolerantly scan `src` for static, string-literal module specifiers in `import`/`export`
/// statements and dynamic `import(...)` calls. Recognizes:
///   - `import ... from 'spec'` / `import ... from "spec"`
///   - `import 'spec'` (side-effect)
///   - `export ... from 'spec'` / `export * from 'spec'`
///   - `import('spec')` (dynamic, string-literal argument only)
///
/// This is a lexical scan, not a full parse: it skips line/block comments and string/template
/// literals so the keywords/quotes inside them aren't mistaken for imports, then looks for the
/// `from` / bare-import / `import(` patterns. Only static string literals are returned;
/// computed dynamic imports (`import(expr)`) are ignored. Never panics.
pub(crate) fn extract_specifiers(src: &str) -> Vec<SpecifierRef> {
    scan_specifiers(src, true)
}

fn static_dependencies(src: &str) -> Vec<String> {
    scan_specifiers(src, false)
        .into_iter()
        .map(|item| item.spec)
        .filter(|name| !is_bare_specifier(name))
        .collect()
}

fn scan_specifiers(src: &str, include_dynamic: bool) -> Vec<SpecifierRef> {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0usize;

    // Read a quoted string literal starting at the opening quote `b[i]`; returns (spec, end).
    fn read_string(b: &[u8], i: usize) -> Option<(String, usize)> {
        let quote = b[i];
        let mut j = i + 1;
        let mut s = Vec::new();
        while j < b.len() {
            let c = b[j];
            if c == b'\\' {
                // Keep escapes verbatim; specifiers rarely use them and we only need the URL form.
                if j + 1 < b.len() {
                    s.push(b[j + 1]);
                    j += 2;
                    continue;
                }
                return None;
            }
            if c == quote {
                return Some((String::from_utf8_lossy(&s).into_owned(), j + 1));
            }
            if c == b'\n' {
                return None; // unterminated single-line string
            }
            s.push(c);
            j += 1;
        }
        None
    }

    // Is the byte at `p` a JS identifier char (so we can require word boundaries around keywords)?
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';

    while i < n {
        let c = b[i];
        // Skip comments.
        if c == b'/' && i + 1 < n && b[i + 1] == b'/' {
            i += 2;
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        // Skip string / template literals (so their contents aren't scanned for keywords).
        if c == b'"' || c == b'\'' {
            match read_string(b, i) {
                Some((_, end)) => {
                    i = end;
                    continue;
                }
                None => {
                    i += 1;
                    continue;
                }
            }
        }
        if c == b'`' {
            // Template literal: skip to the matching backtick, honoring escapes. Nested `${}` may
            // contain backticks; we don't fully track them, but mismatches only cause us to miss a
            // specifier, never to misrewrite one.
            let mut j = i + 1;
            while j < n {
                if b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == b'`' {
                    break;
                }
                j += 1;
            }
            i = (j + 1).min(n);
            continue;
        }

        // Match `import` or `export` keyword at a word boundary.
        let is_import = b[i..].starts_with(b"import");
        let word = if is_import || b[i..].starts_with(b"export") {
            Some(6)
        } else {
            None
        };
        if let Some(kw_len) = word {
            let before_ok = i == 0 || !is_ident(b[i - 1]);
            let after = i + kw_len;
            let after_ok = after >= n || !is_ident(b[after]);
            if before_ok && after_ok {
                // Dynamic `import(...)`: skip whitespace after the keyword, expect `(`.
                if is_import {
                    let mut k = after;
                    while k < n && b[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < n && b[k] == b'(' {
                        if !include_dynamic {
                            i = k + 1;
                            continue;
                        }
                        k += 1;
                        while k < n && b[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < n && (b[k] == b'"' || b[k] == b'\'') {
                            if let Some((spec, end)) = read_string(b, k) {
                                // A chunk loader such as import("./" + filename) needs the
                                // complete expression resolved at runtime. Fetching its prefix
                                // as a module would request the asset directory instead.
                                let next = b[end..].iter().find(|c| !c.is_ascii_whitespace());
                                if !matches!(next, Some(b')' | b',')) {
                                    i = end;
                                    continue;
                                }
                                out.push(SpecifierRef {
                                    start: k,
                                    end,
                                    spec,
                                });
                                i = end;
                                continue;
                            }
                        }
                        i = after;
                        continue;
                    }
                }
                // Static import/export. For a bare side-effect `import 'spec'`, the next non-space
                // token is the string itself. Otherwise the specifier follows a `from` keyword,
                // bounded by the statement terminator (`;`) or end of source.
                if is_import {
                    let mut p = after;
                    while p < n && b[p].is_ascii_whitespace() {
                        p += 1;
                    }
                    if p < n && (b[p] == b'"' || b[p] == b'\'') {
                        if let Some((spec, end)) = read_string(b, p) {
                            out.push(SpecifierRef {
                                start: p,
                                end,
                                spec,
                            });
                            i = end;
                            continue;
                        }
                    }
                }
                // Scan to a `from` keyword (bounded by the next `;`), then read the string after it.
                let stmt_end = b[after..]
                    .iter()
                    .position(|&c| c == b';')
                    .map(|off| after + off)
                    .unwrap_or(n);
                let mut k = after;
                let mut matched = false;
                while k < stmt_end {
                    if b[k..].starts_with(b"from")
                        && (k == 0 || !is_ident(b[k - 1]))
                        && (k + 4 >= n || !is_ident(b[k + 4]))
                    {
                        let mut p = k + 4;
                        while p < stmt_end && b[p].is_ascii_whitespace() {
                            p += 1;
                        }
                        if p < stmt_end && (b[p] == b'"' || b[p] == b'\'') {
                            if let Some((spec, end)) = read_string(b, p) {
                                out.push(SpecifierRef {
                                    start: p,
                                    end,
                                    spec,
                                });
                                i = end;
                                matched = true;
                                break;
                            }
                        }
                    }
                    k += 1;
                }
                if !matched {
                    i = after;
                }
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Classify a specifier for module resolution.
pub(crate) fn is_bare_specifier(spec: &str) -> bool {
    let s = spec.trim();
    if s.starts_with("./") || s.starts_with("../") || s.starts_with('/') {
        return false;
    }
    // A scheme like `http:`/`https:`/`file:` makes it absolute, not bare.
    !matches!(
        s.split_once(':'),
        Some((scheme, _)) if scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
            && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
    )
}

/// Build the page's ES-module graph by fetching the entries and every transitively-imported
/// module, rewriting each module's import/export specifiers to the canonical absolute URL it was
/// fetched under. Returns the entry canonical URLs (document order), a `url -> rewritten source`
/// map, and console notes for skipped bare imports / failed loads.
///
/// `inline_counter` produces a synthetic unique URL for each inline `<script type=module>` so the
/// loader can key it; its imports resolve against the page URL.
pub fn collect_module_graph(
    doc: &dom::Document,
    page_url: &str,
) -> (Vec<String>, HashMap<String, String>, Vec<String>) {
    let (entries, modules, notes) = build_module_graph(doc, page_url);
    (entries, modules.sources, notes)
}

type ModuleGraph = (Vec<String>, js::ModuleSources, Vec<String>);

fn build_module_graph(doc: &dom::Document, page_url: &str) -> ModuleGraph {
    fetch_module_graph(collect_module_scripts(doc, page_url), page_url)
}

fn fetch_module_graph(
    (entries_raw, maps): (Vec<ModuleEntry>, ImportMap),
    page_url: &str,
) -> ModuleGraph {
    if entries_raw.is_empty() {
        return (Vec::new(), HashMap::new().into(), Vec::new());
    }

    let mut sources: HashMap<String, String> = HashMap::new();
    let mut notes: Vec<String> = Vec::new();
    let mut entry_urls: Vec<String> = Vec::new();
    // The first entry to discover a URL determines which import maps it can see.
    let mut entry_indices = HashMap::new();
    let mut raw = HashMap::new();
    let mut inline_idx = 0usize;
    for (index, entry) in entries_raw.into_iter().enumerate() {
        let url = match entry {
            ModuleEntry::Inline(src) => {
                let url = format!("{page_url}#inline-module-{inline_idx}");
                inline_idx += 1;
                raw.insert(url.clone(), src);
                url
            }
            ModuleEntry::External(url) => url,
        };
        if !entry_indices.contains_key(&url) {
            entry_indices.insert(url.clone(), index);
            entry_urls.push(url);
        }
    }

    // Fetch each level concurrently and deduplicate by canonical URL.
    let mut frontier = entry_urls.clone();
    while !frontier.is_empty() {
        // Cap the total module count, trimming this level's overflow with a note.
        let remaining = MAX_MODULES.saturating_sub(sources.len());
        if remaining == 0 {
            for u in &frontier {
                notes.push(format!(
                    "[skipped module (limit {MAX_MODULES} reached): {u}]"
                ));
            }
            break;
        }
        if frontier.len() > remaining {
            for u in frontier.split_off(remaining) {
                notes.push(format!(
                    "[skipped module (limit {MAX_MODULES} reached): {u}]"
                ));
            }
        }

        // Separate inline sources (already in `raw`) from network URLs to fetch.
        let mut bodies: Vec<(String, Result<String, String>)> = Vec::new();
        let mut net_urls: Vec<String> = Vec::new();
        for url in frontier.drain(..) {
            if let Some(src) = raw.remove(&url) {
                bodies.push((url, Ok(src)));
            } else if !url.contains("#inline-module-") {
                net_urls.push(url);
            }
        }

        // Fetch this level concurrently across a small scoped thread pool.
        if !net_urls.is_empty() {
            let n = net_urls.len().clamp(1, 8);
            let mut chunks: Vec<Vec<String>> = (0..n).map(|_| Vec::new()).collect();
            for (i, u) in net_urls.into_iter().enumerate() {
                chunks[i % n].push(u);
            }
            std::thread::scope(|s| {
                let handles: Vec<_> = chunks
                    .into_iter()
                    .map(|chunk| {
                        let observer = net::NetworkObserver::current();
                        s.spawn(move || {
                            let _scope = observer.enter();
                            chunk
                                .into_iter()
                                .map(|u| {
                                    let r = match net::fetch(&u) {
                                        Ok(resp) if resp.body.len() > MAX_MODULE_BYTES => {
                                            Err(format!(
                                                "[skipped large module: {} ({} bytes)]",
                                                u,
                                                resp.body.len()
                                            ))
                                        }
                                        Ok(resp) => Ok(decode_script_source(resp.body)),
                                        Err(e) => {
                                            Err(format!("[failed to load module: {u} — {e}]"))
                                        }
                                    };
                                    (u, r)
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                for h in handles {
                    bodies.extend(h.join().unwrap_or_default());
                }
            });
        }

        // Process each fetched module: rewrite specifiers to canonical URLs, discover next level.
        let mut next: Vec<String> = Vec::new();
        for (url, body_res) in bodies {
            let body = match body_res {
                Ok(b) => b,
                Err(note) => {
                    notes.push(note);
                    continue;
                }
            };
            // Imports resolve against the page URL for inline entries, else the module's own URL.
            let base = if url.contains("#inline-module-") {
                page_url.to_string()
            } else {
                url.clone()
            };
            let specs = extract_specifiers(&body);
            let mut replacements: Vec<(usize, usize, String)> = Vec::new();
            let entry = entry_indices[&url];
            for sp in &specs {
                let resolved = if is_bare_specifier(&sp.spec) {
                    let Some(mapped) = maps.resolve(&sp.spec, entry) else {
                        notes.push(format!("[skipped bare import: {}]", sp.spec));
                        continue;
                    };
                    mapped.to_owned()
                } else if let Some(resolved) = maps.resolve_url(&sp.spec, &base, entry) {
                    resolved
                } else {
                    notes.push(format!(
                        "[failed to resolve import: {} (in {url})]",
                        sp.spec
                    ));
                    continue;
                };
                let scheme = resolved.split(':').next().unwrap_or("");
                if !matches!(scheme, "http" | "https" | "file")
                    && !(scheme == "ipfs" && page_url.starts_with("ipfs://"))
                {
                    notes.push(format!("[skipped non-loadable import: {}]", sp.spec));
                    continue;
                }
                // Preserve the original request if rewriting would apply a
                // second mapping to the first mapping's target at link time.
                if !maps.imports.contains_key(&resolved) {
                    replacements.push((sp.start, sp.end, json_str(&resolved)));
                }
                if !entry_indices.contains_key(&resolved) {
                    entry_indices.insert(resolved.clone(), entry);
                    next.push(resolved);
                }
            }
            replacements.sort_by_key(|r| std::cmp::Reverse(r.0));
            let mut rewritten = body;
            for (start, end, rep) in replacements {
                rewritten.replace_range(start..end, &rep);
            }
            sources.insert(url, rewritten);
        }
        frontier = next;
    }

    let mut modules = js::ModuleSources::from(sources);
    // The lexical prefetch scan can miss imports in minified code. Resolve those
    // and computed dynamic imports at link time with the same document map.
    if !maps.imports.is_empty() {
        modules.resolve_import = Some(Box::new(move |name, referrer| {
            let entry = entry_indices.get(referrer).copied().unwrap_or(usize::MAX);
            if !is_bare_specifier(name) {
                return maps.resolve_url(name, referrer, entry);
            }
            maps.resolve(name, entry).map(str::to_owned)
        }));
    }
    (entry_urls, modules, notes)
}

/// Run the page's ES modules (deferred — after classic scripts). Builds the module graph
/// (fetch + rewrite via [`collect_module_graph`]) and executes it through [`js::run_modules`] so
/// modules share the same DOM-wired `document`/`window` classic scripts use. Returns the mutated
/// document plus console/error/note lines (errors prefixed `⚠`).
pub fn run_modules(doc: dom::Document, page_url: &str) -> (dom::Document, Vec<String>) {
    let (entries, sources, notes) = build_module_graph(&doc, page_url);
    if entries.is_empty() {
        return (doc, notes);
    }
    // On-demand fetcher for dynamic imports of modules not in the pre-fetched static graph.
    // Called only on the JS isolate's own worker thread, so blocking `net::fetch` is fine here.
    let observer = net::NetworkObserver::current();
    let fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send> = Box::new(move |u: &str| {
        let _scope = observer.enter();
        fetch_script_source(u)
    });
    let request_fetcher = build_request_fetcher();
    let cookie_getter = build_cookie_getter();
    let cookie_setter = build_cookie_setter();
    let (doc, results) = js::run_modules(
        doc,
        page_url,
        entries,
        sources,
        fetcher,
        request_fetcher,
        cookie_getter,
        cookie_setter,
    );
    let mut out = notes;
    for result in results {
        out.extend(result.console);
        if let Some(err) = result.error {
            out.push(format!("⚠ {err}"));
        }
    }
    (doc, out)
}

/// A script data URL uses the same fragment removal and percent-before-base64
/// decoding as Fetch, without a network request.
fn data_script(url: &str) -> Option<(Vec<u8>, String)> {
    let (meta, bytes) = data_payload(url)?;
    let mime = meta.split(';').next()?.trim_ascii().to_ascii_lowercase();
    (bytes.len() <= MAX_SCRIPT_BYTES
        && dom::ScriptType::from_label(&mime) == dom::ScriptType::Classic)
        .then_some((bytes, mime))
}

// Keep the download buffer for valid UTF-8. Only malformed scripts need a
// second buffer for replacement characters.
fn decode_script_source(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

#[test]
fn classic_scripts_reuse_valid_utf8_and_charge_original_bytes() {
    let mut budget = ExternalScripts::default();
    let bytes = "const symbol = 'π';".repeat(1024).into_bytes();
    let ptr = bytes.as_ptr();
    let source = budget.accept("script.js", bytes).unwrap();
    assert_eq!(source.as_ptr(), ptr);
    assert_eq!(source, "const symbol = 'π';".repeat(1024));
    let malformed = budget.accept("legacy.js", vec![b'/', b'/', 0xff]).unwrap();
    assert_eq!(malformed, "//�");
    assert_eq!(budget.bytes, source.len() + 3);
}

fn fetch_script_source(u: &str) -> Option<(String, String)> {
    if u.starts_with("data:") {
        let (bytes, mime) = data_script(u)?;
        return Some((decode_script_source(bytes), mime));
    }
    let response = net::fetch(u).ok()?;
    // A terminal 3xx (for example, 300 without Location) can still carry
    // a body. Only successful responses are executable script sources.
    if !(200..300).contains(&response.status) {
        return None;
    }
    let source = decode_script_source(response.body);
    Some((source, response.content_type))
}

#[test]
fn terminal_redirect_body_is_not_a_script_source() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/script.js", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|line| !line.is_empty())
            .for_each(drop);
        write!(stream, "HTTP/1.1 300 Multiple Choices\r\nContent-Type: text/javascript\r\nContent-Length: 3\r\nConnection: close\r\n\r\n1+1").unwrap();
    });
    assert!(fetch_script_source(&url).is_none());
    server.join().unwrap();
}

// Retain at most one script budget per in-flight download. Keep counting
// oversize bodies for diagnostics without copying the rest into the batch.
fn fetch_classic(url: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut size = 0usize;
    net::fetch_streaming(url, &mut |chunk| {
        size = size.saturating_add(chunk.len());
        if size <= MAX_SCRIPT_BYTES {
            bytes.extend_from_slice(chunk);
        }
    })
    .map_err(|e| format!("[failed to load script: {url} — {e}]"))?;
    if size > MAX_SCRIPT_BYTES {
        return Err(format!("[skipped large script: {url} ({size} bytes)]"));
    }
    Ok(bytes)
}

#[derive(Default)]
struct ExternalScripts {
    requests: usize,
    bytes: usize,
}

impl ExternalScripts {
    fn load(&mut self, url: &str, before_fetch: impl FnOnce()) -> Result<String, String> {
        if self.requests >= MAX_EXTERNAL_SCRIPTS {
            return Err(format!(
                "[skipped script (limit {MAX_EXTERNAL_SCRIPTS} reached): {url}]"
            ));
        }
        if self.bytes >= MAX_EXTERNAL_SCRIPT_BYTES {
            return Err(format!("[skipped script (byte limit reached): {url}]"));
        }
        self.requests += 1;
        let bytes = if url.starts_with("data:") {
            data_script(url)
                .ok_or_else(|| "[invalid script data URL]".to_owned())?
                .0
        } else {
            before_fetch();
            fetch_classic(url)?
        };
        self.accept(url, bytes)
    }

    fn accept(&mut self, url: &str, bytes: Vec<u8>) -> Result<String, String> {
        let size = bytes.len();
        if size > MAX_EXTERNAL_SCRIPT_BYTES - self.bytes {
            return Err(format!("[skipped script (byte limit exceeded): {url}]"));
        }
        self.bytes += size;
        Ok(decode_script_source(bytes))
    }
}

#[cfg(test)]
#[test]
fn exhausted_script_budgets_skip_fetch_and_preview() {
    for mut budget in [
        ExternalScripts {
            requests: MAX_EXTERNAL_SCRIPTS,
            bytes: 0,
        },
        ExternalScripts {
            requests: 0,
            bytes: MAX_EXTERNAL_SCRIPT_BYTES,
        },
    ] {
        let note = budget
            .load("https://example.test/app.js", || panic!("unexpected fetch"))
            .unwrap_err();
        assert!(note.starts_with("[skipped script"));
    }
}

/// Collect the page's scripts in document order — inline `<script>` bodies and external
/// `<script src>` (fetched against `base`) — and run them all on a single shared [`js`]
/// context (so later scripts see earlier globals AND each other's DOM mutations). Returns the
/// mutated document plus all captured console lines and any error lines (prefixed `⚠`).
/// Failed/over-limit/too-large external fetches contribute a `[…]` note in document order.
/// External fetches are sequential (classic blocking-script order); correctness over speed.
///
/// Takes the document by value and returns it: the JS path needs to *own* the tree to mutate
/// it (e.g. `el.textContent = "..."`), so the returned, possibly-mutated document is what the
/// caller should store and render.
pub fn run_scripts(doc: dom::Document, base: &str) -> (dom::Document, Vec<String>) {
    let classified = collect_script_sources(&doc, base);
    if classified.is_empty() {
        return (doc, Vec::new());
    }

    // Per-slot outcome in document order: either an executed source (indexed into `sources`)
    // or a pre-formatted skip/failure note to emit verbatim.
    enum Slot {
        Source(usize),
        Note(String),
    }
    let mut slots = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    let mut external = ExternalScripts::default();
    for item in classified {
        match item {
            ScriptSource::Inline(src) => {
                if src.len() > MAX_SCRIPT_BYTES {
                    slots.push(Slot::Note(format!(
                        "[skipped large script: {} bytes]",
                        src.len()
                    )));
                } else {
                    slots.push(Slot::Source(sources.len()));
                    sources.push(src);
                }
            }
            ScriptSource::External(url) => match external.load(&url, || {}) {
                Ok(src) => {
                    slots.push(Slot::Source(sources.len()));
                    sources.push(src);
                }
                Err(note) => slots.push(Slot::Note(note)),
            },
        }
    }

    // Execute all sources on one DOM-aware context (off-thread, large stack) in document order
    // so later scripts see earlier globals and DOM mutations. Returns the mutated document.
    let (doc, results) = if sources.is_empty() {
        (doc, Vec::new())
    } else {
        js::run_with_dom(doc, sources, base)
    };

    let mut out = Vec::new();
    for slot in slots {
        match slot {
            Slot::Source(i) => {
                if let Some(result) = results.get(i) {
                    out.extend(result.console.iter().cloned());
                    if let Some(err) = &result.error {
                        out.push(format!("⚠ {err}"));
                    }
                }
            }
            Slot::Note(note) => out.push(note),
        }
    }
    (doc, out)
}

pub(crate) struct ClassicSources {
    scripts: Vec<(Option<usize>, String)>,
    notes: Vec<String>,
}

pub(crate) enum ScriptJob<'a> {
    Local(Vec<ClassicSlot>),
    Downloading(std::thread::ScopedJoinHandle<'a, (ClassicSources, ModuleGraph)>),
}

/// Overlap source acquisition with CSS and layout. Keep the document on
/// the layout thread and run author code only when geometry is ready.
pub(crate) fn start_script_downloads<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    doc: &dom::Document,
    base: &str,
) -> Option<ScriptJob<'scope>> {
    let slots = collect_script_slots(doc, base);
    let modules = collect_module_scripts(doc, base);
    if modules.0.is_empty()
        && !slots.iter().any(|slot| {
            matches!(&slot.source, ScriptSource::External(url)
        if url.starts_with("https://") || url.starts_with("http://"))
        })
    {
        return Some(ScriptJob::Local(slots));
    }
    let observer = net::NetworkObserver::current();
    let base = base.to_owned();
    std::thread::Builder::new()
        .spawn_scoped(scope, move || {
            let _guard = observer.enter();
            // Preserve execution order and the existing import map snapshot.
            // Only source acquisition moves off the layout thread.
            if !modules.0.is_empty()
                && slots
                    .iter()
                    .any(|s| matches!(s.source, ScriptSource::External(_)))
            {
                return std::thread::scope(|scope| {
                    let observer = net::NetworkObserver::current();
                    let base = &base;
                    let graph = scope.spawn(move || {
                        let _guard = observer.enter();
                        fetch_module_graph(modules, base)
                    });
                    let classic = load_classics(slots, &mut None::<fn()>);
                    (classic, graph.join().unwrap())
                });
            }
            let classic = load_classics(slots, &mut None::<fn()>);
            (classic, fetch_module_graph(modules, &base))
        })
        .ok()
        .map(ScriptJob::Downloading)
}

fn load_classics(slots: Vec<ClassicSlot>, preview: &mut Option<impl FnOnce()>) -> ClassicSources {
    let mut notes: Vec<String> = Vec::new();

    // Classic scripts, in document order.
    let mut classic: Vec<(Option<usize>, String)> = Vec::new();
    let mut external = ExternalScripts::default();
    // Inline bodies are already available. Look past them when scheduling
    // ordered network requests, but commit each result at its original slot.
    // Async and non-network external scripts remain scheduling boundaries.
    const MAX_IN_FLIGHT: usize = 6;
    std::thread::scope(|scope| {
        let mut jobs = std::collections::VecDeque::new();
        let mut pending = slots.into_iter();
        while let Some(first) = pending.as_slice().first() {
            if first.ordered_network {
                // Reserve a full per-script allowance for every pending job.
                let available = (MAX_EXTERNAL_SCRIPTS - external.requests)
                    .min((MAX_EXTERNAL_SCRIPT_BYTES - external.bytes) / MAX_SCRIPT_BYTES)
                    .min(MAX_IN_FLIGHT);
                let mut urls = pending
                    .as_slice()
                    .iter()
                    .filter(|slot| matches!(slot.source, ScriptSource::External(_)))
                    .take_while(|slot| slot.ordered_network)
                    .take(available)
                    .skip(jobs.len());
                // A lone request can run on the loader thread.
                if !jobs.is_empty() || urls.clone().nth(1).is_some() {
                    for slot in &mut urls {
                        let ScriptSource::External(request) = &slot.source else {
                            unreachable!()
                        };
                        let request = request.clone();
                        if let Some(paint) = preview.take() {
                            paint();
                        }
                        let observer = net::NetworkObserver::current();
                        let job = std::thread::Builder::new().spawn_scoped(scope, move || {
                            let _scope = observer.enter();
                            fetch_classic(&request)
                        });
                        jobs.push_back(job);
                    }
                }
            }
            let ClassicSlot { node, source, .. } = pending.next().unwrap();
            let url = match source {
                ScriptSource::External(url) => url,
                ScriptSource::Inline(src) => {
                    if src.len() > MAX_SCRIPT_BYTES {
                        notes.push(format!("[skipped large script: {} bytes]", src.len()));
                    } else {
                        classic.push((Some(node.0), src));
                    }
                    continue;
                }
            };
            let result = match jobs.pop_front() {
                Some(job) => {
                    external.requests += 1;
                    let bytes = match job {
                        Ok(job) => job.join().unwrap(),
                        Err(_) => fetch_classic(&url),
                    };
                    bytes.and_then(|bytes| external.accept(&url, bytes))
                }
                None => external.load(&url, || {
                    if let Some(paint) = preview.take() {
                        paint();
                    }
                }),
            };
            match result {
                Ok(src) => classic.push((Some(node.0), src)),
                Err(note) => notes.push(note),
            }
        }
    });

    ClassicSources {
        scripts: classic,
        notes,
    }
}

/// Start a live session even when the page has no author scripts.
#[allow(clippy::type_complexity)]
pub(crate) fn start_session(
    doc: dom::Document,
    document_url: &str,
    base: &str,
    initial_rects: Option<js::LayoutSnapshot>,
    mut preview: Option<impl FnOnce()>,
    pending: Option<ScriptJob<'_>>,
) -> (Option<js::Session>, dom::Document, Vec<String>) {
    let (classic, graph) = match pending {
        Some(ScriptJob::Downloading(job)) => {
            if let Some(paint) = preview.take_if(|_| !job.is_finished()) {
                paint();
            }
            job.join().unwrap()
        }
        Some(ScriptJob::Local(slots)) => (
            load_classics(slots, &mut preview),
            (Vec::new(), HashMap::new().into(), Vec::new()),
        ),
        None => {
            let classic = load_classics(collect_script_slots(&doc, base), &mut preview);
            let modules = collect_module_scripts(&doc, base);
            if !modules.0.is_empty() {
                if let Some(paint) = preview.take() {
                    paint();
                }
            }
            (classic, fetch_module_graph(modules, base))
        }
    };
    let ClassicSources {
        scripts: classic,
        mut notes,
    } = classic;
    let (entries, mut module_sources, mod_notes) = graph;
    let preload_observer = net::NetworkObserver::current();
    module_sources.static_dependencies = Some(static_dependencies);
    module_sources.preload = Some(std::sync::Arc::new(move |url| {
        let _scope = preload_observer.enter();
        let r = net::fetch(url).ok()?;
        ((200..300).contains(&r.status) && r.body.len() <= MAX_MODULE_BYTES)
            .then(|| decode_script_source(r.body))
    }));
    notes.extend(mod_notes);

    // Note: we previously short-circuited to `(None, …)` when a page had no scripts. That left
    // script-less pages with no live JS runtime, so `console_eval` / WebDriver script execution
    // (and any later runtime DOM query) returned "(no live page)". A real browser always exposes a
    // scriptable document, so we now start a session even with zero author scripts — the cost is one
    // idle isolate, and it makes `Engine::console_eval` work on every loaded HTML page.

    let observer = net::NetworkObserver::current();
    let fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send> = Box::new(move |u: &str| {
        let _scope = observer.enter();
        fetch_script_source(u)
    });
    let request_fetcher = build_request_fetcher();
    let ws_connector = build_ws_connector();
    let cookie_getter = build_cookie_getter();
    let cookie_setter = build_cookie_setter();
    let (session, snapshot, results) = js::Session::start_with_callback(
        doc,
        classic,
        entries,
        module_sources,
        document_url,
        fetcher,
        request_fetcher,
        ws_connector,
        cookie_getter,
        cookie_setter,
        initial_rects,
        || {
            if let Some(paint) = preview {
                paint();
            }
        },
    );
    for result in results {
        notes.extend(result.console);
        if let Some(err) = result.error {
            notes.push(format!("⚠ {err}"));
        }
    }
    (Some(session), snapshot, notes)
}

#[cfg(test)]
mod import_map_tests {
    use super::*;

    #[test]
    fn import_map_respects_script_order_and_rejects_invalid_targets() {
        let doc = html::parse(
            r#"
            <script type="module">import "react"</script>
            <script type="importmap">invalid</script>
            <script type="importmap" src="ignored">{"imports":{"react":"/wrong"}}</script>
            <script type="ImportMap">{"imports":{
                "react":"./react.js", "react/dom":"/dom.js",
                "bad":"other", "blocked":null, "local":"file:///tmp/local.js"
            }}</script>
            <script type="importmap">{"imports":{"react":"/wrong","blocked":"/wrong"}}</script>
            <script type="module">import "react"</script>
        "#,
        );
        let (entries, map) = collect_module_scripts(&doc, "https://site.test/app/");
        assert_eq!(entries.len(), 2);
        assert_eq!(map.resolve("react", 0), None);
        assert_eq!(
            map.resolve("react", 1),
            Some("https://site.test/app/react.js")
        );
        assert_eq!(
            map.resolve("react/dom", 1),
            Some("https://site.test/dom.js")
        );
        for name in ["bad", "blocked", "local", "react/unknown"] {
            assert_eq!(map.resolve(name, 1), None);
        }
    }

    #[test]
    fn url_import_keys_match_the_resolved_request_and_respect_blocking() {
        let mut map = ImportMap::default();
        map.register(
            r#"{"imports":{"/assets/old.js":"./new.js","./blocked.js":null}}"#,
            "https://site.test/app/",
            1,
        );
        let base = "https://site.test/assets/main.js";
        assert_eq!(
            map.resolve_url("./old.js", base, 0).as_deref(),
            Some("https://site.test/assets/old.js")
        );
        assert_eq!(
            map.resolve_url("../assets/old.js", base, 1).as_deref(),
            Some("https://site.test/app/new.js")
        );
        assert_eq!(map.resolve_url("/app/blocked.js", base, 1), None);
        assert_eq!(
            map.resolve_url("./old.js", "https://other.test/assets/", 1)
                .as_deref(),
            Some("https://other.test/assets/old.js")
        );
    }

    #[test]
    fn module_graph_remaps_static_and_dynamic_urls_once() {
        let dir = std::env::temp_dir().join(format!("engine_url_map_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(
            dir.join("assets/app.js"),
            r#"
            import { value } from "./old.js";
            document.body.dataset.static = value;
            const path = "./old.js";
            import(path).then(mod => document.body.dataset.dynamic = mod.value);
        "#,
        )
        .unwrap();
        std::fs::write(dir.join("new.js"), "export const value = 'loaded';").unwrap();
        let page = dir.join("index.html");
        std::fs::write(
            &page,
            r#"<body>
            <script type="importmap">{"imports":{
              "./assets/old.js":"./new.js","./new.js":"./wrong.js"
            }}</script>
            <script type="module" src="./assets/app.js"></script>"#,
        )
        .unwrap();
        let url = format!(
            "file:///{}",
            page.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let mut engine = Engine::new();
        assert_eq!(engine.load_url(&url), 0);
        let _ = std::fs::remove_dir_all(dir);
        for attr in ["data-static", "data-dynamic"] {
            assert_eq!(
                engine.body_attr(attr).as_deref(),
                Some("loaded"),
                "{:?}",
                engine.console_lines()
            );
        }
    }

    #[test]
    fn import_map_runtime_does_not_fetch_blocked_names_as_relative_urls() {
        let doc = html::parse(
            r#"
            <script type="importmap">{"imports":{"blocked":null,"react":"/react.js"}}</script>
            <script type="module">import "blocked";</script>
        "#,
        );
        let (entries, modules, _) = build_module_graph(&doc, "https://site.test/app/");
        let resolve = modules.resolve_import.unwrap();
        assert_eq!(resolve("blocked", &entries[0]), None);
        assert_eq!(resolve("unknown", &entries[0]), None);
        assert_eq!(
            resolve("./local.js", &entries[0]).as_deref(),
            Some("https://site.test/app/local.js")
        );
    }

    #[test]
    fn runtime_hints_only_include_static_url_dependencies() {
        let source = r#"import{a}from"./a.js";import "./b.js";export * from "../c.js";
            import "bare"; if(false) import("./lazy.js"); /* import "./comment.js" */"#;
        assert_eq!(static_dependencies(source), ["./a.js", "./b.js", "../c.js"]);
    }

    #[test]
    fn prefetch_ignores_chunk_prefixes_but_keeps_literal_dynamic_imports() {
        let found = extract_specifiers(
            r#"import("./"+chunk(id)); import('./fixed.js' ); import('data.json', options)"#,
        );
        assert_eq!(
            found.iter().map(|s| s.spec.as_str()).collect::<Vec<_>>(),
            ["./fixed.js", "data.json"]
        );
    }

    #[test]
    fn mapped_runtime_upgrades_a_lazy_consent_element_with_fresh_storage() {
        let dir = std::env::temp_dir().join(format!("engine_lazy_consent_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(
            dir.join("assets/runtime.js"),
            r#"export function load(name) { return import("./" + name + ".js"); }"#,
        )
        .unwrap();
        std::fs::write(dir.join("assets/consent.js"),
            r#"export function register() {
                customElements.define("site-consent",class extends HTMLElement {
                    connectedCallback() {
                        if (this.dataset.required === "true" && !localStorage.getItem("decision")) {
                            this.innerHTML="<button>Accept</button><button>Reject</button><button>Manage cookies</button>";
                        }
                    }
                });
            }"#).unwrap();
        let page = dir.join("index.html");
        std::fs::write(
            &page,
            r#"<!doctype html><body>
            <script type="importmap">{"imports":{"runtime":"./assets/runtime.js"}}</script>
            <script type="module">
                import { load } from "runtime";
                load("consent").then(m=>m.register());
            </script>
            <site-consent data-required="true"></site-consent>
            </body>"#,
        )
        .unwrap();
        let mut engine = Engine::new();
        let url = format!(
            "file:///{}",
            page.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        assert_eq!(engine.load_url(&url), 0);
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(engine.console_eval("Array.from(document.querySelectorAll('site-consent button'),b=>b.textContent).join('|')"),"Accept|Reject|Manage cookies","{:?}",engine.console_lines());
    }

    #[test]
    fn import_map_loads_transitive_dependencies_relative_to_document() {
        let dir = std::env::temp_dir().join(format!("engine_import_map_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(
            dir.join("assets/runtime.js"),
            "export { value } from 'react';",
        )
        .unwrap();
        std::fs::write(dir.join("react.js"), "export const value = 'loaded';").unwrap();
        let page = dir.join("index.html");
        std::fs::write(
            &page,
            r#"<body>
            <script type="importmap">{"imports":{
                "@github/wp-runtime":"./assets/runtime.js","react":"./react.js"
            }}</script>
            <script type="module">
                import { value } from '@github/wp-runtime';
                document.body.setAttribute('data-result', value);
                const name = 'react';
                import(name).then(m => document.body.setAttribute('data-dynamic', m.value));
            </script></body>"#,
        )
        .unwrap();
        let mut engine = Engine::new();
        let url = format!(
            "file:///{}",
            page.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        assert_eq!(engine.load_url(&url), 0);
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(
            engine.body_attr("data-result").as_deref(),
            Some("loaded"),
            "{:?}",
            engine.console_lines()
        );
        assert_eq!(
            engine.body_attr("data-dynamic").as_deref(),
            Some("loaded"),
            "{:?}",
            engine.console_lines()
        );
    }
}

#[cfg(test)]
#[test]
fn deferred_scripts_download_together_and_run_in_document_order() {
    check_ordered_downloads("defer", "");
}

#[cfg(test)]
#[test]
fn blocking_scripts_download_together_and_run_in_document_order() {
    check_ordered_downloads("", "");
}

#[cfg(test)]
#[test]
fn inline_script_preserves_execution_order_without_serializing_downloads() {
    check_ordered_downloads("", "I");
}

#[cfg(test)]
fn check_ordered_downloads(attr: &str, middle: &str) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut requests = HashMap::new();
        for stream in listener.incoming().take(2).map(Result::unwrap) {
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            lines.take_while(|line| !line.is_empty()).for_each(drop);
            requests.insert(
                request.split_whitespace().nth(1).unwrap().to_owned(),
                stream,
            );
        }
        for (path, body) in [
            ("/b.js", "document.title += 'B'"),
            ("/a.js", "document.title = 'A'"),
        ] {
            let mut stream = requests.remove(path).unwrap();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let inline = if middle.is_empty() {
        String::new()
    } else {
        format!("<script>document.title += '{middle}'</script>")
    };
    let doc = html::parse(&format!(
        "<title>Start</title><script {attr} src='a.js'></script>{inline}<script {attr} src='b.js'></script>",
    ));
    let (_, doc, _) = start_session(doc, &base, &base, None, None::<fn()>, None);
    server.join().unwrap();
    let title = doc.get(doc.title_element().unwrap());
    assert!(
        matches!(&doc.get(title.children[0]).data, dom::NodeData::Text(text) if text == &format!("A{middle}B"))
    );
}

#[test]
fn classic_download_overlaps_css_but_execution_sees_styled_geometry() {
    check_script_overlap(
        "<script src=/measure.js></script><script>document.title += '!'</script>",
        "137!",
    );
}

#[test]
fn mapped_module_download_overlaps_css_but_runs_after_classics_and_layout() {
    check_script_overlap(
        r#"<script type=importmap>{"imports":{"measure":"/measure.js"}}</script>
           <script type=module>import "measure"</script><script>document.title = 'classic:'</script>"#,
        "classic:137",
    );
}

#[test]
fn classic_and_module_downloads_overlap_but_execution_stays_ordered() {
    check_script_overlap(
        r#"<script src="/classic.js"></script><script type=module src="/measure.js"></script>"#,
        "classic:137",
    );
}

#[cfg(test)]
fn check_script_overlap(scripts: &'static str, expected: &str) {
    use std::io::{BufRead, BufReader, Write};
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let reply = |mut stream: std::net::TcpStream, mime: &str, body: &str| {
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        };
        let mut requests = HashMap::new();
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let count = if scripts.contains("/classic.js") {
            3
        } else {
            2
        };
        while requests.len() < count && Instant::now() < deadline {
            let stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            lines.take_while(|line| !line.is_empty()).for_each(drop);
            let path = request.split_whitespace().nth(1).unwrap();
            if path == "/" {
                reply(stream, "text/html", &format!("<!doctype html><title></title><link rel=stylesheet href=/style.css><body><div id=box>Box</div>{scripts}"));
            } else {
                requests.insert(path.to_owned(), stream);
            }
        }
        assert_eq!(
            requests.len(),
            count,
            "all requests should start before any response"
        );
        reply(
            requests.remove("/measure.js").unwrap(),
            "text/javascript",
            "document.title += String(document.getElementById('box').getBoundingClientRect().width)",
        );
        if let Some(stream) = requests.remove("/classic.js") {
            reply(stream, "text/javascript", "document.title = 'classic:'");
        }
        reply(
            requests.remove("/style.css").unwrap(),
            "text/css",
            "#box { width: 137px }",
        );
    });
    let mut engine = Engine::new();
    engine.set_viewport(320, 180, 1.);
    assert_eq!(engine.load_page(&base, |_| {}), 0);
    server.join().unwrap();
    assert_eq!(engine.console_eval("document.title"), expected);
}
