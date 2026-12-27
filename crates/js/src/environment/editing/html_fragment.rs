//! Native insertHTML editing command.
use super::*;

/// Include inline wrappers at the edges when the selection contains their
/// entire contents, so newly inserted markup does not inherit deleted styles.
fn expand_edge(ctx: &mut Ctx, range: &Value, host: &Value, start: bool) -> Js<()> {
    let mut node = ctx.member_get(
        range,
        if start {
            "startContainer"
        } else {
            "endContainer"
        },
    )?;
    let offset = number(ctx, range, if start { "startOffset" } else { "endOffset" })?;
    let edge = if start {
        0.
    } else if number(ctx, &node, "nodeType")? == 3. {
        number(ctx, &node, "length")?
    } else {
        let children = ctx.member_get(&node, "childNodes")?;
        number(ctx, &children, "length")?
    };
    if edge != offset {
        return Ok(());
    }
    loop {
        if format::candidate(ctx, &node, host) {
            invoke(
                ctx,
                range,
                if start {
                    "setStartBefore"
                } else {
                    "setEndAfter"
                },
                std::slice::from_ref(&node),
            )?;
        } else if number(ctx, &node, "nodeType")? != 3. {
            break;
        }
        if flag(
            ctx,
            &node,
            if start {
                "previousSibling"
            } else {
                "nextSibling"
            },
        )? {
            break;
        }
        node = ctx.member_get(&node, "parentNode")?;
    }
    Ok(())
}

/// Move an inserted block out of a phrasing-only parent, keeping the
/// surrounding runs in separate copies of their original container.
fn fix_parents(ctx: &mut Ctx, mut node: Value, host: &Value) -> Js {
    if number(ctx, &node, "nodeType")? != 1. {
        return Ok(node);
    }
    let mut child = tag(ctx, &node);
    loop {
        let parent = ctx.member_get(&node, "parentNode")?;
        let outer = tag(ctx, &parent);
        let can_split = !ctx.values_strict_equal(&parent, host);
        let list = matches!(outer.as_str(), "ul" | "dir" | "ol");
        if child == "li" && !list && (outer != "li" || !can_split) {
            let doc = global(ctx, "document")?;
            let sep = field(ctx, &doc, "__paragraphSeparator")?;
            let block = create(ctx, &sep)?;
            let first = ctx.member_get(&node, "firstChild")?;
            move_tail(ctx, first, &block, false)?;
            put(ctx, &parent, &block, &node)?;
            invoke(ctx, &parent, "removeChild", &[node])?;
            node = block;
            child = tag(ctx, &node);
        }
        let term = matches!(child.as_str(), "dt" | "dd");
        if term && !matches!(outer.as_str(), "dt" | "dd" | "dl") {
            let dl = create(ctx, "dl")?;
            put(ctx, &parent, &dl, &node)?;
            put(ctx, &dl, &node, &Null)?;
            node = dl;
            child = "dl".into();
        }
        let block = matches!(
            child.as_str(),
            "p" | "div"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "ol"
                | "ul"
                | "dl"
                | "blockquote"
                | "hr"
                | "pre"
                | "table"
        );
        let invalid = child == outer && matches!(child.as_str(), "a" | "nobr" | "li")
            || term && matches!(outer.as_str(), "dt" | "dd")
            || block
                && (list
                    || format::candidate(ctx, &parent, host) && (child != "hr" || outer != "ins")
                    || child == "hr"
                        && matches!(
                            outer.as_str(),
                            "a" | "hgroup"
                                | "pre"
                                | "listing"
                                | "xmp"
                                | "marquee"
                                | "ruby"
                                | "rp"
                                | "rt"
                        )
                    || matches!(
                        outer.as_str(),
                        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                    ));
        if !can_split || !invalid {
            return Ok(node);
        }
        format::lift(ctx, &node, &parent)?;
    }
}

pub(super) fn insert_html(ctx: &mut Ctx, html: &str) -> Js<bool> {
    let Some((sel, range, host)) = active_range(ctx)? else {
        return Ok(false);
    };
    let fragment = invoke(
        ctx,
        &range,
        "createContextualFragment",
        &[Value::str(html.replace('\0', ""))],
    )?;
    insert_fragment(ctx, sel, range, host, fragment, false)
}

pub(super) fn insert_element(ctx: &mut Ctx, name: &str, src: Option<&str>) -> Js<bool> {
    let Some((sel, range, host)) = active_range(ctx)? else {
        return Ok(false);
    };
    let document = global(ctx, "document")?;
    let fragment = invoke(ctx, &document, "createDocumentFragment", &[])?;
    let element = create(ctx, name)?;
    if let Some(src) = src {
        // Keep the supplied URL as attribute data, including any quotes.
        invoke(
            ctx,
            &element,
            "setAttribute",
            &[Value::str("src"), Value::str(src)],
        )?;
    }
    put(ctx, &fragment, &element, &Null)?;
    insert_fragment(ctx, sel, range, host, fragment, name == "img")
}

