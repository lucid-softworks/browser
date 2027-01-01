//! Shadow roots use an arena subtree. A marked style element mirrors the
//! sheets adopted by each root into the document cascade.
use super::*;
mod adopted;

// Use the factory metadata for createElementNS. The arena represents both
// an ordinary HTML element and an explicitly null namespace as None.
fn eligible(ctx: &mut Ctx, host: &Value) -> Js<bool> {
    let raw = ctx.member_get(host, "__node")?;
    let id = wrappers::node_id(ctx, &raw)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected an element"))?;
    let meta = creation::document::metadata(ctx, id)?;
    if meta.as_obj().is_some() {
        return Ok(
            matches!(ctx.member_get(&meta, "namespaceURI")?, Value::Str(ns) if &*ns=="http://www.w3.org/1999/xhtml")
                && eligible_name(&field(ctx, &meta, "localName")?),
        );
    }
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let dom::NodeData::Element(el) = &doc.get(id).data else {
        return Err(ctx.make_error("TypeError", "Expected an element"));
    };
    Ok(matches!(
        el.namespace.as_deref(),
        None | Some("http://www.w3.org/1999/xhtml")
    ) && eligible_name(&el.tag))
}

fn eligible_name(name: &str) -> bool {
    matches!(
        name,
        "article"
            | "aside"
            | "blockquote"
            | "body"
            | "div"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "main"
            | "nav"
            | "p"
            | "section"
            | "span"
    ) || (name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.contains('-')
        && name.chars().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, '.' | '_' | '-')
                || !c.is_ascii()
        })
        && !matches!(
            name,
            "annotation-xml"
                | "color-profile"
                | "font-face"
                | "font-face-src"
                | "font-face-uri"
                | "font-face-format"
                | "font-face-name"
                | "missing-glyph"
        ))
}

fn attach(ctx: &mut Ctx, host: Value, args: &[Value]) -> Js {
    if !eligible(ctx, &host)? {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "This element cannot host a shadow root",
        ));
    }
    let init = dictionary(ctx, arg(args, 0))?;
    let mode = field(ctx, &init, "mode")?;
    if !matches!(mode.as_ref(), "open" | "closed") {
        return Err(ctx.make_error("TypeError", "Invalid shadow root mode"));
    }
    let existing = ctx.member_get(&host, "__shadow")?;
    if existing.as_obj().is_some() {
        if !flag(ctx, &existing, "__declarative")? || field(ctx, &existing, "mode")? != mode {
            return Err(exception(
                ctx,
                "NotSupportedError",
                "This host already has a shadow root",
            ));
        }
        // Hydration reuses a matching declarative root exactly once.
        ctx.member_set(&existing, "innerHTML", Value::str(""))?;
        ctx.member_set(&existing, "__declarative", Bool(false))?;
        return Ok(existing);
    }
    let options = Options {
        delegates: flag(ctx, &init, "delegatesFocus")?,
        clonable: flag(ctx, &init, "clonable")?,
        serializable: flag(ctx, &init, "serializable")?,
        manual: matches!(ctx.member_get(&init,"slotAssignment")?,Value::Str(s) if s.as_ref()=="manual"),
    };
    create_root(ctx, host, &mode, options, false)
}

struct Options {
    delegates: bool,
    clonable: bool,
    serializable: bool,
    manual: bool,
}

