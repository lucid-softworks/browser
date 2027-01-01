//! HTML content attribute reflection. Each realm shares native accessor functions
//! across all wrappers of the same tag. Only the static schema lives off heap.
use super::*;
use Kind::*;
use Value::{Bool, Null, Num, Undefined};
mod table;
pub(super) mod tokens;

type Js<T = Value> = Result<T, Value>;
const HTML: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy)]
struct Attr(&'static str, &'static str, Kind);

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Hidden,
    Draggable,
    FrameUrl,
    FrameDoc,
    OptionValue,
    OptionText,
    Natural,
    ImageSize,
    NullToEmpty,
    Flag,
    Nonce,
    Url,
    Action,
    LinkPart,
    Signed(i32),
    TabIndex,
    NonNegative,
    Unsigned(u32),
    Canvas(u32),
    Positive(u32),
    Fallback(u32),
    Clamped(u32, u32),
    Meter,
    PositiveFloat,
    // Canonical keywords and the missing and invalid value defaults.
    Keywords(
        &'static [&'static str],
        Option<&'static str>,
        Option<&'static str>,
    ),
}

// HTML accepts a numeric prefix, including trailing junk. An incomplete
// exponent ends the prefix at the last digit of the mantissa.
fn number(input: &str, float: bool) -> Option<f64> {
    let s = input.trim_start_matches([' ', '\t', '\r', '\n', '\x0c']);
    let bytes = s.as_bytes();
    let mut i = usize::from(s.starts_with(['+', '-']));

    let digits = |i: &mut usize| {
        let old = *i;
        while bytes.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i != old
    };
    let mut valid = digits(&mut i);
    if float && bytes.get(i) == Some(&b'.') {
        i += 1;
        valid |= digits(&mut i);
    }
    if !valid {
        return None;
    }
    if float && matches!(bytes.get(i), Some(b'e' | b'E')) {
        let exp = i;
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            i = exp;
        }
    }
    let n = s[..i].parse::<f64>().ok()?;
    if !float && n == 0. {
        return Some(0.);
    }
    (!float || n.is_finite()).then_some(n)
}

// Only the first HTML summary child of a details element gets a default
// tab stop. Read the current arena order without materializing sibling wrappers.
fn tab_index(ctx: &mut Ctx, id: dom::NodeId, ns: &Value) -> Value {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let node = doc.get(id);
    let dom::NodeData::Element(el) = &node.data else {
        return Num(-1.);
    };
    let is_html = |id: dom::NodeId, tag: &str| matches!(&doc.get(id).data,dom::NodeData::Element(e) if e.namespace.as_deref().unwrap_or(HTML)==HTML && e.tag==tag);
    let Value::Str(ns) = ns else { return Num(-1.) };
    let focusable = match &**ns {
        HTML => match el.tag.as_str() {
            "a" | "area" | "button" | "frame" | "iframe" | "input" | "object" | "select"
            | "textarea" => true,
            "summary" => node.parent.is_some_and(|parent| {
                is_html(parent, "details")
                    && doc
                        .get(parent)
                        .children
                        .iter()
                        .copied()
                        .find(|&child| is_html(child, "summary"))
                        == Some(id)
            }),
            _ => false,
        },
        "http://www.w3.org/2000/svg" | "http://www.w3.org/1998/Math/MathML" => el.tag == "a",
        _ => false,
    };
    Num(if focusable { 0. } else { -1. })
}

fn receiver(ctx: &mut Ctx, obj: &Value) -> Js<dom::NodeId> {
    let value = ctx.member_get(obj, "__node")?;
    wrappers::node_id(ctx, &value)
        .filter(|id| {
            matches!(
                host_state(ctx).doc.borrow().get(*id).data,
                dom::NodeData::Element(_)
            )
        })
        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))
}

pub(crate) fn checked_receiver(ctx: &mut Ctx, obj: &Value, class: &str) -> Js<dom::NodeId> {
    let id = receiver(ctx, obj)?;
    if ctx.has_own_value(obj, &Value::str("__node"))?
        && matches!(&host_state(ctx).doc.borrow().get(id).data, dom::NodeData::Element(e)
            if class == "Element" || (e.namespace.as_deref().unwrap_or(HTML) == HTML
                && (class == "HTMLElement" || wrappers::html_interface(&e.tag) == class)))
    {
        Ok(id)
    } else {
        Err(ctx.make_error("TypeError", "Illegal invocation"))
    }
}

pub(super) fn root(ctx: &Ctx, key: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), key)
        .expect("HTML reflection intrinsic")
}

