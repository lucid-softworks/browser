//! Collapsed text edits use UTF-16 offsets, just like live DOM ranges.
use super::*;

pub(super) fn data(ctx: &mut Ctx, node: &Value) -> Js<Vec<u16>> {
    Ok(primitives::decode_lumen_string(&field(ctx, node, "data")?)
        .encode_utf16()
        .collect())
}

/// Preserve the original text node and update ranges via CharacterData.
pub(super) fn insert(
    ctx: &mut Ctx,
    sel: &Value,
    node: &Value,
    offset: usize,
    text: &str,
) -> Js<()> {
    invoke(
        ctx,
        node,
        "insertData",
        &[Num(offset as f64), Value::str(text)],
    )?;
    let end = offset + primitives::decode_lumen_string(text).encode_utf16().count();
    rebalance(ctx, node, offset, end)?;
    collapse(ctx, sel, node, end as f64)
}

/// Rebalance the runs touching the edit. An ordinary space can stand alone
/// between words, but must not collapse at either edge of a text node.
fn rebalance(ctx: &mut Ctx, node: &Value, offset: usize, limit: usize) -> Js<()> {
    let value = data(ctx, node)?;
    if limit > value.len() {
        return Ok(());
    }
    let space = |c: &u16| matches!(*c, 32 | 160);
    let start = offset
        - value[..offset]
            .iter()
            .rev()
            .take_while(|c| space(c))
            .count();
    let end = limit + value[limit..].iter().take_while(|c| space(c)).count();
    if !value[start..end].iter().any(space) {
        return Ok(());
    }
    let parent = ctx.member_get(node, "parentElement")?;
    if matches!(
        computed(ctx, &parent, "whiteSpace")?.as_ref(),
        "pre" | "pre-wrap" | "break-spaces"
    ) {
        return Ok(());
    }
    // Inserting a word can split a space run into two. Treat each run
    // independently and leave the intervening text and its live ranges alone.
    let mut cursor = start;
    while cursor < end {
        if !space(&value[cursor]) {
            cursor += 1;
            continue;
        }
        let start = cursor;
        while cursor < end && space(&value[cursor]) {
            cursor += 1;
        }
        let end = cursor;
        let count = end - start;
        let replacement: String = (0..count)
            .map(|i| {
                if (count == 1 && start > 0 && end < value.len())
                    || (i % 2 == 1 && start + i + 1 < value.len())
                {
                    ' '
                } else {
                    '\u{a0}'
                }
            })
            .collect();
        if !replacement
            .encode_utf16()
            .eq(value[start..end].iter().copied())
        {
            invoke(
                ctx,
                node,
                "replaceData",
                &[
                    Num(start as f64),
                    Num(count as f64),
                    Value::str(replacement),
                ],
            )?;
        }
    }
    Ok(())
}

/// Walk across inline wrappers, stopping at blocks, atomic elements and
/// nested editing hosts. Empty text nodes do not consume a deletion.
fn adjacent(ctx: &mut Ctx, host: &Value, node: &Value, forward: bool) -> Js<Option<Value>> {
    let (sibling, child) = if forward {
        ("nextSibling", "firstChild")
    } else {
        ("previousSibling", "lastChild")
    };
    let mut current = node.clone();
    loop {
        while !flag(ctx, &current, sibling)? {
            current = ctx.member_get(&current, "parentNode")?;
            if !current.boolean_value(ctx)
                || ctx.values_strict_equal(&current, host)
                || block_sibling(ctx, &current)?
            {
                return Ok(None);
            }
        }
        current = ctx.member_get(&current, sibling)?;
        while number(ctx, &current, "nodeType")? == 1. {
            if activation::has(ctx, &current, "contenteditable")
                || computed(ctx, &current, "display")?.as_ref() != "inline"
                || !flag(ctx, &current, child)?
            {
                return Ok(None);
            }
            current = ctx.member_get(&current, child)?;
        }
        if number(ctx, &current, "nodeType")? == 3. && number(ctx, &current, "length")? > 0. {
            return Ok(Some(current));
        }
    }
}

