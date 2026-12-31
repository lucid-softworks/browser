//! DOMImplementation and detached documents share the main document's arena
//! and mutation algorithms, but have independent roots and node factories.
use super::*;
use creation::document::wrap_in;
use dom::{NodeData, NodeId};
const HTML: &str = "http://www.w3.org/1999/xhtml";
const SVG: &str = "http://www.w3.org/2000/svg";
fn root_id(ctx: &mut Ctx, doc: &Value) -> Js<NodeId> {
    let id = ctx.member_get(doc, "__node")?;
    wrappers::node_id(ctx, &id).ok_or_else(|| ctx.make_error("TypeError", "Expected a document"))
}
fn html(ctx: &mut Ctx, el: &Value, name: &str) -> Js<bool> {
    if let Some(id) = native_node(ctx, el) {
        // Native element handles only represent unqualified HTML names.
        return Ok(
            matches!(&host_state(ctx).doc.borrow().get(id).data, NodeData::Element(e) if e.tag == name),
        );
    }
    Ok(el.as_obj().is_some()
        && field(ctx, el, "namespaceURI")?.as_ref() == HTML
        && field(ctx, el, "localName")?.as_ref() == name)
}
fn tree(ctx: &mut Ctx, doc: &Value, key: &str) -> Js {
    let id = root_id(ctx, doc)?;
    if matches!(key, "childNodes" | "children") {
        return node_properties::children(ctx, doc.clone(), id, key == "children");
    }
    let state = host_state(ctx);
    let root = {
        let arena = state.doc.borrow();
        arena.get(id).children.iter().copied().find(|n| {
            matches!(
                (&arena.get(*n).data, key),
                (NodeData::DocumentType(_), "doctype")
                    | (NodeData::Element(_), "documentElement" | "body" | "head")
            )
        })
    };
    let Some(root) = root else { return Ok(Null) };
    let obj = wrap_in(ctx, &state, root)?;
    if !matches!(key, "head" | "body") {
        return Ok(obj);
    }
    // These wrappers came from this document's cache. A native handle
    // guarantees a plain HTML name. Qualified names still need the wrapper.
    if ctx.host_handle_id(&obj, NODE_HANDLE).is_some() {
        if !matches!(&state.doc.borrow().get(root).data, NodeData::Element(e) if e.tag == "html") {
            return Ok(Null);
        }
    } else if !html(ctx, &obj, "html")? {
        return Ok(Null);
    }
    let mut start = 0;
    loop {
        // Release the arena borrow before wrapping a candidate. A namespace
        // override may reject it, so resume at the following sibling.
        let candidate = {
            let arena = state.doc.borrow();
            arena.get(root).children.iter().copied().enumerate().skip(start).find(|&(_, n)| {
                matches!(&arena.get(n).data, NodeData::Element(e) if e.tag == key || key == "body" && e.tag == "frameset")
            })
        };
        let Some((index, n)) = candidate else { break };
        let el = wrap_in(ctx, &state, n)?;
        if ctx.host_handle_id(&el, NODE_HANDLE).is_some()
            || html(ctx, &el, key)?
            || key == "body" && html(ctx, &el, "frameset")?
        {
            return Ok(el);
        }
        start = index + 1;
    }
    Ok(Null)
}
fn set_body(ctx: &mut Ctx, doc: Value, args: &[Value]) -> Js {
    let el = arg(args, 0);
    if el.as_obj().is_none() || number(ctx, el, "nodeType")? != 1. {
        return Err(ctx.make_error("TypeError", "Expected a body or frameset element"));
    }
    let root = tree(ctx, &doc, "documentElement")?;
    if root.as_obj().is_none() || !html(ctx, el, "body")? && !html(ctx, el, "frameset")? {
        return Err(exception(
            ctx,
            "HierarchyRequestError",
            "Invalid document body",
        ));
    }
    let old = tree(ctx, &doc, "body")?;
    if old.as_obj().is_some() {
        invoke(ctx, &root, "replaceChild", &[el.clone(), old])?;
    } else {
        invoke(ctx, &root, "appendChild", std::slice::from_ref(el))?;
    }
    Ok(Undefined)
}
fn accessors(ctx: &mut Ctx, doc: &Value) {
    for key in [
        "documentElement",
        "head",
        "body",
        "doctype",
        "childNodes",
        "children",
    ] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, doc, _| tree(ctx, &doc, key)),
        );
        let set = (key == "body").then(|| ctx.new_native_fn("set body", 1, Rc::new(set_body)));
        ctx.define_accessor_value(doc, key, Some(get), set, true);
    }
}
fn title(ctx: &mut Ctx, doc: Value, input: Option<&Value>) -> Js {
    let root = tree(ctx, &doc, "documentElement")?;
    let mut title = Null;
    if root.as_obj().is_some() {
        let list = invoke(ctx, &root, "getElementsByTagName", &[Value::str("title")])?;
        for t in items(ctx, &list)? {
            if html(ctx, &t, "title")? {
                title = t;
                break;
            }
        }
    }
    let Some(v) = input else {
        if title.as_obj().is_none() {
            return Ok(Value::str(""));
        }
        return Ok(Value::str(
            field(ctx, &title, "textContent")?
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        ));
    };
    if root.as_obj().is_none() {
        return Ok(Undefined);
    }
    if title.as_obj().is_none() {
        let head = tree(ctx, &doc, "head")?;
        title = invoke(ctx, &doc, "createElement", &[Value::str("title")])?;
        invoke(
            ctx,
            if head.as_obj().is_some() {
                &head
            } else {
                &root
            },
            "appendChild",
            std::slice::from_ref(&title),
        )?;
    }
    ctx.member_set(&title, "textContent", v.clone())?;
    Ok(Undefined)
}
fn factory(ctx: &mut Ctx, doc: Value, op: &'static str, args: &[Value]) -> Js {
    let v = arg(args, 0);
    let xml = flag(ctx, &doc, "__xmlDoc")?;
    let main = global(ctx, "document")?;
    let node = match op {
        "createElement" if xml => {
            let ns = ctx.member_get(&doc, "__elementNs")?;
            call(ctx, "__createElementCasePreserving", &[ns, v.clone()])?
        }
        "createElement" | "createElementNS" => {
            creation::create_inert(ctx, args, op == "createElementNS")?
        }
        "createCDATASection" if xml || matches!(ctx.member_get(&doc, "__node")?, Undefined) => {
            let text = if matches!(v, Null | Undefined) {
                Value::str("")
            } else {
                Value::str(ctx.coerce_string(v)?)
            };
            let id = call(ctx, "__createCData", &[text])?;
            call(ctx, "__nodeFor", &[id])?
        }
        "createAttribute" if xml => {
            let name = ctx.coerce_string(v)?;
            if name.is_empty() {
                return call(ctx, "__invalidCharacterError", &[]);
            }
            let name = Value::str(name);
            call(ctx, "__makeAttrNode", &[Null, Null, name.clone(), name])?
        }
        "cloneNode" => {
            let mime = field(ctx, &doc, "contentType")?;
            return bare(ctx, &mime);
        }
        "importNode" | "adoptNode" => return Ok(v.clone()),
        "elementFromPoint" | "caretPositionFromPoint" | "caretRangeFromPoint" => return Ok(Null),
        "elementsFromPoint" => return Ok(ctx.make_array(vec![])),
        "getElementById" => return nodes::by_id(ctx, doc, args),
        _ => invoke(ctx, &main, op, args)?,
    };
    if xml && matches!(op, "createElement" | "createElementNS") {
        hidden(ctx, &node, "__nonHtmlDocument", Bool(true))?
    }
    hidden(ctx, &node, "__creationDocument", doc)?;
    Ok(node)
}
fn implementation(ctx: &mut Ctx, doc: &Value) -> Js<()> {
    let api = Value::Obj(ctx.new_object());
    hidden(ctx, &api, "__owner", doc.clone())?;
    methods(
        ctx,
        &api,
        &[
            ("hasFeature", 0),
            ("createDocumentType", 3),
            ("createDocument", 3),
            ("createHTMLDocument", 1),
        ],
        create,
    )?;
    hidden(ctx, doc, "implementation", api)
}
pub(super) fn bare(ctx: &mut Ctx, mime: &str) -> Js {
    let xml = mime != "text/html";
    let doc = instance(ctx, if xml { "XMLDocument" } else { "HTMLDocument" })?;
    let raw = call(ctx, "__createDocumentNode", &[])?;
    let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
    let token = collections::root(ctx, "browser.nodeToken");
    for (key, v) in [
        ("__node", raw.clone()),
        ("__nodeRealmToken", token),
        ("__xmlDoc", Bool(xml)),
        (
            "__elementNs",
            if mime == "application/xhtml+xml" {
                Value::str(HTML)
            } else {
                Null
            },
        ),
        ("nodeType", Num(9.)),
        ("nodeName", Value::str("#document")),
        ("defaultView", Null),
        ("ownerDocument", Null),
        ("isConnected", Bool(true)),
        ("location", Null),
        ("nodeValue", Null),
    ] {
        hidden(ctx, &doc, key, v)?;
    }
    call(ctx, "__cacheNode", &[raw, doc.clone()])?;
    collections::queries::install_document_lists(ctx, &doc, id)?;
    navigation::install(ctx, &doc, id);
    accessors(ctx, &doc);
    for (k, v) in [
        ("contentType", mime),
        ("characterSet", "UTF-8"),
        ("charset", "UTF-8"),
        ("inputEncoding", "UTF-8"),
        ("compatMode", "CSS1Compat"),
        ("readyState", "complete"),
        ("URL", "about:blank"),
        ("documentURI", "about:blank"),
        ("baseURI", "about:blank"),
    ] {
        wrappers::getter(ctx, &doc, k, Value::str(v));
    }
    let get = ctx.new_native_fn("get title", 0, Rc::new(|ctx, obj, _| title(ctx, obj, None)));
    let set = ctx.new_native_fn(
        "set title",
        1,
        Rc::new(|ctx, obj, args| title(ctx, obj, Some(arg(args, 0)))),
    );
    ctx.define_accessor_value(&doc, "title", Some(get), Some(set), true);
    implementation(ctx, &doc)?;
    methods(
        ctx,
        &doc,
        &[
            ("createElement", 1),
            ("createElementNS", 2),
            ("createAttribute", 1),
            ("createAttributeNS", 2),
            ("createTextNode", 1),
            ("createComment", 1),
            ("createCDATASection", 1),
            ("createProcessingInstruction", 2),
            ("createDocumentFragment", 0),
            ("importNode", 1),
            ("adoptNode", 1),
            ("getElementById", 1),
            ("cloneNode", 0),
            ("caretPositionFromPoint", 2),
            ("caretRangeFromPoint", 2),
            ("elementFromPoint", 2),
            ("elementsFromPoint", 2),
        ],
        factory,
    )?;
    Ok(doc)
}
fn doctype(ctx: &mut Ctx, doc: &Value, args: &[Value]) -> Js {
    let dt = call(ctx, "__createDocumentTypeNode", args)?;
    hidden(ctx, &dt, "__creationDocument", doc.clone())?;
    Ok(dt)
}
fn append(ctx: &mut Ctx, parent: &Value, child: &Value) -> Js {
    invoke(ctx, parent, "appendChild", std::slice::from_ref(child))
}
fn create(ctx: &mut Ctx, api: Value, op: &'static str, args: &[Value]) -> Js {
    match op {
        "hasFeature" => return Ok(Bool(true)),
        "createDocumentType" => {
            let doc = ctx.member_get(&api, "__owner")?;
            return doctype(ctx, &doc, args);
        }
        "createHTMLDocument" => {
            let doc = bare(ctx, "text/html")?;
            let dt = doctype(ctx, &doc, &[Value::str("html")])?;
            let make =
                |ctx: &mut Ctx, name: &str| invoke(ctx, &doc, "createElement", &[Value::str(name)]);
            let root = make(ctx, "html")?;
            let head = make(ctx, "head")?;
            let body = make(ctx, "body")?;
            append(ctx, &root, &head)?;
            append(ctx, &root, &body)?;
            if let Some(input) = args.first().filter(|v| !matches!(v, Undefined)) {
                let t = make(ctx, "title")?;
                let value = Value::str(ctx.coerce_string(input)?);
                let text = invoke(ctx, &doc, "createTextNode", &[value])?;
                append(ctx, &t, &text)?;
                append(ctx, &head, &t)?;
            }
            append(ctx, &doc, &dt)?;
            append(ctx, &doc, &root)?;
            return Ok(doc);
        }
        _ => {}
    }
    if args.len() < 2 {
        return Err(ctx.make_error("TypeError", "createDocument requires two arguments"));
    }
    let ns = match &args[0] {
        Null | Undefined => String::new(),
        v => ctx.coerce_string(v)?.to_string(),
    };
    let dt = arg(args, 2);
    if !matches!(dt, Null | Undefined)
        && (dt.as_obj().is_none()
            || number(ctx, dt, "nodeType")? != 10.
            || root_id(ctx, dt).is_err())
    {
        return Err(ctx.make_error("TypeError", "Expected a DocumentType"));
    }
    let name = if matches!(args[1], Null) {
        String::new()
    } else {
        ctx.coerce_string(&args[1])?.to_string()
    };
    let mime = match ns.as_str() {
        HTML => "application/xhtml+xml",
        SVG => "image/svg+xml",
        _ => "application/xml",
    };
    let doc = bare(ctx, mime)?;
    let root = if name.is_empty() {
        Null
    } else {
        invoke(
            ctx,
            &doc,
            "createElementNS",
            &[Value::str(ns), Value::str(name)],
        )?
    };
    if dt.as_obj().is_some() {
        append(ctx, &doc, dt)?;
    }
    if root.as_obj().is_some() {
        append(ctx, &doc, &root)?;
    }
    Ok(doc)
}
fn by_name(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let name = ctx.coerce_string(arg(args, 0))?;
    let f=ctx.new_native_fn("",0,Rc::new(move|ctx,_,_|{
        let mut out=Vec::new();
        for el in query(ctx,"[name]")?{
            if field(ctx,&el,"namespaceURI")?.as_ref()==HTML&&matches!(activation::attr(ctx,&el,"name")?,Value::Str(v) if &*v==name.as_ref()){out.push(el)}
        }
        Ok(ctx.make_array(out))
    }));
    call(ctx, "__makeNodeList", &[f, Bool(true)])
}
fn range(ctx: &mut Ctx, doc: Value, _: &[Value]) -> Js {
    let ctor = global(ctx, "Range")?;
    let r = ctx.construct_value(ctor, &[])?;
    for k in ["setStart", "setEnd"] {
        invoke(ctx, &r, k, &[doc.clone(), Num(0.)])?;
    }
    Ok(r)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let api = wrappers::Interfaces::new(ctx)?;
    let ctor = ctx.new_native_fn(
        "Document",
        0,
        Rc::new(|ctx, _, _| {
            if !ctx.is_constructing() {
                return Err(ctx.make_error("TypeError", "Expected new Document()"));
            }
            bare(ctx, "application/xml")
        }),
    );
    let prototype_obj = Value::Obj(ctx.new_object());
    ctx.set_constructor_prototype(&ctor, &prototype_obj);
    hidden(ctx, &ctx.global_this(), "Document", ctor)?;
    api.install(ctx, "Document", Some("Node"), false)?;
    let proto = prototype(ctx, "Document")?;
    collections::queries::install_methods(ctx, &proto, 9)?;
    let all = ctx.new_native_fn(
        "get all",
        0,
        Rc::new(|ctx, doc, _| {
            let id = root_id(ctx, &doc)?;
            collections::all::get(ctx, &doc, id)
        }),
    );
    ctx.define_accessor_value(&proto, "all", Some(all), None, true);
    for name in ["HTMLDocument", "XMLDocument"] {
        api.install(ctx, name, Some("Document"), false)?;
    }
    let doc = global(ctx, "document")?;
    let html = prototype(ctx, "HTMLDocument")?;
    collections::reflect(ctx, "setPrototypeOf", &[doc.clone(), html])?;
    let id = root_id(ctx, &doc)?;
    navigation::install_element_children(ctx, &doc, id);
    accessors(ctx, &doc);
    implementation(ctx, &doc)?;
    hidden(ctx, &doc, "isConnected", Bool(true))?;
    hidden(ctx, &doc, "nodeName", Value::str("#document"))?;
    let f = ctx.new_native_fn("getElementsByName", 1, Rc::new(by_name));
    hidden(ctx, &doc, "getElementsByName", f)?;
    // Query methods are already on Document.prototype. Only move descriptors
    // installed directly on the document before its interface existed.
    for key in ["open", "close", "write", "writeln", "cookie"] {
        let args = [doc.clone(), Value::str(key)];
        let desc = collections::reflect(ctx, "getOwnPropertyDescriptor", &args)?;
        collections::reflect(
            ctx,
            "defineProperty",
            &[proto.clone(), Value::str(key), desc],
        )?;
        collections::reflect(ctx, "deleteProperty", &args)?;
    }
    let f = ctx.new_native_fn("createRange", 0, Rc::new(range));
    hidden(ctx, &proto, "createRange", f)?;
    for (op, n) in [
        ("createTextNode", 1),
        ("createComment", 1),
        ("createCDATASection", 1),
        ("createDocumentFragment", 0),
        ("lookupNamespaceURI", 1),
        ("lookupPrefix", 1),
        ("isDefaultNamespace", 1),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, doc, args| {
                if op.starts_with("create") {
                    return factory(ctx, doc, op, args);
                }
                if let Ok(id) = root_id(ctx, &doc) {
                    return creation::document::lookup(ctx, op, id, args.first());
                }
                Ok(if op == "isDefaultNamespace" {
                    Bool(!arg(args, 0).boolean_value(ctx))
                } else {
                    Null
                })
            }),
        );
        hidden(ctx, &proto, op, f)?;
    }
    Ok(())
}