fn create_root(ctx: &mut Ctx, host: Value, mode: &str, options: Options, declarative: bool) -> Js {
    let doc = global(ctx, "document")?;
    let root = invoke(ctx, &doc, "createElement", &[Value::str("div")])?;
    let proto = prototype(ctx, "ShadowRoot")?;
    collections::reflect(ctx, "setPrototypeOf", &[root.clone(), proto])?;
    wrappers::getter(ctx, &root, "nodeType", Num(11.));
    wrappers::getter(ctx, &root, "nodeName", Value::str("#document-fragment"));
    let mut ids = global(ctx, "__shadowRootIds")?;
    if ids.as_obj().is_none() {
        ids = ctx.new_object_with_proto(&Null);
        set_host_value(ctx, "__shadowRootIds", ids.clone())?;
    }
    let raw = ctx.member_get(&root, "__node")?;
    let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
    ctx.member_set(&ids, &id.0.to_string(), Bool(true))?;
    let parent = ctx.member_get(&host, "__node")?;
    call(ctx, "__appendChild", &[parent, raw])?;
    hidden(ctx, &root, "host", host.clone())?;
    host_state(ctx).doc.borrow_mut().get_mut(id).is_shadow_root = true;
    wrappers::getter(ctx, &root, "mode", Value::str(mode));
    wrappers::getter(ctx, &root, "delegatesFocus", Bool(options.delegates));
    wrappers::getter(ctx, &root, "clonable", Bool(options.clonable));
    wrappers::getter(ctx, &root, "serializable", Bool(options.serializable));
    wrappers::getter(
        ctx,
        &root,
        "slotAssignment",
        Value::str(if options.manual { "manual" } else { "named" }),
    );
    hidden(ctx, &root, "__declarative", Bool(declarative))?;
    let seq = global(ctx, "__shadowHostSeq")?
        .as_num_opt()
        .unwrap_or_default()
        + 1.;
    set_host_value(ctx, "__shadowHostSeq", Num(seq))?;
    invoke(
        ctx,
        &host,
        "setAttribute",
        &[
            Value::str("data-wpt-shadow-host"),
            Value::str(seq.to_string()),
        ],
    )?;
    hidden(
        ctx,
        &root,
        "__hostSel",
        Value::str(format!("[data-wpt-shadow-host=\"{seq}\"]")),
    )?;
    adopted::install(ctx, &root)?;
    let sheets = collections::queries::shadow_sheets(ctx, id)?;
    hidden(ctx, &root, "styleSheets", sheets)?;
    hidden(ctx, &host, "__shadow", root.clone())?;
    Ok(root)
}
/// Consume declarations only for document parsing and setHTMLUnsafe. Walk
/// in tree order, skipping inert templates and already attached shadow trees.
pub(crate) fn declarations(ctx: &mut Ctx, root: dom::NodeId) -> Js<()> {
    let state = host_state(ctx);
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let (parent, mode, options) = {
            let doc = state.doc.borrow();
            let node = doc.get(id);
            if id != root && node.is_shadow_root {
                continue;
            }
            let template = match &node.data {
                dom::NodeData::Element(e) if e.tag == "template" => e,
                _ => {
                    stack.extend(node.children.iter().rev().copied());
                    continue;
                }
            };
            let Some(parent) = node.parent else {
                continue;
            };
            // In a fragment, only a host created by this parse can receive a root.
            // The context element is not part of the parsed markup.
            if id == root || parent == root {
                continue;
            }
            let Some(mode) = template.attrs.get("shadowrootmode") else {
                continue;
            };
            let mode = mode.to_ascii_lowercase();
            if !matches!(mode.as_str(), "open" | "closed")
                || !matches!(doc.get(parent).data, dom::NodeData::Element(_))
            {
                continue;
            }
            (
                parent,
                mode,
                Options {
                    delegates: template.attrs.contains_key("shadowrootdelegatesfocus"),
                    clonable: template.attrs.contains_key("shadowrootclonable"),
                    serializable: template.attrs.contains_key("shadowrootserializable"),
                    manual: template
                        .attrs
                        .get("shadowrootslotassignment")
                        .is_some_and(|v| v.eq_ignore_ascii_case("manual")),
                },
            )
        };
        let host = creation::document::wrap(ctx, parent)?;
        if !eligible(ctx, &host)? || ctx.member_get(&host, "__shadow")?.as_obj().is_some() {
            continue;
        }
        let shadow = create_root(ctx, host, &mode, options, true)?;
        let raw = ctx.member_get(&shadow, "__node")?;
        let target = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
        let mut doc = state.doc.borrow_mut();
        doc.get_mut(parent).children.retain(|&child| child != id);
        doc.get_mut(id).parent = None;
        let children = std::mem::take(&mut doc.get_mut(id).children);
        for &child in &children {
            doc.get_mut(child).parent = Some(target);
        }
        stack.extend(children.iter().rev().copied());
        doc.get_mut(target).children = children;
    }
    Ok(())
}

