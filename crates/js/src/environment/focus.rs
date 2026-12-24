//! Focus changes can reenter script. Recheck the current target after
//! dispatching blur and focus before moving to the next step.
use super::*;

fn fire(ctx: &mut Ctx, target: &Value, kind: &str, related: &Value) -> Js<()> {
    let e = event(
        ctx,
        "FocusEvent",
        kind,
        &[
            ("bubbles", Bool(matches!(kind, "focusin" | "focusout"))),
            ("composed", Bool(true)),
            ("relatedTarget", related.clone()),
        ],
    )?;
    invoke(ctx, target, "dispatchEvent", &[e])?;
    Ok(())
}
fn change(ctx: &mut Ctx, next: &Value) -> Js<()> {
    let old = if let Some(id) = focused_node() {
        call(ctx, "__nodeFor", &[Num(id as f64)])?
    } else {
        Null
    };
    if ctx.values_strict_equal(&old, next) {
        return Ok(());
    }
    if old.boolean_value(ctx) {
        set_script_focus(None);
        fire(ctx, &old, "blur", next)?;
        fire(ctx, &old, "focusout", next)?;
    }
    if !next.boolean_value(ctx) || focused_node().is_some() || !flag(ctx, next, "isConnected")? {
        return Ok(());
    }
    let raw = ctx.member_get(next, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(());
    };
    set_script_focus(Some(id.0));
    fire(ctx, next, "focus", &old)?;
    if focused_node() == Some(id.0) {
        fire(ctx, next, "focusin", &old)?;
    }
    Ok(())
}
fn test(ctx: &mut Ctx, obj: &Value, name: &str, selector: &str) -> Js<bool> {
    Ok(invoke(ctx, obj, name, &[Value::str(selector)])?.boolean_value(ctx))
}
fn has_box(ctx: &mut Ctx, obj: &Value) -> Js<bool> {
    let rects = invoke(ctx, obj, "getClientRects", &[])?;
    flag(ctx, &rects, "length")
}
fn style(ctx: &mut Ctx, obj: &Value) -> Js {
    call(ctx, "getComputedStyle", std::slice::from_ref(obj))
}
fn focused(ctx: &mut Ctx, obj: &Value) -> Js<bool> {
    let raw = ctx.member_get(obj, "__node")?;
    Ok(wrappers::node_id(ctx, &raw).is_some_and(|n| Some(n.0) == focused_node()))
}
pub(super) fn focus(ctx: &mut Ctx, obj: &Value, opts: &Value) -> Js<()> {
    if !flag(ctx, obj, "isConnected")? || focused(ctx, obj)? {
        return Ok(());
    }
    let tag = field(ctx, obj, "localName")?;
    let control = matches!(&*tag, "button" | "input" | "select" | "textarea");
    if control && flag(ctx, obj, "disabled")?
        || &*tag == "input" && &*field(ctx, obj, "type")? == "hidden"
    {
        return Ok(());
    }
    let has = |ctx: &mut Ctx, k: &str| test(ctx, obj, "hasAttribute", k);
    if !has(ctx, "tabindex")?
        && !control
        && !matches!(&*tag, "summary" | "iframe")
        && !(&*tag == "a" && has(ctx, "href")?)
        && (!has(ctx, "contenteditable")?
            || matches!(invoke(ctx,obj,"getAttribute",&[Value::str("contenteditable")])?,Value::Str(s) if &*s=="false"))
    {
        return Ok(());
    }
    if test(ctx, obj, "closest", "[inert]")? || !has_box(ctx, obj)? {
        return Ok(());
    }
    let computed = style(ctx, obj)?;
    if &*field(ctx, &computed, "visibility")? == "hidden" {
        return Ok(());
    }
    change(ctx, obj)?;
    if focused(ctx, obj)? && !(opts.boolean_value(ctx) && flag(ctx, opts, "preventScroll")?) {
        reveal(ctx, obj, "nearest", "nearest", false)?;
    }
    Ok(())
}
fn delta(start: f64, size: f64, edge: f64, extent: f64, align: &str) -> f64 {
    let first = start - edge;
    let last = first + size - extent;
    match align {
        "center" => (first + last) * 0.5,
        "end" => last,
        "nearest" if first < 0. && last < 0. => first.max(last),
        "nearest" if first > 0. && last > 0. => first.min(last),
        "nearest" => 0.,
        _ => first,
    }
}
fn scrollable(ctx: &mut Ctx, style: &Value, key: &str) -> Js<bool> {
    let v = ctx.member_get(style, key)?;
    let value = if v.boolean_value(ctx) {
        ctx.coerce_string(&v)?
    } else {
        field(ctx, style, "overflow")?
    };
    Ok(matches!(&*value, "auto" | "scroll" | "hidden"))
}
fn reveal(ctx: &mut Ctx, obj: &Value, block: &str, inline: &str, nearest: bool) -> Js<()> {
    if !flag(ctx, obj, "isConnected")? || !has_box(ctx, obj)? {
        return Ok(());
    }
    let rect = invoke(ctx, obj, "getBoundingClientRect", &[])?;
    let (mut x, mut y) = (number(ctx, &rect, "left")?, number(ctx, &rect, "top")?);
    let (w, h) = (number(ctx, &rect, "width")?, number(ctx, &rect, "height")?);
    let doc = global(ctx, "document")?;
    let root = ctx.member_get(&doc, "documentElement")?;
    let mut el = obj.clone();
    while el.boolean_value(ctx) && !ctx.values_strict_equal(&el, &root) {
        let computed = style(ctx, &el)?;
        let body = ctx.member_get(&doc, "body")?;
        if !ctx.values_strict_equal(&el, obj) && !ctx.values_strict_equal(&el, &body) {
            let sx = scrollable(ctx, &computed, "overflowX")?;
            let sy = scrollable(ctx, &computed, "overflowY")?;
            if sx || sy {
                let port = invoke(ctx, &el, "getBoundingClientRect", &[])?;
                let left = number(ctx, &el, "scrollLeft")?;
                let top = number(ctx, &el, "scrollTop")?;
                let dx = if sx {
                    delta(
                        x,
                        w,
                        number(ctx, &port, "left")? + number(ctx, &el, "clientLeft")?,
                        number(ctx, &el, "clientWidth")?,
                        inline,
                    )
                } else {
                    0.
                };
                let dy = if sy {
                    delta(
                        y,
                        h,
                        number(ctx, &port, "top")? + number(ctx, &el, "clientTop")?,
                        number(ctx, &el, "clientHeight")?,
                        block,
                    )
                } else {
                    0.
                };
                if dx != 0. || dy != 0. {
                    invoke(ctx, &el, "scrollTo", &[Num(left + dx), Num(top + dy)])?;
                    // Carry the clamped movement into the next scroll container.
                    x -= number(ctx, &el, "scrollLeft")? - left;
                    y -= number(ctx, &el, "scrollTop")? - top;
                }
                if nearest {
                    return Ok(());
                }
            }
        }
        if &*field(ctx, &computed, "position")? == "fixed" {
            return Ok(());
        }
        el = ctx.member_get(&el, "parentElement")?;
    }
    let dy = delta(
        y,
        h,
        0.,
        number(ctx, &ctx.global_this(), "innerHeight")?,
        block,
    );
    if dy != 0. {
        call(ctx, "scrollBy", &[Num(0.), Num(dy)])?;
    }
    Ok(())
}
fn advance(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let doc = global(ctx, "document")?;
    let current = ctx.member_get(&doc, "activeElement")?;
    let mut candidates = vec![];
    for el in query(
        ctx,
        "a[href],button,input,select,textarea,summary,iframe,[tabindex],[contenteditable]",
    )? {
        let i = number(ctx, &el, "tabIndex")?;
        if ctx.values_strict_equal(&el, &current)
            || i >= 0.
            || (!test(ctx, &el, "hasAttribute", "tabindex")?
                && test(ctx, &el, "hasAttribute", "contenteditable")?
                && &*field(ctx, &el, "contentEditable")? != "false")
        {
            candidates.push((if i > 0. { i } else { f64::INFINITY }, el));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    if arg(args, 0).boolean_value(ctx) {
        candidates.reverse();
    }
    let start = candidates
        .iter()
        .position(|(_, v)| ctx.values_strict_equal(v, &current))
        .map_or(0, |i| i + 1);
    for (_, el) in &candidates[start..] {
        if test(ctx, el, "closest", "[hidden]")? || test(ctx, el, "matches", ":disabled")? {
            continue;
        }
        let computed = style(ctx, el)?;
        if &*field(ctx, &computed, "display")? == "none" {
            continue;
        }
        focus(ctx, el, &Undefined)?;
        let active = ctx.member_get(&doc, "activeElement")?;
        if !ctx.values_strict_equal(&active, &current) {
            return Ok(Bool(true));
        }
    }
    change(ctx, &Null)?;
    Ok(Bool(false))
}
fn method(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let opts = arg(args, 0);
    match op {
        "blur" => {
            if focused(ctx, &obj)? {
                change(ctx, &Null)?
            }
        }
        "focus" => focus(ctx, &obj, opts)?,
        _ => {
            let option = |ctx: &mut Ctx, k: &str, default: &str| -> Js<Rc<str>> {
                if opts.boolean_value(ctx) {
                    let v = ctx.member_get(opts, k)?;
                    if v.boolean_value(ctx) {
                        return ctx.coerce_string(&v);
                    }
                }
                Ok(Rc::from(default))
            };
            let block = option(
                ctx,
                "block",
                if matches!(opts, Bool(false)) {
                    "end"
                } else {
                    "start"
                },
            )?;
            let inline = option(ctx, "inline", "nearest")?;
            let nearest = &*option(ctx, "container", "all")? == "nearest";
            reveal(ctx, &obj, &block, &inline, nearest)?;
        }
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx, proto: &Value) -> Js<()> {
    let f = ctx.new_native_fn("advanceTabFocus", 1, Rc::new(advance));
    hidden(ctx, &ctx.global_this(), "__advanceTabFocus", f)?;
    for (name, n) in [("focus", 1), ("blur", 0), ("scrollIntoView", 1)] {
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, obj, args| method(ctx, obj, name, args)),
        );
        hidden(ctx, proto, name, f)?;
    }
    Ok(())
}
