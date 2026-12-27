//! Mutually exclusive subscript and superscript formatting. A collapsed
//! selection holds a typing override until the next insertion.
use super::*;
use format::{candidate, lift, Run};

const SUP: u8 = 1;
const SUB: u8 = 2;
const TYPING: &str = "__typingScript";

fn requested(name: &str) -> u8 {
    if name == "superscript" {
        SUP
    } else {
        SUB
    }
}

fn script_of(ctx: &mut Ctx, node: &Value, host: &Value) -> Js<u8> {
    let mut current = node.clone();
    let mut mask = 0;
    while !ctx.values_strict_equal(&current, host) && current.boolean_value(ctx) {
        if number(ctx, &current, "nodeType")? == 1. {
            match tag(ctx, &current).as_str() {
                "sup" => mask |= SUP,
                "sub" => mask |= SUB,
                _ => {}
            }
        }
        current = ctx.member_get(&current, "parentNode")?;
    }
    Ok(mask)
}

fn state(ctx: &mut Ctx, range: &Value, host: &Value, runs: &[Run], wanted: u8) -> Js<(bool, bool)> {
    if runs.is_empty() {
        let mask = if let Num(n) = ctx.member_get(range, TYPING)? {
            n as u8
        } else {
            let start = ctx.member_get(range, "startContainer")?;
            script_of(ctx, &start, host)?
        };
        return Ok((mask == wanted, mask == SUP | SUB));
    }
    let mut all = true;
    let mut any = false;
    for (node, ..) in runs {
        let mask = script_of(ctx, node, host)?;
        all &= mask == wanted;
        any |= mask & wanted != 0;
    }
    Ok((all, any && !all))
}

pub(super) fn query(ctx: &mut Ctx, name: &str, op: &str) -> Js {
    match op {
        "queryCommandSupported" => return Ok(Bool(true)),
        "queryCommandValue" => return Ok(Value::str("")),
        _ => {}
    }
    let Some((_, range, host)) = active_range(ctx)? else {
        return Ok(Bool(false));
    };
    if op == "queryCommandEnabled" {
        return Ok(Bool(true));
    }
    let runs = selected_runs(ctx, &range, &host)?;
    let (enabled, mixed) = state(ctx, &range, &host, &runs, requested(name))?;
    Ok(Bool(if op == "queryCommandIndeterm" {
        mixed
    } else {
        enabled
    }))
}

