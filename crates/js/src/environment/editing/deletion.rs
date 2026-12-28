//! Resolve the edit once, before dispatch. The event's StaticRange survives
//! live selection changes, and cancellation leaves the DOM untouched.
use super::*;
type Point = (Value, usize);

enum Action {
    Nothing,
    Join(Join),
    Selection,
    Text(Value, usize, usize),
    Atomic(Vec<Value>, Vec<(Value, usize, usize)>),
}

pub(in crate::environment) struct Plan {
    pub(in crate::environment) range: Value,
    action: Action,
    forward: bool,
}
fn snapshot(
    ctx: &mut Ctx,
    start: Point,
    end: Point,
    action: Action,
    forward: bool,
) -> Js<Option<Plan>> {
    let init = object(
        ctx,
        &[
            ("startContainer", start.0),
            ("startOffset", Num(start.1 as f64)),
            ("endContainer", end.0),
            ("endOffset", Num(end.1 as f64)),
        ],
    )?;
    let ctor = global(ctx, "StaticRange")?;
    let range = ctx.construct_value(ctor, &[init])?;
    Ok(Some(Plan {
        range,
        action,
        forward,
    }))
}
fn parent_index(ctx: &mut Ctx, node: &Value) -> Js<Point> {
    let parent = ctx.member_get(node, "parentNode")?;
    let mut index = 0;
    let mut sibling = ctx.member_get(node, "previousSibling")?;
    while sibling.boolean_value(ctx) {
        index += 1;
        sibling = ctx.member_get(&sibling, "previousSibling")?;
    }
    Ok((parent, index))
}
fn child(ctx: &mut Ctx, node: &Value, index: usize) -> Js {
    let list = ctx.member_get(node, "childNodes")?;
    invoke(ctx, &list, "item", &[Num(index as f64)])
}

fn locate(ctx: &mut Ctx, host: &Value, point: &Point, forward: bool) -> Js<Option<Point>> {
    let (mut node, mut offset) = point.clone();
    loop {
        if number(ctx, &node, "nodeType")? == 3. {
            let len = number(ctx, &node, "length")? as usize;
            if (forward && offset < len) || (!forward && offset > 0) {
                return Ok(Some((node, offset)));
            }
        } else if forward || offset > 0 {
            let next = child(ctx, &node, offset - usize::from(!forward))?;
            if next.boolean_value(ctx) {
                if matches!(tag(ctx, &next).as_str(), "br" | "img" | "hr")
                    || activation::has(ctx, &next, "contenteditable")
                {
                    return Ok(Some((next, 0)));
                }
                if block_sibling(ctx, &next)? {
                    return Ok(None);
                }
                offset = if forward {
                    0
                } else if number(ctx, &next, "nodeType")? == 3. {
                    number(ctx, &next, "length")? as usize
                } else {
                    let list = ctx.member_get(&next, "childNodes")?;
                    number(ctx, &list, "length")? as usize
                };
                node = next;
                continue;
            }
        }
        if ctx.values_strict_equal(&node, host) || block_sibling(ctx, &node)? {
            return Ok(None);
        }
        (node, offset) = parent_index(ctx, &node)?;
        offset += usize::from(forward);
    }
}

