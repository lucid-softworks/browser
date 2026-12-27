//! Remove inline formatting without replacing the editing host or reparsing its contents.
use super::*;

pub(super) fn candidate(ctx: &mut Ctx, node: &Value, host: &Value) -> bool {
    !ctx.values_strict_equal(node, host)
        && matches!(
            tag(ctx, node).as_str(),
            "abbr"
                | "acronym"
                | "b"
                | "bdi"
                | "bdo"
                | "big"
                | "blink"
                | "cite"
                | "code"
                | "dfn"
                | "em"
                | "font"
                | "i"
                | "ins"
                | "kbd"
                | "mark"
                | "nobr"
                | "q"
                | "s"
                | "samp"
                | "small"
                | "span"
                | "strike"
                | "strong"
                | "sub"
                | "sup"
                | "tt"
                | "u"
                | "var"
        )
}

/// Lift one selected run through a wrapper. Only clone the right-hand
/// wrapper when both unselected sides exist, keeping IDs unique.
pub(super) fn lift(ctx: &mut Ctx, node: &Value, wrapper: &Value) -> Js<()> {
    let parent = ctx.member_get(wrapper, "parentNode")?;
    if !flag(ctx, node, "previousSibling")? {
        put(ctx, &parent, node, wrapper)?;
    } else {
        let after = ctx.member_get(wrapper, "nextSibling")?;
        let next = ctx.member_get(node, "nextSibling")?;
        put(ctx, &parent, node, &after)?;
        if next.boolean_value(ctx) {
            let right = invoke(ctx, wrapper, "cloneNode", &[Bool(false)])?;
            invoke(ctx, &right, "removeAttribute", &[Value::str("id")])?;
            move_tail(ctx, next, &right, false)?;
            put(ctx, &parent, &right, &after)?;
        }
    }
    if !flag(ctx, wrapper, "firstChild")? {
        invoke(ctx, &parent, "removeChild", std::slice::from_ref(wrapper))?;
    }
    Ok(())
}

/// An inline declaration on a paragraph cannot be split by cloning the
/// paragraph. Push emphasis down to a wrapper that can be split instead.
fn distribute_emphasis(ctx: &mut Ctx, block: &Value, host: &Value) -> Js<()> {
    if ctx.values_strict_equal(block, host)
        || !matches!(tag(ctx, block).as_str(), "p" | "div" | "li")
    {
        return Ok(());
    }
    let style = ctx.member_get(block, "style")?;
    for (key, value, element) in [("fontWeight", "bold", "b"), ("fontStyle", "italic", "i")] {
        if field(ctx, &style, key)?.as_ref() != value {
            continue;
        }
        let first = ctx.member_get(block, "firstChild")?;
        if !first.boolean_value(ctx) {
            continue;
        }
        let doc = global(ctx, "document")?;
        let wrapper = if flag(ctx, &doc, "__styleWithCSS")? {
            let span = create(ctx, "span")?;
            let inline = ctx.member_get(&span, "style")?;
            ctx.member_set(&inline, key, Value::str(value))?;
            span
        } else {
            create(ctx, element)?
        };
        ctx.member_set(&style, key, Value::str(""))?;
        if field(ctx, &style, "cssText")?.is_empty() {
            invoke(ctx, block, "removeAttribute", &[Value::str("style")])?;
        }
        let parent = ctx.member_get(block, "parentNode")?;
        if tag(ctx, &parent) == element && candidate(ctx, &parent, host) {
            lift(ctx, block, &parent)?;
        }
        move_tail(ctx, first, &wrapper, false)?;
        put(ctx, block, &wrapper, &Null)?;
    }
    Ok(())
}

pub(super) type Run = (Value, f64, f64, f64);

pub(super) fn selected_runs(ctx: &mut Ctx, range: &Value, host: &Value) -> Js<Vec<Run>> {
    collect_runs(ctx, range, host, false)
}

