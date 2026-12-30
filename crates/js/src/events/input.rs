//! Translate host input to the same typed events and propagation path as
//! script dispatch. SVG shapes share the root's layout box, so refine hits.
use super::*;

fn synthetic(ctx: &mut Ctx, args: &[Value], bubbles: bool) -> Js {
    let g = ctx.global_this();
    let wrap = host_get(ctx, "__nodeFor");
    let mut node = ctx.invoke(wrap, Undefined, std::slice::from_ref(arg(args, 0)))?;
    if node.as_obj().is_none() {
        return Ok(Bool(true));
    }
    let kind = ctx.coerce_string(arg(args, 1))?;
    let kind = &*kind;
    let props = arg(args, 2);
    if bubbles
        && matches!(
            kind,
            "mousedown" | "pointerdown" | "click" | "keydown" | "touchstart" | "touchend"
        )
    {
        let now = host_get(ctx, "__loopNow");
        let time = ctx.invoke(now, Undefined, &[])?;
        ctx.set_realm_value_for_host(&g, "browser.activationStamp", time);
    }
    let button = matches!(
        kind,
        "click"
            | "dblclick"
            | "mousedown"
            | "mouseup"
            | "contextmenu"
            | "pointerdown"
            | "pointerup"
    );
    let mouse = button
        || matches!(
            kind,
            "mouseover" | "mouseout" | "mouseenter" | "mouseleave" | "mousemove"
        );
    if mouse
        && bubbles
        && matches!(ctx.member_get(&node,"__localName")?,Value::Str(s) if &*s=="svg")
    {
        let hit = host_get(ctx, "__svgHitTest");
        let x = field(ctx, props, "clientX")?;
        if hit.is_callable() && x.as_num_opt().is_some() {
            let y = field(ctx, props, "clientY")?;
            let shape = ctx.invoke(hit, g.clone(), &[node.clone(), x, y])?;
            if shape.as_obj().is_some() {
                node = shape;
            }
        }
    }
    if bubbles && kind == "click" {
        crate::environment::elements::dismiss_outside_popovers(ctx, &node)?;
    }
    let class = match kind {
        "keydown" | "keypress" | "keyup" => "KeyboardEvent",
        "beforeinput" | "input" if flag(ctx, props, "inputType")? => "InputEvent",
        _ if mouse => "MouseEvent",
        _ => "Event",
    };
    let init = ctx.new_object_with_proto(&Null);
    ctx.member_set(&init, "bubbles", Bool(bubbles))?;
    ctx.member_set(&init, "composed", Bool(bubbles))?;
    ctx.member_set(&init, "cancelable", Bool(kind != "input"))?;
    if mouse {
        ctx.member_set(
            &init,
            "buttons",
            Num(if matches!(kind, "mousedown" | "pointerdown") {
                1.
            } else {
                0.
            }),
        )?;
    }
    // Preserve host-specific fields such as key codes and edit ranges.
    let mut extras = Vec::new();
    if props.as_obj().is_some() {
        let keys = ctx.invoke(
            root(ctx, "events.keys"),
            Undefined,
            std::slice::from_ref(props),
        )?;
        let n = ctx
            .member_get(&keys, "length")?
            .as_num_opt()
            .unwrap_or_default() as usize;
        for i in 0..n {
            let key = ctx.member_get_index(&keys, i)?.to_rust_string_lossy(ctx);
            let v = ctx.member_get(props, &key)?;
            ctx.member_set(&init, &key, v.clone())?;
            extras.push((key, v));
        }
    }
    let event = construct(ctx, class, kind, &init)?;
    for (key, value) in extras {
        if !ctx.has_own_value(&event, &Value::str(&key))?
            && !matches!(
                key.as_str(),
                "type"
                    | "bubbles"
                    | "cancelable"
                    | "composed"
                    | "targetRanges"
                    | "isTrusted"
                    | "target"
                    | "currentTarget"
            )
        {
            wrappers::hidden(ctx, &event, &key, value)?;
        }
    }
    if mouse {
        let which = if button {
            ctx.member_get(&init, "button")?
                .as_num_opt()
                .unwrap_or_default()
                + 1.
        } else {
            0.
        };
        wrappers::hidden(ctx, &event, "which", Num(which))?;
    }
    dispatch::dispatch(ctx, &node, &event)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    for (name, bubbles) in [
        ("__dispatchSyntheticEvent", true),
        ("__dispatchSyntheticEventNonBubbling", false),
    ] {
        let f = ctx.new_native_fn(
            name,
            3,
            Rc::new(move |ctx, _, args| synthetic(ctx, args, bubbles)),
        );
        set_host_value(ctx, name, f)?;
    }
    Ok(())
}