fn resolve(ctx: &mut Ctx, input: &str) -> Js<Option<wurl::Url>> {
    let page = crate::environment::location::document_url(ctx);
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let base = wurl::Url::parse(&primitives::document_base_url(&doc, &page)).ok();
    let encoding = doc.source_encoding.unwrap_or("UTF-8");
    Ok(wurl::Url::parse_in_document(input, base.as_ref(), encoding).ok())
}

// Compute each exposed value from the current attributes. Clamping must not
// overwrite the supplied values when the range subsequently widens.
fn meter(el: &dom::ElementData, attr: &str) -> f64 {
    let read = |name: &str| el.attrs.get(name).and_then(|s| number(s, true));
    let min = read("min").unwrap_or(0.);
    let max = read("max").unwrap_or(1.).max(min);
    let low = || read("low").unwrap_or(min).clamp(min, max);
    match attr {
        "min" => min,
        "max" => max,
        "low" => low(),
        "high" => read("high").unwrap_or(max).clamp(low(), max),
        "optimum" => read("optimum").unwrap_or(min.midpoint(max)).clamp(min, max),
        _ => read("value").unwrap_or(0.).clamp(min, max),
    }
}

/// Collect the current descendant text before collapsing HTML spaces, so
/// boundaries between adjacent text nodes do not introduce extra spaces.
pub(crate) fn option_text(ctx: &mut Ctx, id: dom::NodeId) -> Js {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let mut pending = doc.get(id).children.clone();
    pending.reverse();
    let mut text = String::new();
    while let Some(node) = pending.pop() {
        let child = doc.get(node);
        match &child.data {
            dom::NodeData::Text(s) | dom::NodeData::Cdata(s) => text.push_str(s),
            dom::NodeData::Element(e) => {
                if matches!(e.tag.as_str(), "img" | "script") {
                    // The arena stores both HTML and explicit null namespaces
                    // as None. Creation metadata distinguishes the latter.
                    let meta = creation::document::metadata(ctx, node)?;
                    let null_ns = meta.as_obj().is_some()
                        && matches!(ctx.member_get(&meta, "namespaceURI")?, Null);
                    let ns = e.namespace.as_deref().unwrap_or(HTML);
                    if (ns == HTML && !null_ns)
                        || (ns == "http://www.w3.org/2000/svg" && e.tag == "script")
                    {
                        continue;
                    }
                }
                pending.extend(child.children.iter().rev().copied());
            }
            _ => {}
        }
    }
    Ok(js_str(
        ctx,
        &text.split_ascii_whitespace().collect::<Vec<_>>().join(" "),
    ))
}