pub(in crate::environment) fn plan(ctx: &mut Ctx, host: &Value, forward: bool) -> Js<Option<Plan>> {
    let sel = call(ctx, "getSelection", &[])?;
    if !flag(ctx, &sel, "rangeCount")? {
        return Ok(None);
    }
    let range = invoke(ctx, &sel, "getRangeAt", &[Num(0.)])?;
    let start = (
        ctx.member_get(&range, "startContainer")?,
        number(ctx, &range, "startOffset")? as usize,
    );
    let end = (
        ctx.member_get(&range, "endContainer")?,
        number(ctx, &range, "endOffset")? as usize,
    );
    for node in [&start.0, &end.0] {
        let mut el = node.clone();
        while el.boolean_value(ctx) && !activation::has(ctx, &el, "contenteditable") {
            el = ctx.member_get(&el, "parentElement")?;
        }
        if !ctx.values_strict_equal(&el, host)
            || !matches!(attr(ctx,host,"contenteditable")?,Value::Str(mode) if matches!(mode.to_ascii_lowercase().as_str(),""|"true"|"plaintext-only"))
        {
            return Ok(None);
        }
    }
    if !flag(ctx, &range, "collapsed")? {
        return snapshot(ctx, start, end, Action::Selection, forward);
    }
    if let Some(join) = join_at(ctx, host, &start, forward)? {
        return snapshot(
            ctx,
            join.start.clone(),
            join.end.clone(),
            Action::Join(join),
            forward,
        );
    }
    let Some((node, offset)) = locate(ctx, host, &start, forward)? else {
        return snapshot(ctx, start, end, Action::Nothing, forward);
    };
    if number(ctx, &node, "nodeType")? != 3. {
        if tag(ctx, &node) == "br" && forward && !flag(ctx, &node, "nextSibling")? {
            return snapshot(ctx, start, end, Action::Nothing, forward);
        }
        return atomic(ctx, node, forward);
    }
    // If the caret is inside collapsed white space at an atomic boundary,
    // the visible break, rather than an individual space, is the target.
    let edge = text_edge(ctx, &node, !forward)?;
    if (forward && offset >= edge) || (!forward && offset <= edge) {
        let neighbor = ctx.member_get(
            &node,
            if forward {
                "nextSibling"
            } else {
                "previousSibling"
            },
        )?;
        if tag(ctx, &neighbor) == "hr" || (!forward && tag(ctx, &neighbor) == "br") {
            return atomic(ctx, neighbor, forward);
        }
    }
    let value = text::data(ctx, &node)?;
    let Some((mut lo, mut hi)) = text::character(&value, offset, forward) else {
        return Ok(None);
    };
    let parent = ctx.member_get(&node, "parentElement")?;
    if computed(ctx, &parent, "whiteSpace")?.as_ref() == "pre-line" {
        // Spaces adjoining a preserved line break collapse with that break.
        if forward {
            let mut i = lo;
            while matches!(value.get(i), Some(9 | 32)) {
                i += 1;
            }
            if value.get(i) == Some(&10) {
                hi = i + 1;
                while matches!(value.get(hi), Some(9 | 32)) {
                    hi += 1;
                }
            }
        } else {
            let mut i = hi;
            while i > 0 && matches!(value[i - 1], 9 | 32) {
                i -= 1;
            }
            if i > 0 && value[i - 1] == 10 {
                lo = i - 1;
                while lo > 0 && matches!(value[lo - 1], 9 | 32) {
                    lo -= 1;
                }
            }
        }
    }
    let mut a = (node.clone(), lo);
    let mut b = (node.clone(), hi);
    if lo == 0 && hi == value.len() {
        let wrapper = ctx.member_get(&node, "parentElement")?;
        if !ctx.values_strict_equal(&wrapper, host)
            && !block_sibling(ctx, &wrapper)?
            && !flag(ctx, &node, "previousSibling")?
            && !flag(ctx, &node, "nextSibling")?
        {
            let (p, i) = parent_index(ctx, &wrapper)?;
            a = (p.clone(), i);
            b = (p, i + 1);
        }
    }
    if !ctx.values_strict_equal(&node, &start.0) {
        if forward {
            a = start;
        } else {
            b = end;
        }
    }
    snapshot(ctx, a, b, Action::Text(node, lo, hi - lo), forward)
}
impl Plan {
    pub(in crate::environment) fn apply(self, ctx: &mut Ctx, host: &Value) -> Js<bool> {
        let sel = call(ctx, "getSelection", &[])?;
        match self.action {
            Action::Join(join) => return join.apply(ctx, host, &sel),
            Action::Nothing => return Ok(false),
            Action::Selection => {
                // A beforeinput handler may have moved the selection into
                // another editing host. Never delete the replacement range.
                if !flag(ctx, &sel, "rangeCount")? {
                    return Ok(false);
                }
                let live = invoke(ctx, &sel, "getRangeAt", &[Num(0.)])?;
                for key in ["startContainer", "startOffset", "endContainer", "endOffset"] {
                    let original = ctx.member_get(&self.range, key)?;
                    let now = ctx.member_get(&live, key)?;
                    if !ctx.values_strict_equal(&original, &now) {
                        return Ok(false);
                    }
                }
                invoke(ctx, &sel, "deleteFromDocument", &[])?;
            }
            Action::Text(node, start, count) => {
                if !invoke(ctx, host, "contains", std::slice::from_ref(&node))?.boolean_value(ctx) {
                    return Ok(false);
                }
                return text::erase(ctx, &sel, host, node, start, count, self.forward);
            }
            Action::Atomic(nodes, trim) => {
                for node in nodes.iter().chain(trim.iter().map(|x| &x.0)) {
                    if !invoke(ctx, host, "contains", std::slice::from_ref(node))?
                        .boolean_value(ctx)
                    {
                        return Ok(false);
                    }
                }
                let (parent, index) = parent_index(ctx, &nodes[0])?;
                for (text, start, count) in trim {
                    invoke(
                        ctx,
                        &text,
                        "deleteData",
                        &[Num(start as f64), Num(count as f64)],
                    )?;
                }
                for node in nodes {
                    invoke(ctx, &node, "remove", &[])?;
                }
                collapse(ctx, &sel, &parent, index as f64)?;
            }
        }
        Ok(true)
    }
}
/// A paragraph boundary is a deletion target even when neither endpoint
/// contains a character. Keep both endpoint nodes alive while moving children.
struct Join {
    left: Value,
    right: Value,
    start: Point,
    end: Point,
    br: Value,
}

