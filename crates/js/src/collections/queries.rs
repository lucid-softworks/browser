//! Document and subtree queries. Keep snapshot results alive independently
//! of later DOM mutations. Live queries capture only arena IDs and strings.
use super::*;
use creation::document::wrap;
use dom::{NodeData, NodeId};

pub(crate) fn scoped(ctx: &mut Ctx, root: NodeId, ids: Vec<NodeId>) -> Js<Vec<NodeId>> {
    let shadows = ctx.member_get(&ctx.global_this(), "__shadowRootIds")?;
    if matches!(shadows, Undefined | Null) {
        return Ok(ids);
    }
    let state = host_state(ctx);
    let mut out = Vec::new();
    'nodes: for id in ids {
        let mut current = Some(id);
        while let Some(n) = current {
            if n == root {
                break;
            }
            if ctx
                .member_get(&shadows, &n.0.to_string())?
                .boolean_value(ctx)
            {
                continue 'nodes;
            }
            current = state.doc.borrow().get(n).parent;
        }
        out.push(id)
    }
    Ok(out)
}
fn select(ctx: &mut Ctx, id: NodeId, selector: &str, all: bool) -> Js {
    let ids = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let url = state.page_url.borrow();
        let target = url
            .split_once('#')
            .filter(|(_, fragment)| !fragment.is_empty() && selector.contains(':'))
            .and_then(|(_, fragment)| {
                find_by_id(&doc, doc.root(), &primitives::percent_decode_str(fragment))
            });
        style::query_descendants(&doc, id, selector, target)
    }
    .ok_or_else(|| environment::exception(ctx, "SyntaxError", "Invalid selector"))?;
    let ids = scoped(ctx, id, ids)?;
    if !all {
        return if let Some(n) = ids.first() {
            wrap(ctx, *n)
        } else {
            Ok(Null)
        };
    }
    let mut values = Vec::with_capacity(ids.len());
    for n in ids {
        values.push(wrap(ctx, n)?);
    }
    let bag = ctx.new_object_with_proto(&Null);
    let array = ctx.make_array(values);
    ctx.member_set(&bag, "items", array)?;
    proxy(ctx, "NodeList", bag)
}
fn live(ctx: &mut Ctx, id: NodeId, op: &'static str, args: &[Value]) -> Js {
    let arg = args.first().unwrap_or(&Undefined);
    let first = if op == "getElementsByTagNameNS" && matches!(arg, Null | Undefined) {
        String::new()
    } else {
        ctx.coerce_string(arg)?.to_string()
    };
    let second = if op == "getElementsByTagNameNS" {
        match args.get(1) {
            None | Some(Null | Undefined) => "*".into(),
            Some(v) => ctx.coerce_string(v)?.to_string(),
        }
    } else {
        String::new()
    };
    let resolver = ctx.new_native_fn(
        "resolveElements",
        0,
        Rc::new(move |ctx, _, _| {
            if op == "getElementsByClassName" {
                let wanted = first
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let mut ids = vec![];
                {
                    let state = host_state(ctx);
                    let doc = state.doc.borrow();
                    for child in &doc.get(id).children {
                        collect_by_class(&doc, *child, &wanted, &mut ids);
                    }
                }
                let ids = scoped(ctx, id, ids)?;
                return Ok(primitives::js_id_array(ctx, &ids));
            }
            let key = if op == "getElementsByTagName" {
                "__tagIds"
            } else {
                "__tagIdsNS"
            };
            tree::descendants(
                ctx,
                key,
                &[Num(id.0 as f64), Value::str(&first), Value::str(&second)],
            )
        }),
    );
    make(ctx, "HTMLCollection", true, &[resolver])
}
pub(crate) fn install_methods(ctx: &mut Ctx, target: &Value, kind: i32) -> Js<()> {
    let document_id = if kind == 9 {
        let raw = ctx.member_get(target, "__node")?;
        wrappers::node_id(ctx, &raw).unwrap_or(NodeId(0))
    } else {
        NodeId(0)
    };
    for (op, n) in [
        ("querySelector", 1),
        ("querySelectorAll", 1),
        ("getElementsByClassName", 1),
        ("getElementsByTagName", 1),
        ("getElementsByTagNameNS", 2),
    ] {
        if kind == 11 && !op.starts_with("query") {
            continue;
        }
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, obj, args| {
                let mut id = document_id;
                if kind != 9 {
                    let number = ctx.member_get(&obj, "__node")?;
                    id = wrappers::node_id(ctx, &number)
                        .filter(|id| {
                            primitives::node_type(&host_state(ctx).doc.borrow().get(*id).data)
                                == kind
                        })
                        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                    if !op.starts_with("query") && args.is_empty() {
                        return Err(ctx.make_error("TypeError", "Missing required argument"));
                    }
                    if kind == 11 {
                        let source = ctx.member_get(&obj, "__templateSource")?;
                        id = wrappers::node_id(ctx, &source).unwrap_or(id);
                    }
                }
                if op.starts_with("query") {
                    let arg = args
                        .first()
                        .ok_or_else(|| ctx.make_error("TypeError", "A selector is required"))?;
                    let selector = ctx.coerce_string(arg)?;
                    select(
                        ctx,
                        id,
                        &primitives::decode_lumen_string(&selector),
                        op == "querySelectorAll",
                    )
                } else {
                    live(ctx, id, op, args)
                }
            }),
        );
        wrappers::hidden(ctx, target, op, f)?;
    }
    Ok(())
}
pub(crate) fn shadow_sheets(ctx: &mut Ctx, id: NodeId) -> Js {
    let resolver = ctx.new_native_fn(
        "styleSheets",
        0,
        Rc::new(move |ctx, _, _| legacy(ctx, "styleSheets", id)),
    );
    make(ctx, "StyleSheetList", false, &[resolver, Bool(true)])
}
fn legacy(ctx: &mut Ctx, key: &str, root: NodeId) -> Js {
    let state = host_state(ctx);
    let mut ids = vec![];
    {
        let doc = state.doc.borrow();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let node = doc.get(id);
            stack.extend(node.children.iter().rev().copied());
            let NodeData::Element(e) = &node.data else {
                continue;
            };
            let matched = match key {
                "images" => e.tag == "img",
                "embeds" => e.tag == "embed",
                "links" => matches!(e.tag.as_str(), "a" | "area") && e.attrs.contains_key("href"),
                "forms" => e.tag == "form",
                "scripts" => e.tag == "script",
                "anchors" => e.tag == "a" && e.attrs.contains_key("name"),
                "applets" => e.tag == "applet",
                "styleSheets" => {
                    !e.attrs.contains_key("data-adopted-stylesheets")
                        && (e.tag == "style"
                            || e.tag == "link"
                                && !e.attrs.contains_key("disabled")
                                && e.attrs.get("rel").is_some_and(|v| {
                                    v.split_whitespace()
                                        .any(|s| s.eq_ignore_ascii_case("stylesheet"))
                                }))
                }
                _ => false,
            };
            if matched {
                ids.push(id)
            }
        }
    }
    let ids = scoped(ctx, root, ids)?;
    if key != "styleSheets" {
        return Ok(primitives::js_id_array(ctx, &ids));
    }
    let mut sheets = vec![];
    for id in ids {
        let el = wrap(ctx, id)?;
        if ctx.member_get(&el, "__sheetDisabled")?.boolean_value(ctx) {
            continue;
        }
        if let Ok(sheet) = ctx.member_get(&el, "sheet") {
            if sheet.boolean_value(ctx) {
                sheets.push(sheet);
            }
        }
    }
    Ok(ctx.make_array(sheets))
}
#[derive(Default)]
struct Named {
    version: Cell<Option<u64>>,
    names: RefCell<IndexMap<String, Vec<NodeId>>>,
    installed: RefCell<Vec<String>>,
}
fn named_value(ctx: &mut Ctx, key: &str) -> Js {
    let named = ctx
        .realm_resource_for_host::<Named>(&ctx.global_this())
        .unwrap();
    let items = named.names.borrow().get(key).cloned().unwrap_or_default();
    match items.as_slice() {
        [] => Ok(Undefined),
        [id] => {
            let el = wrap(ctx, *id)?;
            if matches!(ctx.member_get(&el,"tagName")?,Value::Str(s) if s.eq_ignore_ascii_case("iframe"))
            {
                ctx.member_get(&el, "contentWindow")
            } else {
                Ok(el)
            }
        }
        _ => {
            let key = key.to_owned();
            let resolve = ctx.new_native_fn(
                "namedItems",
                0,
                Rc::new(move |ctx, _, _| {
                    let named = ctx
                        .realm_resource_for_host::<Named>(&ctx.global_this())
                        .unwrap();
                    let ids = named.names.borrow().get(&key).cloned().unwrap_or_default();
                    Ok(primitives::js_id_array(ctx, &ids))
                }),
            );
            make(ctx, "HTMLCollection", true, &[resolve])
        }
    }
}
fn invalidate(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let g = ctx.global_this();
    let named = ctx.realm_resource_for_host::<Named>(&g).unwrap();
    let state = host_state(ctx);
    let version = state.document_names_version.get();
    if named.version.replace(Some(version)) == Some(version) {
        return Ok(Undefined);
    }
    let doc = root(ctx, "collections.document");
    let previous = named.installed.take();
    for name in previous {
        let args = [doc.clone(), Value::str(name)];
        let desc = reflect(ctx, "getOwnPropertyDescriptor", &args)?;
        if !matches!(desc, Undefined) {
            let get = ctx.member_get(&desc, "get")?;
            if get.is_callable()
                && ctx
                    .member_get(&get, "__documentNamedGetter")?
                    .boolean_value(ctx)
            {
                reflect(ctx, "deleteProperty", &args)?;
            }
        }
    }
    let mut names: IndexMap<String, Vec<NodeId>> = IndexMap::new();
    {
        let d = state.doc.borrow();
        let mut stack = vec![d.root()];
        while let Some(id) = stack.pop() {
            let n = d.get(id);
            stack.extend(n.children.iter().rev().copied());
            let NodeData::Element(e) = &n.data else {
                continue;
            };
            if !matches!(
                e.tag.as_str(),
                "iframe" | "form" | "embed" | "object" | "img"
            ) {
                continue;
            }
            for key in ["name", "id"] {
                if e.tag == "iframe" && key == "id" {
                    continue;
                }
                if let Some(name) = e
                    .attrs
                    .get(key)
                    .filter(|v| !v.is_empty() && !v.starts_with("__"))
                {
                    let ids = names.entry(name.clone()).or_default();
                    if ids.last() != Some(&id) {
                        ids.push(id)
                    }
                }
            }
        }
    }
    for name in names.keys() {
        if reflect(ctx, "has", &[doc.clone(), Value::str(name)])?.boolean_value(ctx) {
            continue;
        }
        let key = name.clone();
        let get = ctx.new_native_fn("get", 0, Rc::new(move |ctx, _, _| named_value(ctx, &key)));
        ctx.member_set(&get, "__documentNamedGetter", Bool(true))?;
        ctx.define_accessor_value(&doc, name, Some(get), None, false);
        named.installed.borrow_mut().push(name.clone());
    }
    named.names.replace(names);
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let f = ctx.new_native_fn(
        "__installNamedGlobals",
        0,
        Rc::new(|ctx, _, _| window_names(ctx)),
    );
    ctx.member_set(&ctx.global_this(), "__installNamedGlobals", f)?;
    let g = ctx.global_this();
    let doc = ctx.member_get(&g, "document")?;
    ctx.set_realm_value_for_host(&g, "collections.document", doc.clone());
    install_methods(ctx, &doc, 9)?;
    let get = ctx.new_native_fn(
        "getElementById",
        1,
        Rc::new(|ctx, _, args| {
            let name = ctx.coerce_string(args.first().unwrap_or(&Undefined))?;
            let id =
                tree::descendants(ctx, "__findElementByIdWithin", &[Num(0.), Value::str(name)])?;
            if let Some(id) = wrappers::node_id(ctx, &id) {
                wrap(ctx, id)
            } else {
                Ok(Null)
            }
        }),
    );
    wrappers::hidden(ctx, &doc, "getElementById", get)?;
    for name in [
        "images",
        "embeds",
        "plugins",
        "links",
        "forms",
        "scripts",
        "anchors",
        "applets",
        "styleSheets",
    ] {
        let key = if name == "plugins" { "embeds" } else { name };
        if name != "plugins" {
            let resolver = ctx.new_native_fn(
                key,
                0,
                Rc::new(move |ctx, _, _| legacy(ctx, key, NodeId(0))),
            );
            let list = if name == "styleSheets" {
                make(ctx, "StyleSheetList", false, &[resolver, Bool(true)])?
            } else {
                make(ctx, "HTMLCollection", true, &[resolver])?
            };
            ctx.set_realm_value_for_host(&g, key, list);
        }
        let getter = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, _, _| Ok(root(ctx, key))),
        );
        ctx.define_accessor_value(&doc, name, Some(getter), None, true);
    }
    ctx.set_realm_resource_for_host(&g, Rc::new(Named::default()));
    let f = ctx.new_native_fn("__documentNamedInvalidate", 0, Rc::new(invalidate));
    wrappers::hidden(ctx, &g, "__documentNamedInvalidate", f)?;
    invalidate(ctx, Undefined, &[])?;
    Ok(())
}