fn get(ctx: &mut Ctx, obj: Value, Attr(name, attr, kind): Attr, class: &str) -> Js {
    let id = checked_receiver(ctx, &obj, class)?;
    let raw = match &host_state(ctx).doc.borrow().get(id).data {
        dom::NodeData::Element(el) => el.attrs.get(attr).cloned(),
        _ => None,
    };
    let s = raw.as_deref().unwrap_or_default();
    let integer = || number(s, false);
    let signed = || integer().filter(|x| (i32::MIN as f64..=i32::MAX as f64).contains(x));
    let unsigned =
        |min: f64, default: u32| Num(signed().filter(|n| *n >= min).unwrap_or(default as f64));
    Ok(match kind {
        Hidden if s.eq_ignore_ascii_case("until-found") => Value::str("until-found"),
        Hidden => Bool(raw.is_some()),
        Draggable if s.eq_ignore_ascii_case("false") => Bool(false),
        Draggable if s.eq_ignore_ascii_case("true") => Bool(true),
        Draggable => {
            let state = host_state(ctx);
            let doc = state.doc.borrow();
            Bool(
                matches!(&doc.get(id).data,dom::NodeData::Element(el) if el.tag=="img" || (el.tag=="a" && el.attrs.contains_key("href"))),
            )
        }
        Natural | ImageSize => {
            let state = host_state(ctx);
            let width = attr == "width";
            if matches!(kind, ImageSize) {
                forced_layout::ensure_layout_fresh(&state);
                if let Some(&(_, _, w, h)) = state.layout_rects.borrow().get(&id.0) {
                    let size = if width { w } else { h };
                    if size != 0. {
                        return Ok(Num(size.round() as f64));
                    }
                }
                // A zero-sized frame or a pending image may have no layout
                // rectangle yet. Honor definite CSS dimensions before the
                // reflected attribute or the decoded intrinsic size.
                if let Some(px) = style_query::with_computed_style(&state, id, |cs| {
                    cs.filter(|cs| !cs.display_none).and_then(|cs| {
                        if width {
                            cs.width
                        } else {
                            cs.height
                        }
                    })
                }) {
                    return Ok(Num(px.max(0.).round() as f64));
                }
                if !s.is_empty() {
                    return Ok(unsigned(0., 0));
                }
            }
            // A viewBox-only SVG supplies an aspect ratio, not a natural
            // pixel size. The engine's internal raster is a layout sample.
            if let Some(sizing) = state.vector_ratios.borrow().get(&id) {
                let px = match *sizing {
                    layout::VectorSizing::RatioOnly(_) => None,
                    layout::VectorSizing::FallbackRatio {
                        width: w,
                        height: h,
                        ..
                    } => Some(if width { w } else { h }),
                    layout::VectorSizing::NoRatio {
                        width: w,
                        height: h,
                    } => {
                        if width {
                            w
                        } else {
                            h
                        }
                    }
                };
                return Ok(Num(px.unwrap_or_default() as f64));
            }
            let (w, h) = state
                .image_natural
                .borrow()
                .get(&id.0)
                .copied()
                .unwrap_or_default();
            Num((if width { w } else { h }) as u32 as f64)
        }
        OptionValue if raw.is_some() => js_str(ctx, s),
        OptionText | OptionValue => option_text(ctx, id)?,
        Text | NullToEmpty | FrameDoc => js_str(ctx, s),
        Nonce => {
            let slot = ctx.invoke(root(ctx, "nonce.get"), root(ctx, "nonce.map"), &[obj])?;
            if matches!(slot, Undefined) {
                js_str(ctx, s)
            } else {
                slot
            }
        }
        Flag => Bool(raw.is_some()),
        Url | FrameUrl if raw.is_none() => Value::str(""),
        Url | FrameUrl | Action => {
            let value = resolve(ctx, s)?.map_or_else(|| s.to_owned(), |url| url.href());
            js_str(ctx, &value)
        }
        LinkPart => {
            let parsed = if raw.is_some() {
                resolve(ctx, s)?
            } else {
                None
            };
            match parsed {
                Some(url) => js_str(ctx, &url::component(&url, name)),
                None => Value::str(match name {
                    "protocol" => ":",
                    "origin" => "null",
                    _ => "",
                }),
            }
        }
        TabIndex => match signed() {
            Some(n) => Num(n),
            None => {
                let ns = ctx.member_get(&obj, "namespaceURI")?;
                tab_index(ctx, id, &ns)
            }
        },
        Signed(default) => Num(signed().unwrap_or(default as f64)),
        NonNegative => Num(signed().filter(|n| *n >= 0.).unwrap_or(-1.)),
        Unsigned(d) | Canvas(d) => unsigned(0., d),
        Positive(d) | Fallback(d) => unsigned(1., d),
        Clamped(min, max) => Num(integer()
            .filter(|n| *n >= 0.)
            .map_or(1., |x| x.clamp(min as f64, max as f64))),
        Meter => {
            let state = host_state(ctx);
            let doc = state.doc.borrow();
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                unreachable!()
            };
            Num(meter(el, attr))
        }
        PositiveFloat => Num(number(s, true).filter(|x| *x > 0.).unwrap_or(1.)),
        Keywords(keys, missing, invalid) => {
            let keyword = match raw.as_deref() {
                None => missing,
                Some("") if name == "preload" => Some("auto"),
                Some(value) => keys
                    .iter()
                    .copied()
                    .find(|key| key.eq_ignore_ascii_case(value))
                    .or(invalid),
            };
            keyword.map_or(Null, Value::str)
        }
    })
}