fn text_edge(ctx: &mut Ctx, node: &Value, leading: bool) -> Js<usize> {
    let data = text::data(ctx, node)?;
    let parent = ctx.member_get(node, "parentElement")?;
    if matches!(
        computed(ctx, &parent, "whiteSpace")?.as_ref(),
        "pre" | "pre-wrap" | "break-spaces"
    ) {
        return Ok(if leading { 0 } else { data.len() });
    }
    let space = |c: &&u16| matches!(**c, 9 | 10 | 12 | 13 | 32);
    Ok(if leading {
        data.iter().take_while(space).count()
    } else {
        data.len() - data.iter().rev().take_while(space).count()
    })
}
fn block(ctx: &mut Ctx, host: &Value, node: &Value) -> Js {
    let mut node = node.clone();
    while node.boolean_value(ctx)
        && !ctx.values_strict_equal(&node, host)
        && !block_sibling(ctx, &node)?
    {
        node = ctx.member_get(&node, "parentNode")?;
    }
    Ok(node)
}
fn join_at(ctx: &mut Ctx, host: &Value, point: &Point, forward: bool) -> Js<Option<Join>> {
    let origin = block(ctx, host, &point.0)?;
    let mut node = point.0.clone();
    let mut offset = point.1;
    let mut near = point.clone();
    let mut br = Null;
    if number(ctx, &node, "nodeType")? == 3. {
        let edge = text_edge(ctx, &node, !forward)?;
        if (forward && offset < edge) || (!forward && offset > edge) {
            return Ok(None);
        }
        near.1 = edge;
        (node, offset) = parent_index(ctx, &node)?;
        offset += usize::from(forward);
    }
    let mut other = loop {
        if forward || offset > 0 {
            let next = child(ctx, &node, offset - usize::from(!forward))?;
            if next.boolean_value(ctx) {
                if forward && tag(ctx, &next) == "br" && !br.boolean_value(ctx) {
                    let following = ctx.member_get(&next, "nextSibling")?;
                    if following.boolean_value(ctx) {
                        if !block_sibling(ctx, &following)? || tag(ctx, &following) == "hr" {
                            return Ok(None);
                        }
                        near = (node.clone(), offset);
                    }
                    br = next;
                    offset += 1;
                    continue;
                }
                break next;
            }
        }
        if ctx.values_strict_equal(&node, host) {
            return Ok(None);
        }
        (node, offset) = parent_index(ctx, &node)?;
        offset += usize::from(forward);
    };
    let side = if forward { "firstChild" } else { "lastChild" };
    while number(ctx, &other, "nodeType")? == 1. {
        if matches!(
            tag(ctx, &other).as_str(),
            "hr" | "img" | "table" | "td" | "th" | "tr"
        ) || activation::has(ctx, &other, "contenteditable")
        {
            return Ok(None);
        }
        if !flag(ctx, &other, side)? {
            break;
        }
        other = ctx.member_get(&other, side)?;
    }
    let far = block(ctx, host, &other)?;
    if ctx.values_strict_equal(&origin, &far)
        || matches!(tag(ctx, &origin).as_str(), "td" | "th" | "caption")
    {
        return Ok(None);
    }
    let edge = if number(ctx, &other, "nodeType")? == 3. {
        let i = text_edge(ctx, &other, forward)?;
        (other, i)
    } else if tag(ctx, &other) == "br" {
        br = other.clone();
        parent_index(ctx, &other)?
    } else {
        return Ok(None);
    };
    if forward
        && br.boolean_value(ctx)
        && invoke(ctx, &far, "contains", std::slice::from_ref(&origin))?.boolean_value(ctx)
    {
        near = parent_index(ctx, &br)?;
    }
    if !forward && !flag(ctx, &origin, "textContent")? {
        let last = ctx.member_get(&origin, "lastChild")?;
        if tag(ctx, &last) == "br" {
            br = last;
            let list = ctx.member_get(&origin, "childNodes")?;
            near = (origin.clone(), number(ctx, &list, "length")? as usize);
        }
    }
    let (left, right, start, end) = if forward {
        (origin, far, near, edge)
    } else {
        (far, origin, edge, near)
    };
    Ok(Some(Join {
        left,
        right,
        start,
        end,
        br,
    }))
}

