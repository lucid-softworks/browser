//! Editing commands and keyboard input share the document's live selection.
use super::*;
use activation::{attr, tag};
pub(super) mod deletion;
mod link;
mod script;
mod text;

pub(super) fn install(ctx: &mut Ctx, doc: &Value) -> Js<()> {
    hidden(ctx, doc, "__paragraphSeparator", Value::str("div"))?;
    hidden(ctx, doc, "__styleWithCSS", Bool(false))?;
    methods(
        ctx,
        doc,
        &[
            ("queryCommandSupported", 1),
            ("queryCommandEnabled", 1),
            ("queryCommandState", 1),
            ("queryCommandValue", 1),
            ("queryCommandIndeterm", 1),
        ],
        query,
    )?;
    methods(ctx, doc, &[("execCommand", 1)], command)
}

fn command(ctx: &mut Ctx, doc: Value, _: &str, args: &[Value]) -> Js {
    let name = ctx.coerce_string(arg(args, 0))?.to_ascii_lowercase();
    let value = arg(args, 2);
    Ok(Bool(match name.as_str() {
        "defaultparagraphseparator" => {
            let separator = ctx.coerce_string(value)?.to_ascii_lowercase();
            if !matches!(separator.as_str(), "div" | "p") {
                return Ok(Bool(false));
            }
            ctx.member_set(&doc, "__paragraphSeparator", Value::str(separator))?;
            true
        }
        "delete" | "forwarddelete" => edit(ctx, None, Edit::Delete(name == "forwarddelete"))?,
        "superscript" | "subscript" => script::toggle(ctx, &name)?,
        "italic" => {
            let sel = call(ctx, "getSelection", &[])?;
            if !flag(ctx, &sel, "rangeCount")? || !flag(ctx, &sel, "isCollapsed")? {
                return Ok(Bool(false));
            }
            let range = invoke(ctx, &sel, "getRangeAt", &[Num(0.)])?;
            let toggle = !flag(ctx, &range, "__typingItalic")?;
            hidden(ctx, &range, "__typingItalic", Bool(toggle))?;
            true
        }
        "stylewithcss" => {
            let enabled = !ctx.coerce_string(value)?.eq_ignore_ascii_case("false");
            ctx.member_set(&doc, "__styleWithCSS", Bool(enabled))?;
            true
        }
        "createlink" => {
            let url = ctx.coerce_string(value)?;
            !url.is_empty() && link::apply(ctx, &url)?
        }
        "removeformat" => format::remove(ctx)?,
        "inserthorizontalrule" => html_fragment::insert_element(ctx, "hr", None)?,
        "insertimage" => {
            let url = ctx.coerce_string(value)?;
            !url.is_empty() && html_fragment::insert_element(ctx, "img", Some(&url))?
        }
        "inserthtml" => {
            let html = ctx.coerce_string(value)?;
            insert_html(ctx, &html)?
        }
        "insertparagraph" | "insertlinebreak" => {
            insert(ctx, None, "\n", name == "insertlinebreak")?
        }
        "inserttext" => {
            let text = ctx.coerce_string(value)?;
            insert(ctx, None, &text, false)?
        }
        _ => false,
    }))
}

mod format;
mod html_fragment;
use html_fragment::insert_html;

fn query(ctx: &mut Ctx, doc: Value, op: &str, args: &[Value]) -> Js {
    let name = ctx.coerce_string(arg(args, 0))?.to_ascii_lowercase();
    if matches!(name.as_str(), "subscript" | "superscript") {
        return script::query(ctx, &name, op);
    }
    let global = matches!(name.as_str(), "stylewithcss" | "defaultparagraphseparator");
    let supported = global
        || matches!(
            name.as_str(),
            "removeformat" | "inserthtml" | "inserthorizontalrule" | "insertimage" | "createlink"
        );
    Ok(match op {
        "queryCommandSupported" => Bool(supported),
        "queryCommandEnabled" => Bool(supported && (global || active_range(ctx)?.is_some())),
        "queryCommandValue" if name == "defaultparagraphseparator" => {
            ctx.member_get(&doc, "__paragraphSeparator")?
        }
        "queryCommandValue" => Value::str(""),
        "queryCommandState" if name == "stylewithcss" => ctx.member_get(&doc, "__styleWithCSS")?,
        _ => Bool(false),
    })
}