fn set(ctx: &mut Ctx, obj: Value, Attr(name, attr, kind): Attr, class: &str, v: &Value) -> Js {
    let id = checked_receiver(ctx, &obj, class)?;
    let string = |ctx: &mut Ctx| {
        ctx.coerce_string(v)
            .map(|s| primitives::decode_lumen_string(&s))
    };
    let state = host_state(ctx);
    let value = match kind {
        Hidden | Draggable => {
            // Preserve custom element reactions while ignoring page overrides.
            let key = Value::str(attr);
            let truthy = v.boolean_value(ctx);
            if matches!(kind, Hidden) && !truthy {
                return ctx.invoke(root(ctx, "reflection.remove"), obj, &[key]);
            }
            let value = match kind {
                Draggable => {
                    if truthy {
                        "true"
                    } else {
                        "false"
                    }
                }
                _ if matches!(v,Value::Str(s) if s.eq_ignore_ascii_case("until-found")) => {
                    "until-found"
                }
                _ => "",
            };
            return ctx.invoke(root(ctx, "reflection.set"), obj, &[key, Value::str(value)]);
        }
        Flag if v.boolean_value(ctx) => String::new(),
        Flag => {
            style_query::remove_dom_attribute(&state, id, attr.into());
            return Ok(Undefined);
        }
        Keywords(_, None, _) if matches!(v, Null | Undefined) => {
            style_query::remove_dom_attribute(&state, id, attr.into());
            return Ok(Undefined);
        }
        NullToEmpty if matches!(v, Null) => String::new(),
        Nonce => {
            let value = Value::Str(ctx.coerce_string(v)?.into());
            ctx.invoke(
                root(ctx, "nonce.set"),
                root(ctx, "nonce.map"),
                &[obj, value],
            )?;
            return Ok(Undefined);
        }
        LinkPart => {
            if name == "origin" {
                return Ok(Undefined);
            }
            let value = string(ctx)?;
            let href = get(ctx, obj.clone(), Attr("href", "href", Url), class)?;
            let Ok(mut url) = wurl::Url::parse(&href.to_rust_string_lossy(ctx)) else {
                return Ok(Undefined);
            };
            if name == "search" {
                url.set_search(&value, host_state(ctx).doc.borrow().source_encoding);
            } else {
                url.set(name, &value);
            }
            url.href()
        }
        OptionText => {
            let text = Value::str(ctx.coerce_string(v)?);
            ctx.member_set(&obj, "textContent", text)?;
            return Ok(Undefined);
        }
        Text | NullToEmpty | Url | Action | FrameDoc | FrameUrl | OptionValue | Keywords(..) => {
            string(ctx)?
        }
        Meter | PositiveFloat => {
            let n = ctx.coerce_number(v)?;
            if matches!(kind, Meter) && !n.is_finite() {
                return Err(ctx.make_error("TypeError", "Expected a finite meter value"));
            }
            if matches!(kind, PositiveFloat) && (n <= 0. || n.is_nan()) {
                return Ok(Undefined);
            }
            ctx.coerce_string(&Num(if n.is_finite() { n } else { 0. }))?
                .to_string()
        }
        _ => {
            // ToUint32 truncates before wrapping modulo 2^32. NaN casts to zero.
            let n = ctx.coerce_number(v)?.trunc().rem_euclid(4294967296.) as u32;
            let large = n > i32::MAX as u32;
            match kind {
                NonNegative if large => return index_error(ctx),
                Positive(_) if n == 0 => return index_error(ctx),
                TabIndex | Signed(_) => (n as i32).to_string(),
                Fallback(d) if n == 0 => d.to_string(),
                Positive(d) | Unsigned(d) | Canvas(d) | Fallback(d) if large => d.to_string(),
                ImageSize if large => "0".into(),
                Clamped(..) if large => "1".into(),
                _ => n.to_string(),
            }
        }
    };
    if (attr == "src"
        && matches!(&state.doc.borrow().get(id).data,dom::NodeData::Element(el) if matches!(el.tag.as_str(), "audio" | "video")))
        || (attr == "type"
            && matches!(&state.doc.borrow().get(id).data,dom::NodeData::Element(el) if el.tag=="input"))
    {
        return ctx.invoke(
            root(ctx, "reflection.set"),
            obj,
            &[Value::str(attr), Value::from_string(value)],
        );
    }
    let resized = matches!(kind, Canvas(_))
        && get(ctx, obj.clone(), Attr(name, attr, kind), class)?.as_num_opt()
            != value.parse::<f64>().ok();
    style_query::set_dom_attribute(&state, id, attr.into(), value);
    if matches!(kind, FrameUrl | FrameDoc)
        || (attr == "loading"
            && matches!(&state.doc.borrow().get(id).data,dom::NodeData::Element(e) if e.tag=="iframe"))
    {
        let global = ctx.global_this();
        let load = host_get(ctx, "__loadFrameEl");
        if load.is_callable() {
            if matches!(kind, FrameUrl) {
                ctx.member_set(&obj, "__frameLoadedKey", Undefined)?;
                ctx.member_set(&obj, "__cwinReal", Undefined)?;
            }
            if ctx.member_get(&obj, "isConnected")?.boolean_value(ctx) {
                ctx.invoke(load, global, &[obj])?;
            }
        }
    } else if matches!(kind, Canvas(_)) {
        crate::environment::canvas::reset_bitmap(ctx, &obj, resized)?;
        let canvas = ctx.member_get(&obj, "__ctx2d")?;
        if canvas.as_obj().is_some() {
            let list = ctx.member_get(&canvas, "__list")?;
            if list.as_obj().is_some() {
                ctx.member_set(&list, "length", Num(0.))?;
            }
        }
    }
    Ok(Undefined)
}