fn assigned(ctx: &mut Ctx, this: Value, args: &[Value], elements_only: bool) -> Js {
    let raw = ctx.member_get(&this, "__node")?;
    let state = host_state(ctx);
    let slot = wrappers::node_id(ctx, &raw).filter(|id| {
        matches!(&state.doc.borrow().get(*id).data, dom::NodeData::Element(el) if el.tag=="slot" && el.namespace.is_none())
    }).ok_or_else(|| ctx.make_error("TypeError","Expected an HTMLSlotElement"))?;
    let flatten = match arg(args, 0) {
        Undefined | Null => false,
        v if v.as_obj().is_some() => ctx.member_get(v, "flatten")?.boolean_value(ctx),
        _ => return Err(ctx.make_error("TypeError", "Expected AssignedNodesOptions")),
    };
    let ids = {
        let doc = state.doc.borrow();
        let mut ids = doc.assigned_nodes(slot, flatten);
        if elements_only {
            ids.retain(|id| matches!(doc.get(*id).data, dom::NodeData::Element(_)));
        }
        ids
    };
    let nodes = ids
        .into_iter()
        .map(|id| creation::document::wrap(ctx, id))
        .collect::<Js<Vec<_>>>()?;
    Ok(ctx.make_array(nodes))
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let slot = prototype(ctx, "HTMLSlotElement")?;
    for name in ["assignedNodes", "assignedElements"] {
        let f = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |ctx, this, args| assigned(ctx, this, args, name == "assignedElements")),
        );
        hidden(ctx, &slot, name, f)?;
    }
    let doc = global(ctx, "document")?;
    adopted::install(ctx, &doc)?;
    for name in ["Document", "ShadowRoot"] {
        let proto = prototype(ctx, name)?;
        adopted::accessors(ctx, &proto);
    }
    // The render tree still uses an element as its shadow subtree container.
    // Keep its native child queries and innerHTML on the ShadowRoot interface.
    let shadow = prototype(ctx, "ShadowRoot")?;
    node_properties::install(ctx, &shadow, node_properties::Interface::Element);
    for op in ["elementFromPoint", "elementsFromPoint"] {
        let f = ctx.new_native_fn(
            op,
            2,
            Rc::new(move |ctx, obj, args| {
                let raw = ctx.member_get(&obj, "__node")?;
                let root = wrappers::node_id(ctx, &raw)
                    .ok_or_else(|| ctx.make_error("TypeError", "Expected a shadow root"))?;
                points::hit(ctx, Some(root), op, args)
            }),
        );
        hidden(ctx, &shadow, op, f)?;
    }
    let active = ctx.new_native_fn(
        "get activeElement",
        0,
        Rc::new(|ctx, obj, _| {
            let raw = ctx.member_get(&obj, "__node")?;
            let root = wrappers::node_id(ctx, &raw)
                .ok_or_else(|| ctx.make_error("TypeError", "Expected a shadow root"))?;
            focus::active(ctx, Some(root))
        }),
    );
    ctx.define_accessor_value(&shadow, "activeElement", Some(active), None, true);
    collections::queries::install_methods(ctx, &shadow, 1)?;
    let proto = prototype(ctx, "Element")?;
    let f = ctx.new_native_fn("attachShadow", 1, Rc::new(attach));
    hidden(ctx, &proto, "attachShadow", f)?;
    let get = ctx.new_native_fn(
        "get shadowRoot",
        0,
        Rc::new(|ctx, el, _| {
            let root = ctx.member_get(&el, "__shadow")?;
            Ok(
                if root.as_obj().is_some() && field(ctx, &root, "mode")?.as_ref() == "open" {
                    root
                } else {
                    Null
                },
            )
        }),
    );
    ctx.define_accessor_value(&proto, "shadowRoot", Some(get), None, true);
    Ok(())
}
fn scoped(css: &str, host: &str) -> String {
    scoped_group(css, host, 0)
}
fn scoped_group(css: &str, host: &str, level: usize) -> String {
    let mut result = String::new();
    let mut rest = css;
    while let Some(i) = rest.find('{') {
        let selector = rest[..i].trim();
        let mut depth = 0;
        let mut end = rest.len();
        let mut quote = None;
        let mut escaped = false;
        for (j, c) in rest[i..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if let Some(q) = quote {
                if c == q {
                    quote = None
                }
                continue;
            }
            match c {
                '\'' | '"' => quote = Some(c),
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + j + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        if ["@media", "@supports", "@container", "@layer"]
            .iter()
            .any(|at| selector.starts_with(at))
            && rest[..end].ends_with('}')
        {
            result.push_str(selector);
            result.push('{');
            // Avoid recursing without bound on deeply nested grouping rules.
            if level < 64 {
                result.push_str(&scoped_group(&rest[i + 1..end - 1], host, level + 1));
            }
            result.push_str("}\n");
            rest = &rest[end..];
            continue;
        }
        if selector.starts_with('@') {
            result.push_str(selector)
        } else {
            for (j, sel) in selector.split(',').map(str::trim).enumerate() {
                if j > 0 {
                    result.push_str(", ")
                }
                result.push_str(host);
                if let Some(tail) = sel
                    .strip_prefix(":host")
                    .filter(|t| !t.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
                {
                    if let Some((inner, after)) =
                        tail.strip_prefix('(').and_then(|s| s.split_once(')'))
                    {
                        result.push_str(inner);
                        result.push_str(after);
                    } else {
                        result.push_str(tail)
                    }
                } else {
                    result.push(' ');
                    result.push_str(sel)
                }
            }
        }
        result.push(' ');
        result.push_str(&rest[i..end]);
        result.push('\n');
        rest = &rest[end..];
    }
    result
}
