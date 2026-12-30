//! WebDriver Element Clear acts on the selected realm's live control.
use super::*;
use activation::{attr, control_type, has, tag};
use WebDriverClearError::*;

pub(super) fn disabled_by_fieldset(doc: &dom::Document, mut id: dom::NodeId) -> bool {
    while let Some(parent) = doc.get(id).parent {
        let node = doc.get(parent);
        if matches!(&node.data, dom::NodeData::Element(e) if e.tag == "fieldset" && e.attrs.contains_key("disabled"))
        {
            // Only descendants of the fieldset's first legend are exempt.
            let legend = node.children.iter().find(
                |&&n| matches!(&doc.get(n).data, dom::NodeData::Element(e) if e.tag == "legend"),
            );
            if legend != Some(&id) {
                return true;
            }
        }
        id = parent;
    }
    false
}

fn range_default(ctx: &mut Ctx, el: &Value) -> Js<String> {
    let numeric = |ctx: &mut Ctx, name: &str, default: f64| -> Js<f64> {
        Ok(match attr(ctx, el, name)? {
            Value::Str(s) => s
                .parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .unwrap_or(default),
            _ => default,
        })
    };
    let min = numeric(ctx, "min", 0.)?;
    let max = numeric(ctx, "max", 100.)?.max(min);
    let midpoint = min * 0.5 + max * 0.5;
    if matches!(attr(ctx, el, "step")?, Value::Str(s) if s.eq_ignore_ascii_case("any")) {
        return Ok(midpoint.to_string());
    }
    let step = numeric(ctx, "step", 1.)?;
    let step = if step > 0. { step } else { 1. };
    let ticks = ((midpoint - min) / step)
        .round()
        .min(((max - min) / step).floor());
    Ok((min + ticks * step).to_string())
}

fn interactable(ctx: &mut Ctx, el: &Value) -> Js<bool> {
    let computed = call(ctx, "getComputedStyle", std::slice::from_ref(el))?;
    if matches!(
        &*field(ctx, &computed, "visibility")?,
        "hidden" | "collapse"
    ) || invoke(ctx, el, "closest", &[Value::str("[inert]")])?
        .as_obj()
        .is_some()
    {
        return Ok(false);
    }
    let options = object(
        ctx,
        &[
            ("block", Value::str("nearest")),
            ("behavior", Value::str("instant")),
        ],
    )?;
    invoke(ctx, el, "scrollIntoView", &[options])?;
    let rect = invoke(ctx, el, "getBoundingClientRect", &[])?;
    // Viewport scrolling is committed by the engine after this operation returns.
    // Translate vertical bounds by the pending movement for the interactability test.
    let dy = crate::host_context::pending_scroll().map_or(0., |target| {
        (target - host_state(ctx).viewport_scroll_y.get()) as f64
    });
    let (w, h, _) = crate::host_context::device_metrics();
    Ok(number(ctx, &rect, "width")? > 0.
        && number(ctx, &rect, "height")? > 0.
        && number(ctx, &rect, "right")? > 0.
        && number(ctx, &rect, "bottom")? > dy
        && number(ctx, &rect, "left")? < w
        && number(ctx, &rect, "top")? < h + dy)
}

pub(crate) fn clear(ctx: &mut Ctx, handle: Option<usize>) -> Js<Result<(), WebDriverClearError>> {
    let Some(handle) = handle else {
        return Ok(Err(NoSuchElement));
    };
    let handles = ctx.member_get(&ctx.global_this(), "__wd_elements")?;
    if handles.as_obj().is_none() {
        return Ok(Err(NoSuchElement));
    }
    let el = ctx.member_get(&handles, &handle.to_string())?;
    if el.as_obj().is_none() {
        return Ok(Err(NoSuchElement));
    }
    let raw = ctx.member_get(&el, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(Err(NoSuchElement));
    };
    if !flag(ctx, &el, "isConnected")? {
        return Ok(Err(StaleElement));
    }
    let tag = tag(ctx, &el);
    let control = matches!(tag.as_str(), "input" | "textarea");
    let kind = if tag == "input" {
        control_type(ctx, &el, "text")
    } else {
        String::new()
    };
    if control {
        if has(ctx, &el, "readonly")
            || has(ctx, &el, "disabled")
            || disabled_by_fieldset(&host_state(ctx).doc.borrow(), id)
            || matches!(
                kind.as_str(),
                "checkbox" | "radio" | "hidden" | "submit" | "reset" | "button" | "image"
            )
        {
            return Ok(Err(InvalidState));
        }
    } else {
        let editable = match attr(ctx, &el, "contenteditable")? {
            Value::Str(s) => {
                s.is_empty()
                    || s.eq_ignore_ascii_case("true")
                    || s.eq_ignore_ascii_case("plaintext-only")
            }
            _ => false,
        };
        let doc = global(ctx, "document")?;
        let design_mode =
            tag == "body" && field(ctx, &doc, "designMode")?.eq_ignore_ascii_case("on");
        if !(editable || design_mode) {
            return Ok(Err(InvalidState));
        }
    }
    if !interactable(ctx, &el)? {
        return Ok(Err(NotInteractable));
    }
    let property = if control { "value" } else { "innerHTML" };
    if field(ctx, &el, property)?.is_empty() {
        return Ok(Ok(()));
    }
    let value = match kind.as_str() {
        "range" => range_default(ctx, &el)?,
        "color" => "#000000".into(),
        _ => String::new(),
    };
    invoke(ctx, &el, "focus", &[])?;
    ctx.member_set(&el, property, Value::str(value))?;
    if control {
        for kind in ["input", "change"] {
            let e = event(
                ctx,
                "Event",
                kind,
                &[("bubbles", Bool(true)), ("composed", Bool(kind == "input"))],
            )?;
            invoke(ctx, &el, "dispatchEvent", &[e])?;
        }
    }
    invoke(ctx, &el, "blur", &[])?;
    Ok(Ok(()))
}