/// Initial Window named properties resolve live in tree order. Assignment
/// replaces the accessor, so even a strict global assignment can shadow it.
pub(crate) fn window_names(ctx: &mut Ctx) -> Js {
    let names = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let mut stack = vec![doc.root()];
        let mut names = vec![];
        while let Some(id) = stack.pop() {
            let n = doc.get(id);
            stack.extend(n.children.iter().rev().copied());
            if let NodeData::Element(e) = &n.data {
                if let Some(name) = e.attrs.get("id").filter(|v| !v.is_empty()) {
                    names.push(name.clone());
                }
            }
        }
        names
    };
    let g = ctx.global_this();
    for name in names {
        let key = js_str(ctx, &name);
        if ctx.has_own_value(&g, &key)? {
            continue;
        }
        let k = ctx.coerce_string(&key)?;
        let id = k.clone();
        let get = ctx.new_native_fn(
            "get",
            0,
            Rc::new(move |ctx, _, _| {
                let doc = root(ctx, "collections.document");
                environment::invoke(ctx, &doc, "getElementById", &[Value::str(&*id)])
            }),
        );
        let id = k.clone();
        let set = ctx.new_native_fn(
            "set",
            1,
            Rc::new(move |ctx, _, args| {
                let desc = ctx.new_object_with_proto(&Null);
                for key in ["writable", "configurable", "enumerable"] {
                    ctx.member_set(&desc, key, Bool(true))?;
                }
                ctx.member_set(&desc, "value", args.first().unwrap_or(&Undefined).clone())?;
                reflect(
                    ctx,
                    "defineProperty",
                    &[ctx.global_this(), Value::str(&*id), desc],
                )?;
                Ok(Undefined)
            }),
        );
        ctx.define_accessor_value(&g, &k, Some(get), Some(set), false);
    }
    Ok(Undefined)
}