fn rich_host(ctx: &mut Ctx, mut node: Value) -> Js {
    while node.boolean_value(ctx) {
        if number(ctx, &node, "nodeType")? == 1. && activation::has(ctx, &node, "contenteditable") {
            if let Value::Str(mode) = attr(ctx, &node, "contenteditable")? {
                if mode.is_empty() || mode.eq_ignore_ascii_case("true") {
                    return Ok(node);
                }
                if mode.eq_ignore_ascii_case("false") || mode.eq_ignore_ascii_case("plaintext-only")
                {
                    break;
                }
            }
        }
        node = ctx.member_get(&node, "parentElement")?;
    }
    Ok(Null)
}

/// Both endpoints must belong to the same rich-text editing host.
fn active_range(ctx: &mut Ctx) -> Js<Option<(Value, Value, Value)>> {
    let sel = call(ctx, "getSelection", &[])?;
    if !flag(ctx, &sel, "rangeCount")? {
        return Ok(None);
    }
    let range = invoke(ctx, &sel, "getRangeAt", &[Num(0.)])?;
    let start = ctx.member_get(&range, "startContainer")?;
    let end = ctx.member_get(&range, "endContainer")?;
    let host = rich_host(ctx, start)?;
    let other = rich_host(ctx, end)?;
    Ok(
        (host.boolean_value(ctx) && ctx.values_strict_equal(&host, &other))
            .then_some((sel, range, host)),
    )
}

fn create(ctx: &mut Ctx, tag: &str) -> Js {
    let doc = global(ctx, "document")?;
    invoke(ctx, &doc, "createElement", &[Value::str(tag)])
}
fn text_node(ctx: &mut Ctx, text: &str) -> Js {
    let doc = global(ctx, "document")?;
    invoke(ctx, &doc, "createTextNode", &[Value::str(text)])
}
fn put(ctx: &mut Ctx, parent: &Value, child: &Value, before: &Value) -> Js<()> {
    invoke(
        ctx,
        parent,
        "insertBefore",
        &[child.clone(), before.clone()],
    )?;
    Ok(())
}
fn collapse(ctx: &mut Ctx, sel: &Value, node: &Value, offset: f64) -> Js<()> {
    invoke(ctx, sel, "collapse", &[node.clone(), Num(offset)])?;
    Ok(())
}
fn computed(ctx: &mut Ctx, node: &Value, property: &str) -> Js<Rc<str>> {
    let style = call(ctx, "getComputedStyle", std::slice::from_ref(node))?;
    field(ctx, &style, property)
}

/// Resolve a UTF-16 text offset to a boundary between children, splitting
/// only when there is text on both sides of the caret.
fn boundary(ctx: &mut Ctx, node: &Value, offset: f64) -> Js<(Value, Value)> {
    if number(ctx, node, "nodeType")? == 3. {
        let parent = ctx.member_get(node, "parentNode")?;
        let before = if offset == 0. {
            node.clone()
        } else if offset == number(ctx, node, "length")? {
            ctx.member_get(node, "nextSibling")?
        } else {
            invoke(ctx, node, "splitText", &[Num(offset)])?
        };
        Ok((parent, before))
    } else {
        let children = ctx.member_get(node, "childNodes")?;
        let before = invoke(ctx, &children, "item", &[Num(offset)])?;
        Ok((node.clone(), before))
    }
}

fn placeholder(ctx: &mut Ctx, node: &Value) -> Js<()> {
    if !flag(ctx, node, "firstChild")? {
        let br = create(ctx, "br")?;
        put(ctx, node, &br, &Null)?;
    }
    Ok(())
}

