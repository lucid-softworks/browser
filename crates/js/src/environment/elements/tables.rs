//! Live HTML table collections, section accessors and insertion.
use super::*;
use dom::{NodeData, NodeId};

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    for (class, keys) in [
        (
            "HTMLTableElement",
            &["caption", "tHead", "tFoot", "tBodies", "rows"][..],
        ),
        ("HTMLTableSectionElement", &["rows"][..]),
        (
            "HTMLTableRowElement",
            &["cells", "rowIndex", "sectionRowIndex"][..],
        ),
        ("HTMLTableCellElement", &["cellIndex"][..]),
    ] {
        let proto = prototype(ctx, class)?;
        for &key in keys {
            let get = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, el, _| {
                    let id = reflection::checked_receiver(ctx, &el, class)?;
                    match key {
                        "caption" | "tHead" | "tFoot" => section(ctx, id, key),
                        "rows" | "cells" | "tBodies" => collection(ctx, el, id, key),
                        _ => Ok(Num(index_of(&host_state(ctx).doc.borrow(), id, key))),
                    }
                }),
            );
            let set = matches!(key, "caption" | "tHead" | "tFoot").then(|| {
                ctx.new_native_fn(
                    &format!("set {key}"),
                    1,
                    Rc::new(move |ctx, el, args| {
                        let id = reflection::checked_receiver(ctx, &el, class)?;
                        set_section(ctx, id, key, arg(args, 0))
                    }),
                )
            });
            ctx.define_accessor_value(&proto, key, Some(get), set, true);
        }
    }
    let table = prototype(ctx, "HTMLTableElement")?;
    for (key, suffix) in [
        ("caption", "Caption"),
        ("tHead", "THead"),
        ("tFoot", "TFoot"),
    ] {
        for action in ["create", "delete"] {
            let method = format!("{action}{suffix}");
            let f = ctx.new_native_fn(
                &method,
                0,
                Rc::new(move |ctx, el, _| {
                    let id = reflection::checked_receiver(ctx, &el, "HTMLTableElement")?;
                    if action == "delete" {
                        return set_section(ctx, id, key, &Null);
                    }
                    let existing = section(ctx, id, key)?;
                    if !matches!(existing, Null) {
                        return Ok(existing);
                    }
                    let child = creation::create(ctx, &[Value::str(section_tag(key))], false)?;
                    set_section(ctx, id, key, &child)?;
                    Ok(child)
                }),
            );
            hidden(ctx, &table, &method, f)?;
        }
    }
    for (class, method) in [
        ("HTMLTableElement", "insertRow"),
        ("HTMLTableSectionElement", "insertRow"),
        ("HTMLTableRowElement", "insertCell"),
    ] {
        let proto = prototype(ctx, class)?;
        let f = ctx.new_native_fn(
            method,
            0,
            Rc::new(move |ctx, el, args| {
                let id = reflection::checked_receiver(ctx, &el, class)?;
                let index = match arg(args, 0) {
                    Undefined => -1,
                    value => {
                        ctx.coerce_number(value)?.trunc().rem_euclid(4294967296.) as u32 as i32
                    }
                };
                insert(ctx, id, class, index)
            }),
        );
        hidden(ctx, &proto, method, f)?;
    }
    Ok(())
}

fn html_tag(doc: &dom::Document, id: NodeId) -> &str {
    match &doc.get(id).data {
        NodeData::Element(e)
            if e.namespace
                .as_deref()
                .is_none_or(|ns| ns == "http://www.w3.org/1999/xhtml") =>
        {
            &e.tag
        }
        _ => "",
    }
}

fn section_tag(key: &str) -> &'static str {
    if key == "caption" {
        "caption"
    } else if key == "tHead" {
        "thead"
    } else {
        "tfoot"
    }
}

fn section(ctx: &mut Ctx, id: NodeId, key: &str) -> Js {
    let state = host_state(ctx);
    let found = {
        let doc = state.doc.borrow();
        doc.get(id)
            .children
            .iter()
            .copied()
            .find(|&child| html_tag(&doc, child) == section_tag(key))
    };
    found.map_or(Ok(Null), |node| creation::document::wrap(ctx, node))
}

fn set_section(ctx: &mut Ctx, id: NodeId, key: &str, value: &Value) -> Js {
    let state = host_state(ctx);
    let remove = matches!(value, Null | Undefined);
    if !remove {
        let node = reflection::checked_receiver(
            ctx,
            value,
            if key == "caption" {
                "HTMLTableCaptionElement"
            } else {
                "HTMLTableSectionElement"
            },
        )?;
        if html_tag(&state.doc.borrow(), node) != section_tag(key) {
            return Err(exception(
                ctx,
                "HierarchyRequestError",
                "Wrong table section",
            ));
        }
    }
    let old = section(ctx, id, key)?;
    if !matches!(old, Null) {
        crate::mutations::remove_child(ctx, id, old)?;
    }
    if !remove {
        let before = if key == "caption" {
            state.doc.borrow().get(id).children.first().copied()
        } else if key == "tHead" {
            let doc = state.doc.borrow();
            doc.get(id).children.iter().copied().find(|&child| {
                matches!(doc.get(child).data, NodeData::Element(_))
                    && !matches!(html_tag(&doc, child), "caption" | "colgroup")
            })
        } else {
            None
        };
        let reference = before.map_or(Ok(Null), |n| creation::document::wrap(ctx, n))?;
        crate::mutations::insert_before(ctx, id, value.clone(), reference)?;
    }
    Ok(Undefined)
}

