//! Native HTML table row and cell insertion.
use super::*;
use dom::{NodeData, NodeId};

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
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

fn insert(ctx: &mut Ctx, id: NodeId, class: &str, index: i32) -> Js {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let cells = class == "HTMLTableRowElement";
    let table = class == "HTMLTableElement";
    let mut items = Vec::new();
    let mut last_body = None;
    if table {
        // table.rows lists header rows first and footer rows last, even
        // when the sections occur in a different order in the DOM.
        for group in ["thead", "tbody", "tfoot"] {
            for &child in &doc.get(id).children {
                let tag = html_tag(&doc, child);
                if tag == group {
                    if tag == "tbody" {
                        last_body = Some(child);
                    }
                    items.extend(
                        doc.get(child)
                            .children
                            .iter()
                            .copied()
                            .filter(|&row| html_tag(&doc, row) == "tr"),
                    );
                } else if group == "tbody" && tag == "tr" {
                    items.push(child);
                }
            }
        }
    } else {
        items.extend(doc.get(id).children.iter().copied().filter(|&child| {
            let tag = html_tag(&doc, child);
            if cells {
                matches!(tag, "td" | "th")
            } else {
                tag == "tr"
            }
        }));
    }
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
