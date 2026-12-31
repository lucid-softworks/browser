//! DOM name validation and arena allocation for Document element factories.
use super::*;
mod attributes;
pub(super) use attributes::by_ns;
pub(super) mod document;
mod transfer;
pub(crate) use transfer::coerce_node;

const HTML: &str = "http://www.w3.org/1999/xhtml";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

fn valid_char(c: char) -> bool {
    !matches!(c, '>' | ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn valid_name(name: &str, local: bool) -> bool {
    name.starts_with(|c: char| {
        !c.is_ascii() || c.is_ascii_alphabetic() || c == '_' || (local && c == ':')
    }) && name.chars().all(valid_char)
}

fn exception(ctx: &mut Ctx, namespace: bool) -> Value {
    let (message, name) = if namespace {
        ("The namespace is not valid.", "NamespaceError")
    } else {
        (
            "The string contains invalid characters.",
            "InvalidCharacterError",
        )
    };
    let global = ctx.global_this();
    match ctx
        .member_get(&global, "DOMException")
        .and_then(|ctor| ctx.construct_value(ctor, &[Value::str(message), Value::str(name)]))
    {
        Ok(v) | Err(v) => v,
    }
}

fn text(ctx: &mut Ctx, value: Option<&Value>) -> Result<String, Value> {
    Ok(ctx
        .coerce_string(value.unwrap_or(&Value::Undefined))?
        .to_string())
}

#[derive(Clone)]
pub(super) struct Name {
    ns: Option<String>,
    qualified: String,
    prefix: Option<String>,
    local: String,
}

impl Name {
    fn decoded(self) -> Self {
        Self {
            ns: self.ns.map(|s| decode_lumen_string(&s)),
            prefix: self.prefix.map(|s| decode_lumen_string(&s)),
            local: decode_lumen_string(&self.local),
            qualified: decode_lumen_string(&self.qualified),
        }
    }

    fn extract(ctx: &mut Ctx, args: &[Value]) -> Result<Self, Value> {
        let ns = match args.first() {
            None | Some(Value::Null | Value::Undefined) => None,
            value => Some(text(ctx, value)?).filter(|v| !v.is_empty()),
        };
        let qualified = text(ctx, args.get(1))?;
        // Match the DOM's lenient prefix rules. Only the first colon splits
        // the name. A second colon can start the local part.
        let (prefix, local) = match qualified.split_once(':') {
            Some((p, l)) if !p.is_empty() && p.chars().all(valid_char) && valid_name(l, true) => {
                (Some(p), l)
            }
            None if valid_name(&qualified, false) => (None, qualified.as_str()),
            _ => return Err(exception(ctx, false)),
        };
        if (prefix.is_some() && ns.is_none())
            || (prefix == Some("xml") && ns.as_deref() != Some(XML))
            || ((qualified == "xmlns" || prefix == Some("xmlns")) != (ns.as_deref() == Some(XMLNS)))
        {
            return Err(exception(ctx, true));
        }
        Ok(Self {
            ns,
            prefix: prefix.map(str::to_owned),
            local: local.to_owned(),
            qualified,
        })
    }

    fn metadata(&self, ctx: &mut Ctx, element: bool) -> Result<Value, Value> {
        let obj = ctx.new_object_with_proto(&Value::Null);
        ctx.member_set(
            &obj,
            if element { "namespaceURI" } else { "namespace" },
            self.ns.as_ref().map_or(Value::Null, Value::str),
        )?;
        ctx.member_set(
            &obj,
            "prefix",
            self.prefix.as_ref().map_or(Value::Null, Value::str),
        )?;
        ctx.member_set(&obj, "localName", Value::str(&self.local))?;
        if element {
            ctx.member_set(&obj, "qualifiedName", Value::str(&self.qualified))?;
            ctx.member_set(
                &obj,
                "isHTML",
                Value::Bool(self.ns.as_deref() == Some(HTML)),
            )?;
        }
        Ok(obj)
    }
}

fn element_name(ctx: &mut Ctx, args: &[Value], namespaced: bool) -> Result<Name, Value> {
    let name = if namespaced {
        Name::extract(ctx, args)?
    } else {
        let qualified = text(ctx, args.first())?.to_ascii_lowercase();
        if qualified.contains('\0') || !valid_name(&qualified, false) {
            return Err(exception(ctx, false));
        }
        Name {
            ns: Some(HTML.into()),
            prefix: None,
            local: qualified.clone(),
            qualified,
        }
    };
    Ok(name)
}

pub(crate) fn create_inert(
    ctx: &mut Ctx,
    args: &[Value],
    namespaced: bool,
) -> Result<Value, Value> {
    let name = element_name(ctx, args, namespaced)?;
    allocate(ctx, name)
}

pub(crate) fn create(ctx: &mut Ctx, args: &[Value], namespaced: bool) -> Result<Value, Value> {
    // A plain ASCII tag needs one normalized string in the arena. Keep
    // qualified names and coercions on the full name-validation path.
    let (el, image) = match args.first() {
        Some(Value::Str(tag)) if !namespaced && tag.is_ascii() => {
            if tag.contains('\0') || !valid_name(tag, false) {
                return Err(exception(ctx, false));
            }
            let tag = tag.to_ascii_lowercase();
            let image = tag == "img";
            (allocate_element(ctx, tag, None, Value::Undefined)?, image)
        }
        _ => {
            let name = element_name(ctx, args, namespaced)?;
            let image = name.ns.as_deref() == Some(HTML) && name.local == "img";
            (allocate(ctx, name)?, image)
        }
    };
    if image {
        environment::media::init_image(ctx, &el)?;
    }
    Ok(el)
}

fn allocate(ctx: &mut Ctx, name: Name) -> Result<Value, Value> {
    // Ordinary HTML names are fully represented in the arena. Only names
    // whose namespace, case or prefix would be lost need an extra JS record.
    let plain = name.ns.as_deref() == Some(HTML)
        && name.prefix.is_none()
        && name.local.is_ascii()
        && !name.local.bytes().any(|b| b.is_ascii_uppercase());
    let meta = if plain {
        Value::Undefined
    } else {
        name.metadata(ctx, true)?
    };
    let mut tag = decode_lumen_string(&name.local);
    if name.ns.as_deref() == Some(HTML) {
        tag.make_ascii_lowercase()
    }
    allocate_element(ctx, tag, name.ns.filter(|ns| ns != HTML), meta)
}

fn allocate_element(
    ctx: &mut Ctx,
    tag: String,
    namespace: Option<String>,
    meta: Value,
) -> Result<Value, Value> {
    let state = host_state(ctx);
    let id = state.doc.borrow_mut().alloc(
        dom::NodeData::Element(dom::ElementData {
            tag,
            attrs: Default::default(),
            value: None,
            namespace,
        }),
        None,
    );
    if !matches!(meta, Value::Undefined) {
        let table = collections::root(ctx, "browser.names");
        ctx.member_set(&table, &id.0.to_string(), meta.clone())?;
    }
    wrappers::wrap_new(ctx, &state, id, &meta)
}

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    let validate = ctx.new_native_fn(
        "validateAndExtract",
        2,
        Rc::new(|ctx, _, args| Name::extract(ctx, args)?.metadata(ctx, false)),
    );
    set_host_value(ctx, "__validateAndExtractName", validate)?;
    document::install(ctx, global)?;
    attributes::factories(ctx, global)
}

/// A borrowed DOM method must resolve numeric node IDs in the receiver's
/// arena. Keep the pristine binding so a page wrapping the public method
/// can still call an original obtained from a same-origin frame.
pub(super) fn receiver_method(
    ctx: &mut Ctx,
    obj: &Value,
    method: &str,
) -> Result<Option<Value>, Value> {
    let token = ctx.member_get(obj, "__nodeRealmToken")?;
    if !token.boolean_value(ctx)
        || ctx.values_strict_equal(&token, &collections::root(ctx, "browser.nodeToken"))
    {
        return Ok(None);
    }
    let doc = if matches!(method, "createElement" | "createElementNS")
        || matches!(method, "createTreeWalker" | "createNodeIterator")
            && matches!(ctx.member_get(obj, "nodeType")?, Value::Num(9.))
    {
        obj.clone()
    } else {
        ctx.member_get(obj, "ownerDocument")?
    };
    let view = ctx.member_get(&doc, "defaultView")?;
    if !ctx
        .realm_value_for_host(&view, "browser.nodeToken")
        .is_some_and(|key| ctx.values_strict_equal(&key, &token))
    {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    Ok(ctx.realm_value_for_host(&view, method))
}

fn attribute_key(ctx: &mut Ctx, id: dom::NodeId, name: &str) -> String {
    let name = decode_lumen_string(name);
    attributes::qualified(ctx, id, &name).unwrap_or(name)
}

pub(super) fn install_attributes(
    ctx: &mut Ctx,
    proto: &Value,
    interfaces: &wrappers::Interfaces,
) -> Result<(), Value> {
    let realm = HandleRealm::current(ctx);
    for method in ["getAttribute", "hasAttribute", "setAttribute"] {
        let argc = if method == "setAttribute" { 2 } else { 1 };
        let f = ctx.new_native_fn(
            method,
            argc,
            Rc::new(move |ctx, obj, args| {
                if args.len() < argc {
                    return Err(ctx.make_error("TypeError", "Missing required attribute argument"));
                }
                let native = realm.index(ctx, &obj, NODE_HANDLE).map(|id| dom::NodeId(id as usize));
                let id = if let Some(id) = native {
                    id
                } else {
                    if let Some(method) = receiver_method(ctx, &obj, method)? {
                        return ctx.invoke(method, obj, args);
                    }
                    if !ctx.has_own_value(&obj, &Value::str("__node"))? {
                        return Err(ctx.make_error("TypeError", "Illegal invocation"));
                    }
                    let number = ctx.member_get(&obj, "__node")?;
                    wrappers::node_id(ctx, &number)
                        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?
                };
                let state = host_state(ctx);
                if !matches!(state.doc.borrow().get(id).data, dom::NodeData::Element(_)) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                let mut name = text(ctx, args.first())?;
                if method == "setAttribute" && (name.is_empty() || !name.chars().all(valid_char)) {
                    return Err(exception(ctx, false));
                }
                if native.is_some()
                    || matches!(ctx.member_get(&obj,"namespaceURI")?, Value::Str(ns) if &*ns==HTML)
                {
                    name.make_ascii_lowercase();
                }
                // Ordinary HTML attributes without reflection hooks need only
                // the common arena update (including observers and style caches).
                if native.is_some() && method == "setAttribute"
                    && matches!(name.as_str(), "class" | "style" | "title" | "hidden" | "lang" | "dir")
                    && matches!(&args[1], Value::Str(_))
                    && !state.attribute_names.borrow().contains_key(&id)
                {
                    let ordinary = {
                        let doc = state.doc.borrow();
                        let node = doc.get(id);
                        node.is_value.is_none() && matches!(&node.data, dom::NodeData::Element(e) if !e.tag.contains('-'))
                    };
                    if ordinary {
                        let value = ctx.coerce_string(&args[1])?;
                        style_query::set_dom_attribute(&state, id, name, decode_lumen_string(&value));
                        return Ok(Value::Undefined);
                    }
                }
                let key = attribute_key(ctx, id, &name);
                let old = {
                    let doc = state.doc.borrow();
                    let dom::NodeData::Element(e) = &doc.get(id).data else {
                        unreachable!()
                    };
                    if method == "hasAttribute" {
                        return Ok(Value::Bool(e.attrs.contains_key(&key)));
                    }
                    e.attrs.get(&key).map_or(Value::Null, |v| js_str(ctx, v))
                };
                if method == "getAttribute" {
                    return Ok(old);
                }
                let value = text(ctx, args.get(1))?;
                // DOMString coercion can run page code and replace the attribute.
                let key = if args[1].as_obj().is_some() {
                    attribute_key(ctx, id, &name)
                } else {
                    key
                };
                style_query::set_dom_attribute(&state, id, key, decode_lumen_string(&value));
                svg_interfaces::members::list_changed(ctx, &obj, &name)?;
                if name.starts_with("on") {
                    events::handlers::attribute(ctx, &obj, &name, Some(&value))?;
                }
                if name == "type" {
                    environment::input::selection(ctx, &obj)?;
                }
                if matches!(name.as_str(), "srcdoc" | "loading") {
                    attributes::frame_attribute_changed(ctx, &obj, id)?;
                }
                if name == "src" {
                    environment::mse::attach(ctx, &obj, id, &value)?;
                }
                if matches!(name.as_str(), "id" | "name") {
                    call_global_fn(ctx, "__documentNamedInvalidate", &[]);
                }
                if name.starts_with("aria-")
                    || matches!(name.as_str(), "popovertarget" | "commandfor")
                {
                    call_global_fn(
                        ctx,
                        "__aomNoteAttrChange",
                        &[obj.clone(), Value::str(&name)],
                    );
                }
                if matches!(ctx.member_get(&obj, "__ceUpgraded")?, Value::Bool(true)) {
                    call_global_fn(
                        ctx,
                        "__ceNoteAttrChange",
                        &[obj, Value::str(name), old, Value::from_string(value)],
                    );
                }
                Ok(Value::Undefined)
            }),
        );
        ctx.set_realm_value_for_host(&ctx.global_this(), method, f.clone());
        interfaces.builtin(ctx, proto, method, f)?;
    }
    attributes::install(ctx, proto, interfaces)
}

fn document_nodes(ctx: &mut Ctx, doc: &Value) -> Result<(), Value> {
    for name in ["body", "head", "documentElement"] {
        let getter = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, _, _| {
                let state = host_state(ctx);
                let id = {
                    let doc = state.doc.borrow();
                    if name == "documentElement" {
                        doc.get(doc.root())
                            .children
                            .iter()
                            .copied()
                            .find(|&n| matches!(doc.get(n).data, dom::NodeData::Element(_)))
                    } else {
                        find_by_tag(&doc, doc.root(), name)
                    }
                };
                match id {
                    Some(id) => document::wrap(ctx, id),
                    None => Ok(Value::Null),
                }
            }),
        );
        ctx.define_accessor_value(doc, name, Some(getter), None, true);
    }
    let get = host_get(ctx, "__titleText");
    let set = ctx.new_native_fn(
        "set title",
        1,
        Rc::new(|ctx, _, args| {
            let value = match args.first() {
                None | Some(Value::Null | Value::Undefined) => Value::str(""),
                v => Value::from_string(text(ctx, v)?),
            };
            let state = host_state(ctx);
            let existing = {
                let d = state.doc.borrow();
                d.title_element()
            };
            let title = if let Some(id) = existing {
                Value::Num(id.0 as f64)
            } else {
                let mut rv = NativeReturn::default();
                prim_create_element(ctx, NativeArgs::new(&[Value::str("title")]), &mut rv);
                let id = rv.finish()?;
                let parent = {
                    let d = state.doc.borrow();
                    find_by_tag(&d, d.root(), "head").or_else(|| {
                        d.get(d.root())
                            .children
                            .iter()
                            .copied()
                            .find(|n| matches!(d.get(*n).data, dom::NodeData::Element(_)))
                    })
                };
                if let Some(parent) = parent {
                    prim_append_child(
                        ctx,
                        NativeArgs::new(&[Value::Num(parent.0 as f64), id.clone()]),
                        &mut NativeReturn::default(),
                    );
                }
                id
            };
            prim_set_text_content(
                ctx,
                NativeArgs::new(&[title, value]),
                &mut NativeReturn::default(),
            );
            Ok(Value::Undefined)
        }),
    );
    ctx.define_accessor_value(doc, "title", Some(get), Some(set), true);
    for name in [
        "createTextNode",
        "createComment",
        "createDocumentFragment",
        "createCDATASection",
    ] {
        let factory = ctx.new_native_fn(
            name,
            if name == "createDocumentFragment" {
                0
            } else {
                1
            },
            Rc::new(move |ctx, _, args| {
                let node = match name {
                    "createDocumentFragment" => dom::NodeData::DocumentFragment,
                    "createCDATASection" => {
                        let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
                        return Err(ctx.construct_value(
                            ctor,
                            &[
                                Value::str("This DOM method is only valid on XML documents."),
                                Value::str("NotSupportedError"),
                            ],
                        )?);
                    }
                    _ => {
                        let data = match args.first() {
                            None | Some(Value::Null | Value::Undefined) => String::new(),
                            Some(v) => decode_lumen_string(&ctx.coerce_string(v)?),
                        };
                        if name == "createTextNode" {
                            dom::NodeData::Text(data)
                        } else {
                            dom::NodeData::Comment(data)
                        }
                    }
                };
                let state = host_state(ctx);
                let id = state.doc.borrow_mut().alloc(node, None);
                wrappers::wrap_new(ctx, &state, id, &Value::Undefined)
            }),
        );
        ctx.member_set(doc, name, factory)?;
    }
    Ok(())
}
