//! Per-realm navigation. A prewarmed realm binds its actual page URL just
//! before first use. Fragment traversal never sends a second host request.
use super::*;
use wurl::Url;

#[derive(Default)]
struct Location {
    current: RefCell<Option<Url>>,
    initial: RefCell<String>,
    detached: Option<lumen::embed::WeakObject>,
}
fn main_location(ctx: &Ctx) -> Rc<Location> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("window location")
}
fn emit(ctx: &mut Ctx, class: &str, kind: &str, dict: Value) -> Js {
    let ctor = global(ctx, class)?;
    let event = ctx.construct_value(ctor, &[Value::str(kind), dict])?;
    call(ctx, "dispatchEvent", &[event])
}
fn notify(ctx: &mut Ctx, old: &str, new: &str) -> Js<()> {
    let history = global(ctx, "history")?;
    let state = ctx.member_get(&history, "state")?;
    let dict = object(ctx, &[("state", state)])?;
    emit(ctx, "PopStateEvent", "popstate", dict)?;
    let dict = object(
        ctx,
        &[("oldURL", Value::str(old)), ("newURL", Value::str(new))],
    )?;
    let f = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, dict, _| emit(ctx, "HashChangeEvent", "hashchange", dict)),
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
pub(crate) fn traverse_fragment(ctx: &mut Ctx, target: &str) -> Js {
    let _host = enter_host(ctx);
    let location = main_location(ctx);
    let old = location.href();
    let value = js_str(ctx, target);
    let Some(url) = resolve(ctx, &value)? else {
        return Ok(Bool(false));
    };
    let href = url.href();
    if !fragment_change(&old, &href) {
        return Ok(Bool(false));
    }
    location.current.replace(Some(url));
    notify(ctx, &old, &href)?;
    Ok(Bool(true))
}
fn update_doc(ctx: &mut Ctx, doc: &Value, href: &str) -> Js<()> {
    let href = js_str(ctx, href);
    ctx.member_set(doc, "URL", href.clone())?;
    ctx.member_set(doc, "documentURI", href)
}
impl Location {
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
                notify(ctx, &old, &href)?;
            }
        }
        let top = global(ctx, "top")?;
        if !top.boolean_value(ctx) || ctx.values_strict_equal(&top, &ctx.global_this()) {
            set_pending_navigation(href, !mail && matches!(op, "replace" | "reload"));
        }
        Ok(Undefined)
    }
    fn action(&self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let url = match op {
            "toString" => return Ok(self.get(ctx, "href")),
            "reload" if self.detached.is_some() => return Ok(Undefined),
            "reload" => self.current.borrow().clone(),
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
            let set = (matches!(name, "href" | "hash")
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
    if op == "document" && args.is_empty() {
        return global(ctx, "document");
    }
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
        v => v.clone(),
    };
    ctx.member_set(&obj, "state", state)?;
    if op == "pushState" {
        let n = ctx.member_get(&obj, "length")?;
        let n = ctx.coerce_number(&n)?;
        ctx.member_set(&obj, "length", Num(n + 1.))?;
    }
    let a = arg(args, 2);
    if !matches!(a, Null | Undefined) && !matches!(a,Value::Str(s) if s.is_empty()) {
        if let Some(u) = resolve(ctx, a)? {
            main_location(ctx).current.replace(Some(u));
        }
    }
    Ok(Undefined)
}
fn base_uri(ctx: &mut Ctx, doc: Value, _: &[Value]) -> Js {
    let base = main_location(ctx).initial.borrow().clone();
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
    let f = ctx.new_native_fn(
        "open",
        1,
        Rc::new(|ctx, doc, args| open(ctx, doc, "document", args)),
    );
    ctx.member_set(&doc, "open", f)?;
    methods(ctx, g, &[("open", 1)], open)?;
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "History", None, true)?;
    let proto = prototype(ctx, "History")?;
    let h = ctx.new_object_with_proto(&proto);
    ctx.member_set(&h, "length", Num(1.))?;
    ctx.member_set(&h, "scrollRestoration", Value::str("auto"))?;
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
