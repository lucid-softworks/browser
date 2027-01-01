//! Per-realm navigation. A prewarmed realm binds its actual page URL just
//! before first use. Fragment traversal never sends a second host request.
use super::*;
use wurl::Url;

struct Entry {
    href: String,
    scroll: Option<(f32, f32)>,
}

impl Entry {
    fn remember_scroll(&mut self, ctx: &mut Ctx) {
        let state = host_state(ctx);
        self.scroll = (!crate::manual_scroll_restoration())
            .then(|| (state.viewport_scroll_x.get(), state.viewport_scroll_y.get()));
    }
}

#[derive(Default)]
struct Location {
    current: RefCell<Option<Url>>,
    initial: RefCell<String>,
    entries: RefCell<Vec<Entry>>,
    index: std::cell::Cell<usize>,
    offset: std::cell::Cell<usize>,
    detached: Option<lumen::embed::WeakObject>,
}
fn main_location(ctx: &Ctx) -> Rc<Location> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("window location")
}
pub(super) fn file_document(ctx: &Ctx) -> bool {
    main_location(ctx).initial.borrow().starts_with("file:")
}
/// Same-document history can change the fallback URL without fetching a page.
pub(crate) fn document_url(ctx: &Ctx) -> String {
    main_location(ctx).href()
}

pub(crate) fn origin(ctx: &Ctx) -> String {
    main_location(ctx)
        .current
        .borrow()
        .as_ref()
        .map_or_else(|| "null".into(), Url::origin)
}

fn emit(ctx: &mut Ctx, class: &str, kind: &str, dict: Value) -> Js {
    let ctor = global(ctx, class)?;
    let event = ctx.construct_value(ctor, &[Value::str(kind), dict])?;
    call(ctx, "dispatchEvent", &[event])
}
pub(crate) fn update_target(ctx: &mut Ctx, href: &str) {
    let state = host_state(ctx);
    let mut doc = state.doc.borrow_mut();
    let target = href
        .split_once('#')
        .filter(|(_, f)| !f.is_empty())
        .and_then(|(_, fragment)| {
            doc.find_fragment(fragment).or_else(|| {
                fragment
                    .contains('%')
                    .then(|| doc.find_fragment(&primitives::percent_decode_str(fragment)))
                    .flatten()
            })
        });
    if doc.fragment_target() != target {
        doc.set_fragment_target(target);
        drop(doc);
        state.bump_dom_version();
    }
}

// Fragment navigation runs after synchronous handlers may have changed
// which panel is visible. Use document coordinates from the updated tree.
fn scroll_fragment(ctx: &mut Ctx, href: &str) -> bool {
    update_target(ctx, href);
    let Some((_, fragment)) = href.split_once('#') else {
        return true;
    };
    if fragment.is_empty() {
        set_pending_scroll(0.);
        return true;
    }
    let state = host_state(ctx);
    let id = state.doc.borrow().fragment_target();
    if let Some(id) = id {
        crate::forced_layout::ensure_layout_fresh(&state);
        let Some(&(_, y, _, _)) = state.layout_rects.borrow().get(&id.0) else {
            return false;
        };
        let margin = crate::style_query::with_computed_style(&state, id, |s| {
            s.map_or(0., style::ComputedStyle::scroll_margin_top)
        });
        let top = (y - margin).max(0.);
        set_pending_scroll(top);
        super::scroll::viewport_markers(ctx, (state.viewport_scroll_x.get(), top));
    } else if fragment.eq_ignore_ascii_case("top") {
        set_pending_scroll(0.);
    }
    true
}