fn line_break(ctx: &mut Ctx, sel: &Value, parent: &Value, before: &Value, italic: bool) -> Js<()> {
    let pre = matches!(
        computed(ctx, parent, "whiteSpace")?.as_ref(),
        "pre" | "pre-wrap" | "pre-line" | "break-spaces"
    );
    let node = if pre {
        text_node(ctx, "\n")?
    } else {
        create(ctx, "br")?
    };
    put(ctx, parent, &node, before)?;
    let range = invoke(ctx, sel, "getRangeAt", &[Num(0.)])?;
    if !before.boolean_value(ctx) {
        let br = create(ctx, "br")?;
        put(ctx, parent, &br, &Null)?;
    }
    if italic {
        let i = create(ctx, "i")?;
        let next = ctx.member_get(&node, "nextSibling")?;
        put(ctx, parent, &i, &next)?;
        collapse(ctx, sel, &i, 0.)
    } else {
        invoke(ctx, &range, "setStartAfter", &[node])?;
        invoke(ctx, &range, "collapse", &[Bool(true)])?;
        Ok(())
    }
}

fn block_sibling(ctx: &mut Ctx, node: &Value) -> Js<bool> {
    Ok(number(ctx, node, "nodeType")? == 1.
        && matches!(
            computed(ctx, node, "display")?.as_ref(),
            "block" | "flex" | "grid" | "table" | "list-item"
        ))
}

/// Keep adjacent block siblings outside the newly wrapped inline run.
fn move_tail(ctx: &mut Ctx, mut first: Value, destination: &Value, at_host: bool) -> Js {
    while first.boolean_value(ctx) {
        if at_host && block_sibling(ctx, &first)? {
            break;
        }
        let next = ctx.member_get(&first, "nextSibling")?;
        put(ctx, destination, &first, &Null)?;
        first = next;
    }
    Ok(first)
}

/// Split each ancestor up to the paragraph. Move the original following
/// siblings and clone just the formatting chain that straddled the caret.
fn split(
    ctx: &mut Ctx,
    sel: &Value,
    host: &Value,
    mut parent: Value,
    mut before: Value,
    italic: bool,
) -> Js<()> {
    let mut right = Null;
    let mut caret = Null;
    let doc = global(ctx, "document")?;
    let mut separator = field(ctx, &doc, "__paragraphSeparator")?;
    loop {
        let at_host = ctx.values_strict_equal(host, &parent);
        let block = matches!(tag(ctx, &parent).as_str(), "div" | "p");
        let paragraph = block && computed(ctx, &parent, "display")?.as_ref() == "block";
        if block && !paragraph {
            // A paragraph with an inline display still requires a wrapper
            // that can legally contain a paragraph element.
            separator = "div".into();
        }
        let next = if at_host {
            create(ctx, &separator)?
        } else {
            let copy = invoke(ctx, &parent, "cloneNode", &[Bool(false)])?;
            invoke(ctx, &copy, "removeAttribute", &[Value::str("id")])?;
            copy
        };
        if right.boolean_value(ctx) {
            put(ctx, &next, &right, &Null)?;
        }
        let stop = move_tail(ctx, before, &next, at_host)?;
        if !caret.boolean_value(ctx) {
            caret = next.clone();
            if !at_host {
                placeholder(ctx, &parent)?;
            }
        }
        if at_host {
            let left = create(ctx, &separator)?;
            let mut first = stop.clone();
            loop {
                let prev = if first.boolean_value(ctx) {
                    ctx.member_get(&first, "previousSibling")?
                } else {
                    ctx.member_get(host, "lastChild")?
                };
                if !prev.boolean_value(ctx) || block_sibling(ctx, &prev)? {
                    break;
                }
                first = prev;
            }
            move_tail(ctx, first, &left, true)?;
            placeholder(ctx, &left)?;
            put(ctx, host, &left, &stop)?;
            put(ctx, host, &next, &stop)?;
            break;
        }
        before = ctx.member_get(&parent, "nextSibling")?;
        parent = ctx.member_get(&parent, "parentNode")?;
        if paragraph {
            put(ctx, &parent, &next, &before)?;
            break;
        }
        right = next;
    }
    if italic {
        let i = create(ctx, "i")?;
        let first = ctx.member_get(&caret, "firstChild")?;
        put(ctx, &caret, &i, &first)?;
        caret = i;
    }
    placeholder(ctx, &caret)?;
    collapse(ctx, sel, &caret, 0.)
}