/// A deletion reaching the join of two text runs also removes empty
/// CharacterData siblings at that join. Leave unrelated empty nodes alone.
fn clear_empty(ctx: &mut Ctx, node: &Value, sibling: &str) -> Js<()> {
    let parent = ctx.member_get(node, "parentNode")?;
    loop {
        let next = ctx.member_get(node, sibling)?;
        if !next.boolean_value(ctx)
            || number(ctx, &next, "nodeType")? != 3.
            || number(ctx, &next, "length")? != 0.
        {
            return Ok(());
        }
        invoke(ctx, &parent, "removeChild", &[next])?;
    }
}

pub(super) fn delete(
    ctx: &mut Ctx,
    sel: &Value,
    host: &Value,
    mut node: Value,
    mut offset: usize,
    forward: bool,
) -> Js<bool> {
    if number(ctx, &node, "nodeType")? != 3. {
        return Ok(false);
    }
    let crosses_boundary = if forward {
        offset == number(ctx, &node, "length")? as usize
    } else {
        offset == 0
    };
    if crosses_boundary {
        let Some(next) = adjacent(ctx, host, &node, forward)? else {
            return Ok(true);
        };
        node = next;
        offset = if forward {
            0
        } else {
            number(ctx, &node, "length")? as usize
        };
    }
    let value = data(ctx, &node)?;
    let Some((start, end)) = character(&value, offset, forward) else {
        return Ok(false);
    };
    erase(ctx, sel, host, node, start, end - start, forward)
}

pub(super) fn character(value: &[u16], offset: usize, forward: bool) -> Option<(usize, usize)> {
    let index = offset
        .checked_sub(usize::from(!forward))
        .filter(|&i| i < value.len())?;
    // Preserve surrogate pairs when deleting a supplementary character.
    let pair = index > 0
        && (0xdc00..=0xdfff).contains(&value[index])
        && (0xd800..=0xdbff).contains(&value[index - 1]);
    let start = index - usize::from(pair);
    let count = if (0xd800..=0xdbff).contains(&value[start])
        && matches!(value.get(start + 1), Some(0xdc00..=0xdfff))
    {
        2
    } else {
        1
    };
    Some((start, start + count))
}

pub(super) fn erase(
    ctx: &mut Ctx,
    sel: &Value,
    host: &Value,
    node: Value,
    start: usize,
    count: usize,
    forward: bool,
) -> Js<bool> {
    let value = data(ctx, &node)?;
    if start + count > value.len() || count == 0 {
        return Ok(false);
    }
    invoke(
        ctx,
        &node,
        "deleteData",
        &[Num(start as f64), Num(count as f64)],
    )?;
    if start == 0 {
        clear_empty(ctx, &node, "previousSibling")?;
    }
    if start + count == value.len() {
        clear_empty(ctx, &node, "nextSibling")?;
    }
    let previous = if start == 0 {
        adjacent(ctx, host, &node, false)?
    } else {
        None
    };
    let at_end = start + count == value.len();
    // At a boundary the following run needs rebalancing, while the caret
    // belongs to the end of the preceding text.
    let following = if at_end {
        adjacent(ctx, host, &node, true)?
    } else {
        None
    };
    if let Some(next) = following {
        rebalance(ctx, &next, 0, 0)?;
    } else {
        rebalance(ctx, &node, start, start)?;
    }
    if value.len() == count {
        let mut empty = node.clone();
        loop {
            let parent = ctx.member_get(&empty, "parentNode")?;
            invoke(ctx, &parent, "removeChild", &[empty])?;
            if ctx.values_strict_equal(&parent, host)
                || flag(ctx, &parent, "firstChild")?
                || block_sibling(ctx, &parent)?
            {
                placeholder(ctx, &parent)?;
                break;
            }
            empty = parent;
        }
    }
    if let Some(prev) = previous {
        let mut end = number(ctx, &prev, "length")?;
        // Backspace removes the whole collapsed space at a text boundary.
        if !forward && value[start] == 32 && field(ctx, &prev, "data")?.ends_with(' ') {
            let parent = ctx.member_get(&prev, "parentElement")?;
            if !matches!(
                computed(ctx, &parent, "whiteSpace")?.as_ref(),
                "pre" | "pre-wrap" | "break-spaces"
            ) {
                end -= 1.;
                invoke(ctx, &prev, "deleteData", &[Num(end), Num(1.)])?;
            }
        }
        collapse(ctx, sel, &prev, end)?;
    } else if value.len() == count {
        collapse(ctx, sel, host, 0.)?;
    } else {
        collapse(ctx, sel, &node, start as f64)?;
    }
    Ok(true)
}