fn selected_runs(ctx: &mut Ctx, range: &Value, host: &Value) -> Js<Vec<Run>> {
    let mut visible = Vec::new();
    for run in format::collect_runs(ctx, range, host, true)? {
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

fn plain_script(ctx: &mut Ctx, node: &Value) -> Js<bool> {
    if !node.boolean_value(ctx) || !matches!(tag(ctx, node).as_str(), "sub" | "sup") {
        return Ok(false);
    }
    let attrs = ctx.member_get(node, "attributes")?;
    Ok(!flag(ctx, &attrs, "length")?)
}

// Splitting nested scripts can leave a redundant outer wrapper on either side.
fn simplify(ctx: &mut Ctx, wrapper: &Value) -> Js<()> {
    if plain_script(ctx, wrapper)? {
        let child = ctx.member_get(wrapper, "firstChild")?;
        if child.boolean_value(ctx)
            && !flag(ctx, &child, "nextSibling")?
            && matches!(tag(ctx, &child).as_str(), "sub" | "sup" | "br")
        {
            lift(ctx, &child, wrapper)?;
        }
    }
    Ok(())
}

// Lift just the selected text through script tags. Promote fully selected
// inline elements so emphasis and links remain intact inside the new tag.
fn apply(ctx: &mut Ctx, node: &Value, host: &Value, wanted: u8) -> Js<()> {
    let mut target = node.clone();
    let mut parent = ctx.member_get(&target, "parentNode")?;
    while candidate(ctx, &parent, host) {
        let name = tag(ctx, &parent);
        let style = ctx.member_get(&parent, "style")?;
        let conflict = !field(ctx, &style, "verticalAlign")?.is_empty();
        if matches!(name.as_str(), "sup" | "sub") {
            let left = flag(ctx, &target, "previousSibling")?;
            let right = flag(ctx, &target, "nextSibling")?;
            lift(ctx, &target, &parent)?;
            if left {
                let previous = ctx.member_get(&target, "previousSibling")?;
                simplify(ctx, &previous)?;
            }
            if right {
                let next = ctx.member_get(&target, "nextSibling")?;
                simplify(ctx, &next)?;
            }
        } else if !flag(ctx, &target, "previousSibling")? && !flag(ctx, &target, "nextSibling")? {
            if conflict {
                ctx.member_set(&style, "verticalAlign", Value::str(""))?;
                if field(ctx, &style, "cssText")?.is_empty() {
                    invoke(ctx, &parent, "removeAttribute", &[Value::str("style")])?;
                }
                let attrs = ctx.member_get(&parent, "attributes")?;
                if name == "span" && !flag(ctx, &attrs, "length")? {
                    lift(ctx, &target, &parent)?;
                    parent = ctx.member_get(&target, "parentNode")?;
                    continue;
                }
            }
            target = parent;
        } else if conflict || script_of(ctx, &parent, host)? != 0 {
            // Split an intervening formatting element around the selected run.
            let copy = invoke(ctx, &parent, "cloneNode", &[Bool(false)])?;
            invoke(ctx, &copy, "removeAttribute", &[Value::str("id")])?;
            put(ctx, &parent, &copy, &target)?;
            put(ctx, &copy, &target, &Null)?;
            lift(ctx, &copy, &parent)?;
        } else {
            break;
        }
        parent = ctx.member_get(&target, "parentNode")?;
    }
    if wanted == 0 {
        return Ok(());
    }
    let tag_name = if wanted == SUP { "sup" } else { "sub" };
    let previous = ctx.member_get(&target, "previousSibling")?;
    let wrapper = if plain_script(ctx, &previous)? && tag(ctx, &previous) == tag_name {
        previous
    } else {
        let wrapper = create(ctx, tag_name)?;
        put(ctx, &parent, &wrapper, &target)?;
        wrapper
    };
    put(ctx, &wrapper, &target, &Null)?;
    let next = ctx.member_get(&wrapper, "nextSibling")?;
    if plain_script(ctx, &next)? && tag(ctx, &next) == tag_name {
        let first = ctx.member_get(&next, "firstChild")?;
        move_tail(ctx, first, &wrapper, false)?;
        invoke(ctx, &parent, "removeChild", &[next])?;
    }
    Ok(())
}

pub(super) fn toggle(ctx: &mut Ctx, name: &str) -> Js<bool> {
    let Some((sel, range, host)) = active_range(ctx)? else {
        return Ok(false);
    };
    let mut runs = selected_runs(ctx, &range, &host)?;
    let wanted = requested(name);
    let (enabled, _) = state(ctx, &range, &host, &runs, wanted)?;
    let wanted = if enabled { 0 } else { wanted };
    if runs.is_empty() {
        hidden(ctx, &range, TYPING, Num(wanted as f64))?;
        return Ok(true);
    }
    let backwards = flag(ctx, &sel, "_backwards")?;
    for (node, a, b, length) in &mut runs {
        if *b < *length {
            invoke(ctx, node, "splitText", &[Num(*b)])?;
        }
        if *a > 0. {
            *node = invoke(ctx, node, "splitText", &[Num(*a)])?;
        }
        *b -= *a;
        *a = 0.;
        apply(ctx, node, &host, wanted)?;
    }
    let (first, a, ..) = &runs[0];
    let (last, _, b, _) = runs.last().unwrap();
    let mut points = [first.clone(), Num(*a), last.clone(), Num(*b)];
    if backwards {
        points.rotate_left(2)
    }
    invoke(ctx, &sel, "setBaseAndExtent", &points)?;
    Ok(true)
}

pub(super) fn insert(
    ctx: &mut Ctx,
    sel: &Value,
    range: &Value,
    host: &Value,
    text: &str,
) -> Js<bool> {
    let Num(n) = ctx.member_get(range, TYPING)? else {
        return Ok(false);
    };
    let node = ctx.member_get(range, "startContainer")?;
    if script_of(ctx, &node, host)? == n as u8 {
        return Ok(false);
    }
    let offset = number(ctx, range, "startOffset")?;
    let (parent, before) = boundary(ctx, &node, offset)?;
    let run = text_node(ctx, text)?;
    put(ctx, &parent, &run, &before)?;
    apply(ctx, &run, host, n as u8)?;
    let end = number(ctx, &run, "length")?;
    collapse(ctx, sel, &run, end)?;
    Ok(true)
}