fn collection(ctx: &mut Ctx, el: Value, id: NodeId, key: &'static str) -> Js {
    let state = reflection::wrapper_state(ctx, &el)?;
    let cached = ctx.member_get(&state, key)?;
    if cached.as_obj().is_some() {
        return Ok(cached);
    }
    let resolve = ctx.new_native_fn(
        "resolveTableItems",
        0,
        Rc::new(move |ctx, _, _| {
            let ids = items(&host_state(ctx).doc.borrow(), id, key).0;
            let values = ids
                .into_iter()
                .map(|n| creation::document::wrap(ctx, n))
                .collect::<Js<Vec<_>>>()?;
            Ok(ctx.make_array(values))
        }),
    );
    let list = call(ctx, "__makeHTMLCollection", &[resolve, Bool(true)])?;
    ctx.member_set(&state, key, list.clone())?;
    Ok(list)
}

fn index_of(doc: &dom::Document, id: NodeId, key: &str) -> f64 {
    let Some(mut parent) = doc.get(id).parent else {
        return -1.;
    };
    let tag = html_tag(doc, parent);
    let list = if key == "cellIndex" {
        if tag != "tr" {
            return -1.;
        }
        "cells"
    } else {
        if matches!(tag, "thead" | "tbody" | "tfoot") {
            if key == "rowIndex" {
                let Some(table) = doc
                    .get(parent)
                    .parent
                    .filter(|&n| html_tag(doc, n) == "table")
                else {
                    return -1.;
                };
                parent = table;
            }
        } else if tag != "table" {
            return -1.;
        }
        "rows"
    };
    items(doc, parent, list)
        .0
        .iter()
        .position(|&item| item == id)
        .map_or(-1., |i| i as f64)
}

// Share row order with insertRow, including direct tr children among the bodies.
fn items(doc: &dom::Document, id: NodeId, key: &str) -> (Vec<NodeId>, Option<NodeId>) {
    let mut items = Vec::new();
    let mut last_body = None;
    if key == "rows" && html_tag(doc, id) == "table" {
        // table.rows lists header rows first and footer rows last, even
        // when the sections occur in a different order in the DOM.
        for group in ["thead", "tbody", "tfoot"] {
            for &child in &doc.get(id).children {
                let tag = html_tag(doc, child);
                if tag == group {
                    if tag == "tbody" {
                        last_body = Some(child);
                    }
                    items.extend(
                        doc.get(child)
                            .children
                            .iter()
                            .copied()
                            .filter(|&row| html_tag(doc, row) == "tr"),
                    );
                } else if group == "tbody" && tag == "tr" {
                    items.push(child);
                }
            }
        }
    } else {
        items.extend(doc.get(id).children.iter().copied().filter(|&child| {
            let tag = html_tag(doc, child);
            if key == "tBodies" {
                tag == "tbody"
            } else if key == "cells" {
                matches!(tag, "td" | "th")
            } else {
                tag == "tr"
            }
        }));
    }
    (items, last_body)
}

fn insert(ctx: &mut Ctx, id: NodeId, class: &str, index: i32) -> Js {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let cells = class == "HTMLTableRowElement";
    let table = class == "HTMLTableElement";
    let (items, last_body) = items(&doc, id, if cells { "cells" } else { "rows" });
    if index < -1 || index > items.len() as i32 {
        drop(doc);
        return Err(exception(
            ctx,
            "IndexSizeError",
            "Table index out of bounds",
        ));
    }
    let before = items.get(index as usize).copied();
    let parent = before
        .or_else(|| items.last().copied())
        .and_then(|node| doc.get(node).parent)
        .or(last_body);
    drop(doc);
    let parent = match parent {
        Some(p) => p,
        None if table => {
            let body = creation::create(ctx, &[Value::str("tbody")], false)?;
            let body_id = controls::node(ctx, &body)?;
            crate::mutations::insert_before(ctx, id, body, Null)?;
            body_id
        }
        None => id,
    };
    let reference = match before {
        Some(node) => creation::document::wrap(ctx, node)?,
        None => Null,
    };
    let item = creation::create(ctx, &[Value::str(if cells { "td" } else { "tr" })], false)?;
    crate::mutations::insert_before(ctx, parent, item.clone(), reference)?;
    Ok(item)
}