fn index_error(ctx: &mut Ctx) -> Js {
    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
    Err(ctx.construct_value(
        ctor,
        &[
            Value::str("Index or size outside the allowed range"),
            Value::str("IndexSizeError"),
        ],
    )?)
}

fn accessors(ctx: &Ctx, spec: Attr, class: &'static str) -> (Value, Value) {
    let name = spec.0;
    let getter = ctx.new_native_fn(
        &format!("get {name}"),
        0,
        Rc::new(move |ctx, obj, _| get(ctx, obj, spec, class)),
    );
    let setter = ctx.new_native_fn(
        &format!("set {name}"),
        1,
        Rc::new(move |ctx, obj, args| {
            set(ctx, obj, spec, class, args.first().unwrap_or(&Undefined))
        }),
    );
    (getter, setter)
}

// Store lazy per-wrapper state off the JS object, including for sealed nodes.
pub(crate) fn wrapper_state(ctx: &mut Ctx, obj: &Value) -> Js {
    let map = root(ctx, "browser.wrapperState");
    let state = ctx.invoke(
        root(ctx, "nonce.get"),
        map.clone(),
        std::slice::from_ref(obj),
    )?;
    if !matches!(state, Undefined) {
        return Ok(state);
    }
    let state = ctx.new_object_with_proto(&Null);
    ctx.invoke(root(ctx, "nonce.set"), map, &[obj.clone(), state.clone()])?;
    Ok(state)
}

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Js<()> {
    let weak = ctx.member_get(global, "WeakMap")?;
    let state = ctx.construct_value(weak.clone(), &[])?;
    ctx.set_realm_value_for_host(global, "browser.wrapperState", state);
    let map = ctx.construct_value(weak, &[])?;
    for (key, method) in [("nonce.get", "get"), ("nonce.set", "set")] {
        let f = ctx.member_get(&map, method)?;
        ctx.set_realm_value_for_host(global, key, f);
    }
    ctx.set_realm_value_for_host(global, "nonce.map", map);
    Ok(())
}

pub(super) fn globals(ctx: &mut Ctx, element: &Value, html: &Value) -> Js<()> {
    let global = ctx.global_this();
    for (key, name) in [
        ("reflection.set", "setAttribute"),
        ("reflection.remove", "removeAttribute"),
    ] {
        let method = ctx.member_get(element, name)?;
        ctx.set_realm_value_for_host(&global, key, method);
    }
    // One representative per interface. Sibling tags such as td and th
    // share the same prototype and attribute schema.
    for tag in [
        "a", "q", "data", "time", "br", "hr", "pre", "ol", "ul", "li", "dl", "menu", "dir", "form",
        "fieldset", "legend", "caption", "label", "input", "button", "select", "optgroup",
        "option", "textarea", "output", "map", "slot", "progress", "meter", "img", "iframe",
        "embed", "object", "param", "video", "audio", "source", "track", "canvas", "area", "base",
        "link", "meta", "style", "script", "ins", "details", "dialog", "table", "col", "tbody",
        "tr", "td", "marquee", "frame", "font",
    ] {
        let class = wrappers::html_interface(tag);
        debug_assert_ne!(class, "HTMLElement");
        let ctor = ctx.member_get(&global, class)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        for &spec in table::attributes(tag) {
            let (get, set) = accessors(ctx, spec, class);
            ctx.define_accessor_value(
                &proto,
                spec.0,
                Some(get),
                (!matches!(spec.2, Natural)).then_some(set),
                true,
            );
        }
    }
    let template = ctx.member_get(&global, "HTMLTemplateElement")?;
    let template = ctx.member_get(&template, "prototype")?;
    for spec in [
        Attr(
            "shadowRootMode",
            "shadowrootmode",
            Keywords(&["open", "closed"], Some(""), Some("")),
        ),
        Attr("shadowRootDelegatesFocus", "shadowrootdelegatesfocus", Flag),
        Attr("shadowRootClonable", "shadowrootclonable", Flag),
        Attr("shadowRootSerializable", "shadowrootserializable", Flag),
    ] {
        let (get, set) = accessors(ctx, spec, "HTMLTemplateElement");
        ctx.define_accessor_value(&template, spec.0, Some(get), Some(set), true);
    }
    for &spec in table::GLOBALS {
        let (target, class) = match spec.0 {
            "nonce" | "autofocus" | "tabIndex" => (element, "Element"),
            _ => (html, "HTMLElement"),
        };
        let (get, set) = accessors(ctx, spec, class);
        ctx.define_accessor_value(target, spec.0, Some(get), Some(set), true);
    }
    Ok(())
}