// A DOM range deletes every node it covers. Editing commands must instead
// leave non-editable descendants intact and keep the insertion in its cell.
fn delete_selection(ctx: &mut Ctx, range: &Value, host: &Value) -> Js<()> {
    let start = ctx.member_get(range, "startContainer")?;
    let offset = ctx.member_get(range, "startOffset")?;
    let mut parent = start.clone();
    let mut in_cell = false;
    while parent.boolean_value(ctx) && !ctx.values_strict_equal(&parent, host) {
        if matches!(tag(ctx, &parent).as_str(), "td" | "th") {
            in_cell = true;
            break;
        }
        parent = ctx.member_get(&parent, "parentNode")?;
    }
    let mut stack = vec![ctx.member_get(range, "commonAncestorContainer")?];
    while let Some(node) = stack.pop() {
        if number(ctx, &node, "nodeType")? != 1.
            || !invoke(ctx, range, "intersectsNode", std::slice::from_ref(&node))?
                .boolean_value(ctx)
        {
            continue;
        }
        if !ctx.values_strict_equal(&node, host) && activation::has(ctx, &node, "contenteditable") {
            // Work from right to left so each remaining boundary stays live.
            let tail = invoke(ctx, range, "cloneRange", &[])?;
            invoke(ctx, &tail, "setStartAfter", std::slice::from_ref(&node))?;
            invoke(ctx, &tail, "deleteContents", &[])?;
            invoke(ctx, range, "setEndBefore", &[node])?;
        } else {
            let children = ctx.member_get(&node, "children")?;
            stack.extend(items(ctx, &children)?);
        }
    }
    invoke(ctx, range, "deleteContents", &[])?;
    if in_cell {
        invoke(ctx, range, "setStart", &[start, offset])?;
        invoke(ctx, range, "collapse", &[Bool(true)])?;
    }
    Ok(())
}

fn insert_fragment(
    ctx: &mut Ctx,
    sel: Value,
    range: Value,
    host: Value,
    fragment: Value,
    image: bool,
) -> Js<bool> {
    if !flag(ctx, &range, "collapsed")? {
        expand_edge(ctx, &range, &host, true)?;
        expand_edge(ctx, &range, &host, false)?;
        delete_selection(ctx, &range, &host)?;
    }
    let node = ctx.member_get(&range, "startContainer")?;
    let offset = number(ctx, &range, "startOffset")?;
    let last = ctx.member_get(&fragment, "lastChild")?;
    if !last.boolean_value(ctx) {
        collapse(ctx, &sel, &node, offset)?;
        return Ok(true);
    }
    let (parent, before) = boundary(ctx, &node, offset)?;
    let children = ctx.member_get(&fragment, "childNodes")?;
    let mut inserted = items(ctx, &children)?;
    let outer = tag(ctx, &parent);
    // In a preformatted context keep one pre element. Table cells outside
    // a row contribute their contents, not another nested cell.
    if inserted.len() == 1
        && (outer == "pre" && tag(ctx, &last) == "pre"
            || matches!(tag(ctx, &last).as_str(), "td" | "th") && outer != "tr")
    {
        let first = ctx.member_get(&last, "firstChild")?;
        move_tail(ctx, first, &fragment, false)?;
        invoke(ctx, &fragment, "removeChild", &[last])?;
        let children = ctx.member_get(&fragment, "childNodes")?;
        inserted = items(ctx, &children)?;
    }
    if inserted.is_empty() {
        return Ok(true);
    }
    let mut reference = before;
    if inserted.len() == 1
        && tag(ctx, &inserted[0]) == "hr"
        && reference.boolean_value(ctx)
        && number(ctx, &reference, "nodeType")? == 3.
        && !flag(ctx, &reference, "length")?
    {
        let next = ctx.member_get(&reference, "nextSibling")?;
        invoke(ctx, &parent, "removeChild", &[reference])?;
        reference = next;
    }
    let only = ctx.member_get(&parent, "firstChild")?;
    if tag(ctx, &only) == "br" && !flag(ctx, &only, "nextSibling")? {
        if outer == "li"
            && !ctx.values_strict_equal(&parent, &host)
            && inserted.len() == 1
            && matches!(tag(ctx, &inserted[0]).as_str(), "ol" | "ul")
        {
            let list = ctx.member_get(&parent, "parentNode")?;
            let items = ctx.member_get(&inserted[0], "childNodes")?;
            let entries = super::items(ctx, &items)?;
            if !entries.is_empty() {
                for item in &entries {
                    put(ctx, &list, item, &parent)?;
                }
                invoke(ctx, &list, "removeChild", &[parent])?;
                invoke(
                    ctx,
                    &range,
                    "setStartAfter",
                    &[entries.last().unwrap().clone()],
                )?;
                let index = number(ctx, &range, "startOffset")?;
                collapse(ctx, &sel, &list, index)?;
                return Ok(true);
            }
        }
        invoke(ctx, &parent, "removeChild", &[only])?;
        reference = Null;
    }
    put(ctx, &parent, &fragment, &reference)?;
    let mut end = Null;
    for child in inserted {
        end = fix_parents(ctx, child, &host)?;
        // insertImage splits surrounding inline formatting, while an image
        // parsed by insertHTML retains the fragment's formatting context.
        if image {
            loop {
                let wrapper = ctx.member_get(&end, "parentNode")?;
                if !format::candidate(ctx, &wrapper, &host) {
                    break;
                }
                format::lift(ctx, &end, &wrapper)?;
            }
        }
    }
    invoke(ctx, &range, "setStartAfter", &[end])?;
    let container = ctx.member_get(&range, "startContainer")?;
    let index = number(ctx, &range, "startOffset")?;
    collapse(ctx, &sel, &container, index)?;
    Ok(true)
}