fn notify(ctx: &mut Ctx, old: &str, new: &str) -> Js<()> {
    let history = global(ctx, "history")?;
    let state = ctx.member_get(&history, "state")?;
    let dict = object(ctx, &[("state", state)])?;
    emit(ctx, "PopStateEvent", "popstate", dict)?;
    if !fragment_change(old, new) {
        return Ok(());
    }
    // A delegated click can set the hash before a later listener reveals
    // the target. Retry a boxless target once after the hashchange handlers.
    let deferred = (!scroll_fragment(ctx, new)).then(|| new.to_owned());
    let dict = object(
        ctx,
        &[("oldURL", Value::str(old)), ("newURL", Value::str(new))],
    )?;
    let f = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |ctx, dict, _| {
            let result = emit(ctx, "HashChangeEvent", "hashchange", dict)?;
            if let Some(href) = &deferred {
                if document_url(ctx) == *href && crate::host_context::pending_scroll().is_none() {
                    scroll_fragment(ctx, href);
                }
            }
            Ok(result)
        }),
    );
    let cb = bind(ctx, f, &[dict])?;
    call(ctx, "setTimeout", &[cb, Num(0.)])?;
    Ok(())
}
fn fragment_change(old: &str, new: &str) -> bool {
    old != new && old.split('#').next() == new.split('#').next()
}
fn resolve(ctx: &mut Ctx, value: &Value) -> Js<Option<Url>> {
    let s = Value::str(ctx.coerce_string(value)?);
    let base = main_location(ctx).get(ctx, "href");
    url::parse(ctx, &[s, base], true)
}
/// Traverse the current realm without exposing a page-callable host command.
pub(crate) fn traverse_history_entry(ctx: &mut Ctx, target: &str, delta: isize) -> Js {
    let _host = enter_host(ctx);
    let location = main_location(ctx);
    let old = location.href();
    let value = js_str(ctx, target);
    let Some(url) = resolve(ctx, &value)? else {
        return Ok(Bool(false));
    };
    let href = url.href();
    let next = location.index.get().checked_add_signed(delta);
    let mut restore = None;
    if let Some(i) = next.filter(|&i| {
        delta != 0
            && location
                .entries
                .borrow()
                .get(i)
                .is_some_and(|entry| entry.href == href)
    }) {
        let states = collections::root(ctx, "history.states");
        let state = ctx.member_get(&states, &i.to_string())?;
        let history = collections::root(ctx, "window.history");
        ctx.member_set(&history, "state", state)?;
        let mut entries = location.entries.borrow_mut();
        entries[location.index.get()].remember_scroll(ctx);
        restore = entries[i].scroll;
        location.index.set(i);
    } else if !fragment_change(&old, &href) {
        return Ok(Bool(false));
    } else if delta != 0 && !href.contains('#') {
        // Returning from another document can recreate the realm at a
        // fragment. With no local entry or target, start at the origin.
        restore = Some((0., 0.));
    }
    location.current.replace(Some(url));
    let doc = global(ctx, "document")?;
    update_doc(ctx, &doc, &href)?;
    notify(ctx, &old, &href)?;
    // A saved reading position takes precedence over the fragment target.
    if let Some((x, y)) = restore.filter(|_| !crate::manual_scroll_restoration()) {
        crate::set_pending_scroll_x(x);
        set_pending_scroll(y);
    }
    Ok(Bool(true))
}
fn update_doc(ctx: &mut Ctx, doc: &Value, href: &str) -> Js<()> {
    let href = js_str(ctx, href);
    ctx.member_set(doc, "URL", href.clone())?;
    ctx.member_set(doc, "documentURI", href)
}
impl Location {
    // Keep JS values in a realm root so the collector can trace and release them.
    fn record(&self, ctx: &mut Ctx, href: &str, state: Value, replace: bool) -> Js<()> {
        let i = self.index.get() + usize::from(!replace);
        let len = {
            let mut entries = self.entries.borrow_mut();
            if replace {
                entries[i].href = href.to_owned();
            } else {
                entries.truncate(i);
                entries[self.index.get()].remember_scroll(ctx);
                entries.push(Entry {
                    href: href.to_owned(),
                    scroll: None,
                });
            }
            entries.len()
        };
        self.index.set(i);
        let states = collections::root(ctx, "history.states");
        ctx.member_set(&states, "length", Num(len as f64))?;
        ctx.member_set(&states, &i.to_string(), state.clone())?;
        let history = collections::root(ctx, "window.history");
        ctx.member_set(&history, "state", state)?;
        if !replace {
            ctx.member_set(&history, "length", Num((self.offset.get() + len) as f64))?;
        }
        let doc = global(ctx, "document")?;
        update_doc(ctx, &doc, href)
    }

