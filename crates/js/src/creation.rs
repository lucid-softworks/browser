//! DOM name validation and arena allocation for Document element factories.
use super::*;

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

struct Name {
    ns: Option<String>,
    qualified: String,
    prefix: Option<String>,
    local: String,
}

impl Name {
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

fn create(ctx: &mut Ctx, args: &[Value], namespaced: bool) -> Result<Value, Value> {
    let name = if namespaced {
        Name::extract(ctx, args)?
    } else {
        let qualified = text(ctx, args.first())?.to_ascii_lowercase();
        if !valid_name(&qualified, false) {
            return Err(exception(ctx, false));
        }
        Name {
            ns: Some(HTML.into()),
            prefix: None,
            local: qualified.clone(),
            qualified,
        }
    };
    let global = ctx.global_this();
    let meta = name.metadata(ctx, true)?;
    let mut tag = decode_lumen_string(&name.local);
    if name.ns.as_deref() == Some(HTML) {
        tag.make_ascii_lowercase()
    }
    let id = host_state(ctx).doc.borrow_mut().alloc(
        dom::NodeData::Element(dom::ElementData {
            tag,
            attrs: Default::default(),
            value: None,
            namespace: name.ns.filter(|ns| ns != HTML),
        }),
        None,
    );
    let table = ctx
        .realm_value_for_host(&global, "browser.names")
        .expect("document name table");
    ctx.member_set(&table, &id.0.to_string(), meta.clone())?;
    wrappers::wrap(ctx, Value::Undefined, &[Value::Num(id.0 as f64), meta])
}

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    let validate = ctx.new_native_fn(
        "validateAndExtract",
        2,
        Rc::new(|ctx, _, args| Name::extract(ctx, args)?.metadata(ctx, false)),
    );
    ctx.member_set(global, "__validateAndExtractName", validate)?;
    let valid = ctx.new_native_fn(
        "isValidName",
        1,
        Rc::new(|ctx, _, args| Ok(Value::Bool(valid_name(&text(ctx, args.first())?, false)))),
    );
    ctx.member_set(global, "__validName", valid)?;
    let install = ctx.new_native_fn(
        "__installFactories",
        5,
        Rc::new(|ctx, _, args| {
            let [doc, names, token, replace, lookup] = args else {
                return Err(ctx.make_error("TypeError", "Missing document factory state"));
            };
            let global = ctx.global_this();
            ctx.set_realm_value_for_host(&global, "browser.names", names.clone());
            ctx.set_realm_value_for_host(&global, "browser.attributeKey", lookup.clone());
            ctx.set_realm_value_for_host(&global, "browser.nodeToken", token.clone());
            ctx.set_realm_value_for_host(&global, "browser.replaceData", replace.clone());
            document_nodes(ctx, doc)?;
            for (key, ns) in [("createElement", false), ("createElementNS", true)] {
                let factory = ctx.new_native_fn(
                    key,
                    if ns { 2 } else { 1 },
                    Rc::new(move |ctx, _, args| create(ctx, args, ns)),
                );
                ctx.member_set(doc, key, factory)?;
            }
            Ok(Value::Undefined)
        }),
    );
    ctx.member_set(global, "__installFactories", install)
}

/// Ordinary attributes live directly in the arena. Only elements with an
/// existing NamedNodeMap can have private keys for colliding qualified names.
fn attribute_key(ctx: &mut Ctx, obj: &Value, name: &str) -> Result<String, Value> {
    let global = ctx.global_this();
    let lookup = ctx
        .realm_value_for_host(&global, "browser.attributeKey")
        .expect("attribute lookup");
    match ctx.invoke(lookup, Value::Undefined, &[obj.clone(), Value::str(name)])? {
        Value::Str(key) => Ok(decode_lumen_string(&key)),
        _ => Ok(decode_lumen_string(name)),
    }
}

pub(super) fn install_attributes(
    ctx: &mut Ctx,
    proto: &Value,
    interfaces: &wrappers::Interfaces,
) -> Result<(), Value> {
    for method in ["getAttribute", "hasAttribute", "setAttribute"] {
        let argc = if method == "setAttribute" { 2 } else { 1 };
        let f = ctx.new_native_fn(
            method,
            argc,
            Rc::new(move |ctx, obj, args| {
                if args.len() < argc {
                    return Err(ctx.make_error("TypeError", "Missing required attribute argument"));
                }
                let number = ctx.member_get(&obj, "__node")?;
                let id = wrappers::node_id(ctx, &number)
                    .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                let state = host_state(ctx);
                if !matches!(state.doc.borrow().get(id).data, dom::NodeData::Element(_)) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                let mut name = text(ctx, args.first())?;
                if method == "setAttribute" && (name.is_empty() || !name.chars().all(valid_char)) {
                    return Err(exception(ctx, false));
                }
                if matches!(ctx.member_get(&obj,"namespaceURI")?, Value::Str(ns) if &*ns==HTML) {
                    name.make_ascii_lowercase();
                }
                let key = attribute_key(ctx, &obj, &name)?;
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
                    attribute_key(ctx, &obj, &name)?
                } else {
                    key
                };
                style_query::set_dom_attribute(&state, id, key, decode_lumen_string(&value));
                if matches!(name.as_str(), "id" | "name") {
                    call_global_fn(ctx, "__documentNamedInvalidate", &[]);
                }
                if name.starts_with("aria-") {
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
        interfaces.builtin(ctx, proto, method, f)?;
    }
    Ok(())
}

fn document_nodes(ctx: &mut Ctx, doc: &Value) -> Result<(), Value> {
    for (name, primitive) in [
        ("body", "__bodyId"),
        ("head", "__headId"),
        ("documentElement", "__documentElementId"),
    ] {
        let getter = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, _, _| {
                let global = ctx.global_this();
                let lookup = ctx.member_get(&global, primitive)?;
                let number = ctx.invoke(lookup, Value::Undefined, &[])?;
                let Some(id) = wrappers::node_id(ctx, &number) else {
                    return Ok(Value::Null);
                };
                let table = ctx
                    .realm_value_for_host(&global, "browser.names")
                    .expect("document names");
                let meta = ctx.member_get(&table, &id.0.to_string())?;
                wrappers::wrap(ctx, Value::Undefined, &[number, meta])
            }),
        );
        ctx.define_accessor_value(doc, name, Some(getter), None, true);
    }
    let get = ctx.member_get(&ctx.global_this(), "__titleText")?;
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
                find_by_tag(&d, d.root(), "title")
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
                            v => decode_lumen_string(&text(ctx, v)?),
                        };
                        if name == "createTextNode" {
                            dom::NodeData::Text(data)
                        } else {
                            dom::NodeData::Comment(data)
                        }
                    }
                };
                let id = host_state(ctx).doc.borrow_mut().alloc(node, None);
                wrappers::wrap(
                    ctx,
                    Value::Undefined,
                    &[Value::Num(id.0 as f64), Value::Undefined],
                )
            }),
        );
        ctx.member_set(doc, name, factory)?;
    }
    Ok(())
}
