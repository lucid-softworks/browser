//! Create links without serializing or replacing the selected inline content.
use super::*;

fn set_href(ctx: &mut Ctx, link: &Value, url: &str) -> Js<()> {
    invoke(
        ctx,
        link,
        "setAttribute",
        &[Value::str("href"), Value::str(url)],
    )?;
    Ok(())
}

/// Retarget an existing link as a whole. A named anchor without an href
/// keeps its attributes on a span so a link can be added inside it.
fn retarget(ctx: &mut Ctx, node: &Value, host: &Value, url: &str) -> Js<bool> {
    let mut parent = ctx.member_get(node, "parentNode")?;
    while parent.boolean_value(ctx) && !ctx.values_strict_equal(&parent, host) {
        if tag(ctx, &parent) == "a" {
            if activation::has(ctx, &parent, "href") {
                set_href(ctx, &parent, url)?;
                return Ok(true);
            }
            let span = create(ctx, "span")?;
            let names = invoke(ctx, &parent, "getAttributeNames", &[])?;
            for name in items(ctx, &names)? {
                let value = invoke(ctx, &parent, "getAttribute", std::slice::from_ref(&name))?;
                invoke(ctx, &span, "setAttribute", &[name, value])?;
            }
            let first = ctx.member_get(&parent, "firstChild")?;
            move_tail(ctx, first, &span, false)?;
            let outer = ctx.member_get(&parent, "parentNode")?;
            invoke(ctx, &outer, "replaceChild", &[span, parent])?;
            break;
        }
        parent = ctx.member_get(&parent, "parentNode")?;
    }
    Ok(false)
}

fn matching(ctx: &mut Ctx, node: &Value, url: &str) -> Js<bool> {
    if !node.boolean_value(ctx) || tag(ctx, node) != "a" {
        return Ok(false);
    }
    let attrs = ctx.member_get(node, "attributes")?;
    Ok(number(ctx, &attrs, "length")? == 1.
        && matches!(attr(ctx,node,"href")?,Value::Str(s) if s.as_ref()==url))
}

fn wrap(ctx: &mut Ctx, node: &Value, host: &Value, url: &str) -> Js<()> {
    let mut target = node.clone();
    let mut parent = ctx.member_get(&target, "parentNode")?;
    while format::candidate(ctx, &parent, host)
        && !flag(ctx, &target, "previousSibling")?
        && !flag(ctx, &target, "nextSibling")?
    {
        target = parent;
        parent = ctx.member_get(&target, "parentNode")?;
    }
    let previous = ctx.member_get(&target, "previousSibling")?;
    let next = ctx.member_get(&target, "nextSibling")?;
    if matching(ctx, &previous, url)? {
        put(ctx, &previous, &target, &Null)?;
        if matching(ctx, &next, url)? {
            let first = ctx.member_get(&next, "firstChild")?;
            move_tail(ctx, first, &previous, false)?;
            invoke(ctx, &parent, "removeChild", &[next])?;
        }
    } else if matching(ctx, &next, url)? {
        let first = ctx.member_get(&next, "firstChild")?;
        put(ctx, &next, &target, &first)?;
    } else {
        let link = create(ctx, "a")?;
        set_href(ctx, &link, url)?;
        put(ctx, &parent, &link, &target)?;
        put(ctx, &link, &target, &Null)?;
    }
    Ok(())
}

pub(super) fn apply(ctx: &mut Ctx, url: &str) -> Js<bool> {
    let Some((sel, range, host)) = active_range(ctx)? else {
        return Ok(false);
    };
    if flag(ctx, &range, "collapsed")? {
        return Ok(true);
    }
    let backwards = flag(ctx, &sel, "_backwards")?;
    let mut runs = format::visible_runs(ctx, &range, &host)?;
    if runs.is_empty() {
        return Ok(true);
    }
    // Update existing destinations before coalescing consecutive runs.
    let mut pending = Vec::new();
    for (node, ..) in &runs {
        pending.push(!retarget(ctx, node, &host, url)?);
    }
    let start = ctx.member_get(&range, "startContainer")?;
    let end = ctx.member_get(&range, "endContainer")?;
    let mut first = None;
    let mut last = None;
    for ((node, a, b, len), wrap_node) in runs.iter_mut().zip(pending) {
        let is_start = ctx.values_strict_equal(node, &start);
        let is_end = ctx.values_strict_equal(node, &end);
        if wrap_node {
            if *b < *len {
                invoke(ctx, node, "splitText", &[Num(*b)])?;
            }
            if *a > 0. {
                *node = invoke(ctx, node, "splitText", &[Num(*a)])?;
            }
            *b -= *a;
            *a = 0.;
            wrap(ctx, node, &host, url)?;
        }
        if is_start {
            first = Some((node.clone(), Num(*a)));
        }
        if is_end {
            last = Some((node.clone(), Num(*b)));
        }
    }
    let (a, i) = if let Some(p) = first {
        p
    } else {
        (
            ctx.member_get(&range, "startContainer")?,
            ctx.member_get(&range, "startOffset")?,
        )
    };
    let (b, j) = if let Some(p) = last {
        p
    } else {
        (
            ctx.member_get(&range, "endContainer")?,
            ctx.member_get(&range, "endOffset")?,
        )
    };
    let mut points = [a, i, b, j];
    if backwards {
        points.rotate_left(2);
    }
    invoke(ctx, &sel, "setBaseAndExtent", &points)?;
    Ok(true)
}