    fn get(&self, ctx: &mut Ctx, key: &str) -> Value {
        self.current
            .borrow()
            .as_ref()
            .map_or(Undefined, |u| js_str(ctx, &url::component(u, key)))
    }
    fn href(&self) -> String {
        self.current
            .borrow()
            .as_ref()
            .map(Url::href)
            .unwrap_or_default()
    }
    fn commit(&self, ctx: &mut Ctx, u: Url, op: &str) -> Js {
        let _host = enter_host(ctx);
        let old = self.href();
        let href = u.href();
        if let Some(doc) = &self.detached {
            self.current.replace(Some(u));
            if let Some(doc) = doc.upgrade() {
                update_doc(ctx, &doc, &href)?;
            }
            return Ok(Undefined);
        }
        let fragment = fragment_change(&old, &href);
        if op == "hash" && old == href {
            return Ok(Undefined);
        }
        let mail = u.scheme() == "mailto";
        if !mail {
            self.current.replace(Some(u));
            if fragment {
                self.record(ctx, &href, Null, op == "replace")?;
                notify(ctx, &old, &href)?;
            }
        }
        let top = global(ctx, "top")?;
        if !top.boolean_value(ctx) || ctx.values_strict_equal(&top, &ctx.global_this()) {
            // A redirect during startup must not leave an intermediate entry
            // that sends Back straight to the destination again.
            let redirect = !fragment
                && !mail
                && lifecycle::load_in_progress(ctx)
                && !navigator::activation(ctx, false)?.boolean_value(ctx);
            set_pending_navigation(
                href,
                !mail && (redirect || matches!(op, "replace" | "reload")),
            );
        }
        Ok(Undefined)
    }
    fn action(&self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let url = match op {
            "toString" => return Ok(self.get(ctx, "href")),
            "reload" if self.detached.is_some() => return Ok(Undefined),
            "reload" => self.current.borrow().clone(),
            "protocol" => {
                let value = primitives::decode_lumen_string(&ctx.coerce_string(a)?);
                let current = self.current.borrow();
                let Some(old) = current.as_ref() else {
                    return Ok(Undefined);
                };
                let next = old
                    .with_protocol(&value)
                    .ok_or_else(|| exception(ctx, "SyntaxError", "Invalid URL scheme"))?;
                if !matches!(next.scheme(), "http" | "https") || old.scheme() == next.scheme() {
                    return Ok(Undefined);
                }
                Some(next)
            }
            "hash" | "search" => {
                let value = primitives::decode_lumen_string(&ctx.coerce_string(a)?);
                let mut u = self.current.borrow().clone();
                if let Some(u) = &mut u {
                    u.set(op, &value);
                }
                u
            }
            _ => resolve(ctx, a)?,
        };
        match url {
            Some(u) => self.commit(ctx, u, op),
            None => Ok(Undefined),
        }
    }
    fn make(self: &Rc<Self>, ctx: &mut Ctx) -> Js {
        let obj = Value::Obj(ctx.new_object());
        for name in ["assign", "replace", "reload", "toString"] {
            let loc = self.clone();
            let n = usize::from(matches!(name, "assign" | "replace"));
            let f = ctx.new_native_fn(
                name,
                n,
                Rc::new(move |ctx, _, args| loc.action(ctx, name, args)),
            );
            ctx.member_set(&obj, name, f)?;
        }
        for name in [
            "href", "hash", "search", "protocol", "host", "hostname", "port", "pathname", "origin",
        ] {
            let loc = self.clone();
            let get = ctx.new_native_fn(name, 0, Rc::new(move |ctx, _, _| Ok(loc.get(ctx, name))));
            let set = (matches!(name, "href" | "hash" | "protocol")
                || name == "search" && self.detached.is_none())
            .then(|| {
                let loc = self.clone();
                ctx.new_native_fn(
                    name,
                    1,
                    Rc::new(move |ctx, _, args| loc.action(ctx, name, args)),
                )
            });
            ctx.define_accessor_value(&obj, name, Some(get), set, true);
        }
        Ok(obj)
    }
}
fn open(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    let a = arg(args, 0);
    let s = if matches!(a, Null | Undefined) {
        Rc::from("about:blank")
    } else {
        ctx.coerce_string(a)?
    };
    let parsed = resolve(ctx, &Value::str(&*s))?;
    if op == "open" && !s.is_empty() && &*s != "about:blank" {
        let Some(u) = &parsed else {
            return Err(exception(
                ctx,
                "SyntaxError",
                &format!("Unable to open a window with invalid URL '{s}'."),
            ));
        };
        // A link handler can cancel the default action and explicitly open
        // the same destination without an opener. Consume the click's single
        // matching tab request instead of creating an invisible proxy realm.
        if let (Some(target), Some(features)) = (args.get(1), args.get(2)) {
            if ctx.coerce_string(target)?.eq_ignore_ascii_case("_blank")
                && ctx
                    .coerce_string(features)?
                    .split(',')
                    .any(|feature| feature.trim().eq_ignore_ascii_case("noopener"))
                && crate::activate_blank_link(&u.href())
            {
                return Ok(Null);
            }
        }
        let win = call(ctx, "__makeOpenedWindow", &[Value::str(u.href())])?;
        if win.boolean_value(ctx) {
            return Ok(win);
        }
    }
    let doc = Value::Obj(ctx.new_object());
    let loc = Rc::new(Location {
        detached: lumen::embed::WeakObject::new(&doc),
        ..Default::default()
    });
    if let Some(u) = parsed {
        loc.commit(ctx, u, "href")?;
    }
    let location = loc.make(ctx)?;
    ctx.member_set(&doc, "location", location.clone())?;
    let win = object(
        ctx,
        &[
            ("location", location),
            ("document", doc),
            ("closed", Bool(false)),
        ],
    )?;
    noop(ctx, &win, "close")?;
    Ok(win)
}
fn history(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let receiver = collections::root(ctx, "window.history");
    if !ctx.values_strict_equal(&obj, &receiver) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    if args.len() < 2 {
        return Err(ctx.make_error("TypeError", "Expected state and title"));
    }
    let state = match arg(args, 0) {
        Undefined => Null,
        v => clone::clone(ctx, Undefined, std::slice::from_ref(v))?,
    };
    let _host = enter_host(ctx);
    let location = main_location(ctx);
    let a = arg(args, 2);
    if !matches!(a, Null | Undefined) && !matches!(a,Value::Str(s) if s.is_empty()) {
        let u = resolve(ctx, a)?
            .ok_or_else(|| exception(ctx, "SecurityError", "Invalid history URL"))?;
        if location
            .current
            .borrow()
            .as_ref()
            .is_none_or(|old| old.origin() != u.origin() || old.scheme() != u.scheme())
        {
            return Err(exception(
                ctx,
                "SecurityError",
                "History URL must be same-origin",
            ));
        }
        location.current.replace(Some(u));
    }
    let href = location.href();
    let replace = op == "replaceState";
    location.record(ctx, &href, state, replace)?;
    record_history_change(href, replace);
    Ok(Undefined)
}
fn base_uri(ctx: &mut Ctx, doc: Value, _: &[Value]) -> Js {
    let base = document_url(ctx);
    if let Ok(el) = invoke(ctx, &doc, "querySelector", &[Value::str("base[href]")]) {
        if el.boolean_value(ctx) {
            if let Ok(value) = invoke(ctx, &el, "getAttribute", &[Value::str("href")]) {
                if let Ok(Some(u)) = url::parse(ctx, &[value, Value::str(&base)], false) {
                    return Ok(js_str(ctx, &u.href()));
                }
            }
        }
    }
    Ok(js_str(ctx, &base))
}
pub(crate) fn bind_page(ctx: &mut Ctx) -> Js<()> {
    let page = global(ctx, "__pageURL")?;
    let u = url::parse(ctx, &[page], true)?;
    let loc = main_location(ctx);
    let hostname = u.as_ref().map(Url::hostname).unwrap_or_default();
    loc.current.replace(u);
    let href = loc.href();
    let doc = global(ctx, "document")?;
    update_doc(ctx, &doc, &href)?;
    loc.entries.replace(vec![Entry {
        href: href.clone(),
        scroll: None,
    }]);
    loc.index.set(0);
    let (offset, length) = initial_history_position();
    loc.offset.set(offset);
    let history = collections::root(ctx, "window.history");
    ctx.member_set(&history, "length", Num(length as f64))?;
    let states = ctx.make_array(vec![Null]);
    ctx.set_realm_value_for_host(&ctx.global_this(), "history.states", states);
    loc.initial.replace(href);
    let name = js_str(ctx, &hostname);
    ctx.member_set(&doc, "domain", name)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let loc = Rc::new(Location::default());
    ctx.set_realm_resource_for_host(g, loc.clone());
    let location = loc.make(ctx)?;
    ctx.set_realm_value_for_host(g, "window.location", location);
    let doc = global(ctx, "document")?;
    for obj in [g, &doc] {
        let get = ctx.new_native_fn(
            "get location",
            0,
            Rc::new(|ctx, _, _| Ok(collections::root(ctx, "window.location"))),
        );
        let set = ctx.new_native_fn(
            "set location",
            1,
            Rc::new(|ctx, _, args| main_location(ctx).action(ctx, "href", args)),
        );
        ctx.define_accessor_value(obj, "location", Some(get), Some(set), true);
    }
    let get = ctx.new_native_fn(
        "get origin",
        0,
        Rc::new(|ctx, _, _| Ok(main_location(ctx).get(ctx, "origin"))),
    );
    ctx.define_accessor_value(g, "origin", Some(get), None, true);
    let get = ctx.new_native_fn("get baseURI", 0, Rc::new(base_uri));
    ctx.define_accessor_value(&doc, "baseURI", Some(get), None, true);
    let stream_open = ctx.member_get(&doc, "open")?;
    ctx.set_realm_value_for_host(g, "document.streamOpen", stream_open);
    let f = ctx.new_native_fn(
        "open",
        1,
        Rc::new(move |ctx, doc, args| {
            if args.is_empty() {
                let stream_open = ctx
                    .realm_value_for_host(&ctx.global_this(), "document.streamOpen")
                    .unwrap_or(Undefined);
                ctx.invoke(stream_open, doc, args)
            } else {
                open(ctx, doc, "document", args)
            }
        }),
    );
    ctx.member_set(&doc, "open", f)?;
    methods(ctx, g, &[("open", 1)], open)?;
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "History", None, true)?;
    let proto = prototype(ctx, "History")?;
    let h = ctx.new_object_with_proto(&proto);
    ctx.member_set(&h, "length", Num(1.))?;
    let get = ctx.new_native_fn(
        "scrollRestoration",
        0,
        Rc::new(|ctx, _, _| {
            let _host = enter_host(ctx);
            Ok(Value::str(if crate::manual_scroll_restoration() {
                "manual"
            } else {
                "auto"
            }))
        }),
    );
    let set = ctx.new_native_fn(
        "scrollRestoration",
        1,
        Rc::new(|ctx, _, args| {
            let _host = enter_host(ctx);
            if let Value::Str(mode) = arg(args, 0) {
                match mode.as_str() {
                    "auto" => crate::set_manual_scroll_restoration(false),
                    "manual" => crate::set_manual_scroll_restoration(true),
                    _ => {}
                }
            }
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(&h, "scrollRestoration", Some(get), Some(set), true);
    ctx.member_set(&h, "state", Null)?;
    ctx.set_realm_value_for_host(g, "window.history", h.clone());
    methods(
        ctx,
        &proto,
        &[("pushState", 2), ("replaceState", 2)],
        history,
    )?;
    noop(ctx, &proto, "back forward go")?;
    ctx.member_set(g, "history", h)?;
    bind_page(ctx)
}