impl Join {
    fn apply(self, ctx: &mut Ctx, host: &Value, sel: &Value) -> Js<bool> {
        let Self {
            left,
            right,
            start,
            end,
            br,
        } = self;
        for node in [&left, &right, &start.0, &end.0] {
            if !invoke(ctx, host, "contains", std::slice::from_ref(node))?.boolean_value(ctx) {
                return Ok(false);
            }
        }
        let into_parent =
            invoke(ctx, &left, "contains", std::slice::from_ref(&right))?.boolean_value(ctx);
        let from_parent =
            invoke(ctx, &right, "contains", std::slice::from_ref(&left))?.boolean_value(ctx);
        let mut before = Null;
        if into_parent {
            before = right.clone();
            loop {
                let parent = ctx.member_get(&before, "parentNode")?;
                if ctx.values_strict_equal(&parent, &left) {
                    break;
                }
                before = parent;
            }
        }
        if number(ctx, &start.0, "nodeType")? == 3. {
            let len = number(ctx, &start.0, "length")?;
            if len > start.1 as f64 {
                invoke(
                    ctx,
                    &start.0,
                    "deleteData",
                    &[Num(start.1 as f64), Num(len - start.1 as f64)],
                )?;
            }
        }
        if end.1 > 0 && number(ctx, &end.0, "nodeType")? == 3. {
            invoke(ctx, &end.0, "deleteData", &[Num(0.), Num(end.1 as f64)])?;
        }
        if br.boolean_value(ctx) {
            invoke(ctx, &br, "remove", &[])?;
        }
        let mut first = if from_parent {
            let mut branch = left.clone();
            loop {
                let parent = ctx.member_get(&branch, "parentNode")?;
                if ctx.values_strict_equal(&parent, &right) {
                    break;
                }
                branch = parent;
            }
            ctx.member_get(&branch, "nextSibling")?
        } else {
            ctx.member_get(&right, "firstChild")?
        };
        while first.boolean_value(ctx) && !block_sibling(ctx, &first)? {
            let next = ctx.member_get(&first, "nextSibling")?;
            if into_parent && tag(ctx, &first) == "br" {
                invoke(ctx, &first, "remove", &[])?;
                break;
            }
            put(ctx, &left, &first, &before)?;
            first = next;
        }
        if !from_parent && !flag(ctx, &right, "firstChild")? {
            let parent = ctx.member_get(&right, "parentNode")?;
            invoke(ctx, &right, "remove", &[])?;
            if matches!(tag(ctx, &parent).as_str(), "ol" | "ul")
                && !flag(ctx, &parent, "firstChild")?
            {
                invoke(ctx, &parent, "remove", &[])?;
            }
        }
        collapse(ctx, sel, &start.0, start.1 as f64)?;
        Ok(true)
    }
}
/// A horizontal rule may have a placeholder break immediately before it.
/// Spaces at the new edge of a line that were invisible must not reappear.
fn atomic(ctx: &mut Ctx, mut node: Value, forward: bool) -> Js<Option<Plan>> {
    let mut first = node.clone();
    if tag(ctx, &node) == "br" {
        let next = ctx.member_get(&node, "nextSibling")?;
        if tag(ctx, &next) == "hr" {
            node = next;
        }
    }
    let rule = tag(ctx, &node) == "hr";
    if rule {
        let previous = ctx.member_get(&node, "previousSibling")?;
        if tag(ctx, &previous) == "br" {
            first = previous;
        }
    }
    let (parent, i) = parent_index(ctx, &first)?;
    let mut a = (parent.clone(), i);
    let mut b = (
        parent,
        i + 1 + usize::from(!ctx.values_strict_equal(&node, &first)),
    );
    let mut trim = vec![];
    if rule {
        let prev = ctx.member_get(&first, "previousSibling")?;
        if prev.boolean_value(ctx) && number(ctx, &prev, "nodeType")? == 3. {
            let len = number(ctx, &prev, "length")? as usize;
            let edge = text_edge(ctx, &prev, false)?;
            if edge < len {
                if !forward {
                    a = (prev.clone(), edge);
                }
                trim.push((prev, edge, len - edge));
            }
        }
    }
    if rule || tag(ctx, &node) == "br" {
        let next = ctx.member_get(&node, "nextSibling")?;
        if next.boolean_value(ctx) && number(ctx, &next, "nodeType")? == 3. {
            let edge = text_edge(ctx, &next, true)?;
            if edge > 0 {
                if !rule || !forward {
                    b = (next.clone(), edge);
                }
                trim.push((next, 0, edge));
            }
        }
    }
    let mut nodes = vec![first.clone()];
    if !ctx.values_strict_equal(&node, &first) {
        nodes.push(node);
    }
    snapshot(ctx, a, b, Action::Atomic(nodes, trim), forward)
}
