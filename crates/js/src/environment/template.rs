//! Template contents use a distinct fragment identity over the template's
//! arena children. All templates belonging to one document share an inert owner.
use super::*;
use creation::document::wrap;
use dom::{NodeData, NodeId};
fn inert(ctx: &mut Ctx, template: &Value) -> Js {
    let owner = ctx.member_get(template, "ownerDocument")?;
    let owner = if owner.as_obj().is_some() {
        owner
    } else {
        global(ctx, "document")?
    };
    let map = collections::root(ctx, "templates.owners");
    let doc = invoke(ctx, &map, "get", std::slice::from_ref(&owner))?;
    if doc.as_obj().is_some() {
        return Ok(doc);
    }
    let doc = documents::bare(ctx, "text/html")?;
    invoke(ctx, &map, "set", &[owner, doc.clone()])?;
    invoke(ctx, &map, "set", &[doc.clone(), doc.clone()])?;
    Ok(doc)
}
fn cached(ctx: &mut Ctx, id: NodeId) -> Option<Value> {
    host_state(ctx)
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(|w| w.upgrade())
}
pub(super) fn owner(ctx: &mut Ctx, node: &Value) -> Js {
    let raw = ctx.member_get(node, "__node")?;
    let start = wrappers::node_id(ctx, &raw);
    let mut cur = start;
    let state = host_state(ctx);
    let count = state.doc.borrow().len();
    for _ in 0..count {
        let Some(n) = cur else { break };
        if let Some(obj) = cached(ctx, n) {
            let frame = ctx.member_get(&obj, "__frameDoc")?;
            if frame.as_obj().is_some() {
                return Ok(frame);
            }
            if state.doc.borrow().get(n).parent.is_none() {
                let creator = ctx.member_get(&obj, "__creationDocument")?;
                if creator.as_obj().is_some() {
                    return Ok(creator);
                }
            }
            if number(ctx, &obj, "nodeType")? == 9. {
                return Ok(obj);
            }
        }
        if cur != start
            && matches!(&state.doc.borrow().get(n).data,NodeData::Element(e) if e.tag=="template")
        {
            let tpl = wrap(ctx, n)?;
            return content_owner(ctx, &tpl);
        }
        if matches!(state.doc.borrow().get(n).data, NodeData::Document) {
            return global(ctx, "document");
        }
        cur = state.doc.borrow().get(n).parent;
    }
    let creator = ctx.member_get(node, "__creationDocument")?;
    if creator.as_obj().is_some() {
        Ok(creator)
    } else {
        global(ctx, "document")
    }
}
fn content_owner(ctx: &mut Ctx, tpl: &Value) -> Js {
    let raw = ctx.member_get(tpl, "__node")?;
    let state = host_state(ctx);
    if wrappers::node_id(ctx, &raw)
        .is_some_and(|id| state.adopted_template_contents.borrow().contains(&id))
    {
        global(ctx, "document")
    } else {
        inert(ctx, tpl)
    }
}
fn content(ctx: &mut Ctx, tpl: Value, _: &[Value]) -> Js {
    let current = ctx.member_get(&tpl, "__contentFrag")?;
    if current.as_obj().is_some() {
        return Ok(current);
    }
    let doc = global(ctx, "document")?;
    let frag = invoke(ctx, &doc, "createDocumentFragment", &[])?;
    let id = ctx.member_get(&tpl, "__node")?;
    let fragment_id = ctx.member_get(&frag, "__node")?;
    if let (Some(template), Some(fragment)) = (
        wrappers::node_id(ctx, &id),
        wrappers::node_id(ctx, &fragment_id),
    ) {
        let state = host_state(ctx);
        let mut pairs = state.template_pairs.borrow_mut();
        pairs.insert(template, fragment);
        pairs.insert(fragment, template);
    }
    hidden(ctx, &frag, "__templateSource", id)?;
    hidden(ctx, &frag, "host", tpl.clone())?;
    for key in [
        "ownerDocument",
        "childNodes",
        "children",
        "firstChild",
        "lastChild",
        "firstElementChild",
        "lastElementChild",
        "childElementCount",
    ] {
        let f = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let tpl = ctx.member_get(&obj, "host")?;
                if key == "ownerDocument" {
                    content_owner(ctx, &tpl)
                } else {
                    ctx.member_get(&tpl, key)
                }
            }),
        );
        ctx.define_accessor_value(&frag, key, Some(f), None, true);
    }
    let f = ctx.new_native_fn(
        "cloneNode",
        1,
        Rc::new(|ctx, obj, args| {
            let doc = global(ctx, "document")?;
            let copy = invoke(ctx, &doc, "createDocumentFragment", &[])?;
            let owner = ctx.member_get(&obj, "ownerDocument")?;
            hidden(ctx, &copy, "__creationDocument", owner)?;
            if arg(args, 0).boolean_value(ctx) {
                let kids = ctx.member_get(&obj, "childNodes")?;
                for child in items(ctx, &kids)? {
                    let cloned = invoke(ctx, &child, "cloneNode", &[Bool(true)])?;
                    invoke(ctx, &copy, "appendChild", &[cloned])?;
                }
            }
            Ok(copy)
        }),
    );
    hidden(ctx, &frag, "cloneNode", f)?;
    hidden(ctx, &tpl, "__contentFrag", frag.clone())?;
    Ok(frag)
}
fn adopt(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let Some(n) = wrappers::node_id(ctx, arg(args, 0)) else {
        return Ok(Undefined);
    };
    let state = host_state(ctx);
    let mut pending = vec![n];
    while let Some(id) = pending.pop() {
        pending.extend(state.doc.borrow().get(id).children.iter().copied());
        let Some(obj) = cached(ctx, id) else { continue };
        let shadow = ctx.member_get(&obj, "__shadow")?;
        if shadow.as_obj().is_none() {
            continue;
        }
        let doc = owner(ctx, &obj)?;
        if flag(ctx, &doc, "__isFrameDoc")? {
            let sheets = ctx.member_get(&shadow, "adoptedStyleSheets")?;
            if sheets.as_obj().is_some() && flag(ctx, &sheets, "length")? {
                invoke(ctx, &sheets, "splice", &[Num(0.)])?;
            }
        }
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "templates.owners", map);
    let proto = prototype(ctx, "HTMLTemplateElement")?;
    let get = ctx.new_native_fn("get content", 0, Rc::new(content));
    ctx.define_accessor_value(&proto, "content", Some(get), None, true);
    let get = ctx.new_native_fn(
        "__ownerDocumentOf",
        1,
        Rc::new(|ctx, _, args| owner(ctx, arg(args, 0))),
    );
    set_host_value(ctx, "__ownerDocumentOf", get)?;
    let f = ctx.new_native_fn("__adoptOnInsert", 1, Rc::new(adopt));
    set_host_value(ctx, "__adoptOnInsert", f)
}