pub(super) fn insert(ctx: &mut Ctx, target: Option<&Value>, text: &str, soft: bool) -> Js<bool> {
    edit(ctx, target, Edit::Insert(text, soft))
}

enum Edit<'a> {
    Insert(&'a str, bool),
    Delete(bool),
}

fn edit(ctx: &mut Ctx, target: Option<&Value>, action: Edit<'_>) -> Js<bool> {
    let sel = call(ctx, "getSelection", &[])?;
    if !flag(ctx, &sel, "rangeCount")? || !flag(ctx, &sel, "isCollapsed")? {
        return Ok(false);
    }
    let node = ctx.member_get(&sel, "anchorNode")?;
    let offset = number(ctx, &sel, "anchorOffset")?;
    let mut host = if number(ctx, &node, "nodeType")? == 3. {
        ctx.member_get(&node, "parentElement")?
    } else {
        node.clone()
    };
    let mut in_paragraph = false;
    while host.boolean_value(ctx) && !activation::has(ctx, &host, "contenteditable") {
        in_paragraph |= matches!(tag(ctx, &host).as_str(), "div" | "p")
            && computed(ctx, &host, "display")?.as_ref() == "block";
        host = ctx.member_get(&host, "parentElement")?;
    }
    if !host.boolean_value(ctx) || target.is_some_and(|el| !ctx.values_strict_equal(el, &host)) {
        return Ok(false);
    }
    let mode = attr(ctx, &host, "contenteditable")?;
    if !matches!(&mode,Value::Str(s) if matches!(s.to_ascii_lowercase().as_str(),""|"true"|"plaintext-only"))
    {
        return Ok(false);
    }
    let (text, soft) = match action {
        Edit::Delete(forward) => {
            return text::delete(ctx, &sel, &host, node, offset as usize, forward)
        }
        Edit::Insert(text, soft) => (text, soft),
    };
    let range = invoke(ctx, &sel, "getRangeAt", &[Num(0.)])?;
    let italic = flag(ctx, &range, "__typingItalic")?;
    if text.is_empty() {
        return Ok(true);
    }
    if text != "\n" && script::insert(ctx, &sel, &range, &host, text)? {
        return Ok(true);
    }
    if text != "\n" && number(ctx, &node, "nodeType")? == 3. {
        text::insert(ctx, &sel, &node, offset as usize, text)?;
        return Ok(true);
    }
    let (parent, before) = boundary(ctx, &node, offset)?;
    if text == "\n" {
        if soft
            || matches!(&mode,Value::Str(s) if s.eq_ignore_ascii_case("plaintext-only"))
            || !in_paragraph
                && (tag(ctx, &host) != "div"
                    || computed(ctx, &host, "display")?.as_ref() != "block")
        {
            line_break(ctx, &sel, &parent, &before, italic)?;
        } else {
            split(ctx, &sel, &host, parent, before, italic)?;
        }
    } else {
        let n = text_node(ctx, "")?;
        put(ctx, &parent, &n, &before)?;
        if before.boolean_value(ctx)
            && tag(ctx, &before) == "br"
            && !flag(ctx, &before, "nextSibling")?
        {
            invoke(ctx, &parent, "removeChild", &[before])?;
        }
        text::insert(ctx, &sel, &n, 0, text)?;
    }
    Ok(true)
}