pub(super) fn collect_runs(
    ctx: &mut Ctx,
    range: &Value,
    host: &Value,
    include_breaks: bool,
) -> Js<Vec<Run>> {
    let start = ctx.member_get(range, "startContainer")?;
    let end = ctx.member_get(range, "endContainer")?;
    // Snapshot offsets before splitText and insertBefore adjust the live range.
    let mut runs = Vec::new();
    let mut stack = vec![host.clone()];
    while let Some(node) = stack.pop() {
        if !invoke(ctx, range, "intersectsNode", std::slice::from_ref(&node))?.boolean_value(ctx) {
            continue;
        }
        match number(ctx, &node, "nodeType")? as u8 {
            1 => {
                if !ctx.values_strict_equal(&node, host)
                    && activation::has(ctx, &node, "contenteditable")
                {
                    continue;
                }
                if include_breaks && tag(ctx, &node) == "br" {
                    runs.push((node, 0., 0., 0.));
                    continue;
                }
                let children = ctx.member_get(&node, "childNodes")?;
                stack.extend(items(ctx, &children)?.into_iter().rev());
            }
            3 => {
                let length = number(ctx, &node, "length")?;
                let a = if ctx.values_strict_equal(&node, &start) {
                    number(ctx, range, "startOffset")?
                } else {
                    0.
                };
                let b = if ctx.values_strict_equal(&node, &end) {
                    number(ctx, range, "endOffset")?
                } else {
                    length
                };
                if a < b {
                    runs.push((node, a, b, length));
                }
            }
            _ => {}
        }
    }
    Ok(runs)
}

pub(super) fn visible_runs(ctx: &mut Ctx, range: &Value, host: &Value) -> Js<Vec<Run>> {
    let mut visible = Vec::new();
    for run in collect_runs(ctx, range, host, true)? {
        let node = &run.0;
        if run.3 != 0.
            && field(ctx, node, "data")?
                .chars()
                .all(|c| c.is_ascii_whitespace())
        {
            let parent = ctx.member_get(node, "parentElement")?;
            if !matches!(
                computed(ctx, &parent, "whiteSpace")?.as_ref(),
                "pre" | "pre-wrap" | "break-spaces"
            ) {
                let prev = ctx.member_get(node, "previousSibling")?;
                let next = ctx.member_get(node, "nextSibling")?;
                if !prev.boolean_value(ctx)
                    || !next.boolean_value(ctx)
                    || block_sibling(ctx, &prev)?
                    || block_sibling(ctx, &next)?
                {
                    continue;
                }
            }
        }
        visible.push(run)
    }
    Ok(visible)
}

pub(super) fn remove(ctx: &mut Ctx) -> Js<bool> {
    let Some((sel, range, host)) = active_range(ctx)? else {
        return Ok(false);
    };
    hidden(ctx, &range, "__typingItalic", Bool(false))?;
    hidden(ctx, &range, "__typingScript", Num(0.))?;
    if flag(ctx, &range, "collapsed")? {
        return Ok(true);
    }
    let backwards = flag(ctx, &sel, "_backwards")?;
    let mut runs = selected_runs(ctx, &range, &host)?;
    let mut changed = false;
    for (node, a, b, length) in &mut runs {
        let block = ctx.member_get(node, "parentNode")?;
        distribute_emphasis(ctx, &block, &host)?;
        let mut parent = ctx.member_get(node, "parentNode")?;
        if !candidate(ctx, &parent, &host) {
            continue;
        }
        if *b < *length {
            invoke(ctx, node, "splitText", &[Num(*b)])?;
        }
        if *a > 0. {
            *node = invoke(ctx, node, "splitText", &[Num(*a)])?;
        }
        *b -= *a;
        *a = 0.;
        while candidate(ctx, &parent, &host) {
            lift(ctx, node, &parent)?;
            parent = ctx.member_get(node, "parentNode")?;
        }
        changed = true;
    }
    if changed {
        let (first, a, _, _) = &runs[0];
        let (last, _, b, _) = runs.last().unwrap();
        let mut points = [first.clone(), Num(*a), last.clone(), Num(*b)];
        if backwards {
            points.rotate_left(2);
        }
        invoke(ctx, &sel, "setBaseAndExtent", &points)?;
    }
    Ok(true)
}
