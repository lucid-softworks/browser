//! Cursor and range anchor are distinct from selectedness in a multiple select.
use super::*;
use dom::{NodeData, NodeId};
use std::cell::Cell;

#[derive(Default)]
struct Cursor(Cell<Option<(NodeId, NodeId, NodeId)>>);

pub(super) fn choose(
    ctx: &mut Ctx,
    select: NodeId,
    clicked: Option<NodeId>,
    key: &str,
    shift: bool,
    modifier: bool,
) -> Js<()> {
    let state = host_state(ctx);
    if state.doc.borrow().list_box_rows(select).is_none() {
        return Ok(());
    }
    let mode = crate::style_query::with_metric_styles(&state, Some(select), |_, styles| {
        styles
            .get(&select)
            .map_or(style::WritingMode::HorizontalTb, |s| s.writing_mode)
    });
    let vertical = mode != style::WritingMode::HorizontalTb;
    let key = match key {
        "ArrowUp" | "ArrowDown" if vertical => return Ok(()),
        "ArrowLeft" | "ArrowRight" if vertical => {
            if (key == "ArrowLeft") == mode.block_reversed() {
                "ArrowDown"
            } else {
                "ArrowUp"
            }
        }
        _ => key,
    };
    let global = ctx.global_this();
    let cursor = ctx
        .realm_resource_for_host::<Cursor>(&global)
        .unwrap_or_else(|| {
            let value = Rc::new(Cursor::default());
            ctx.set_realm_resource_for_host(&global, value.clone());
            value
        });
    let (changed, target) = {
        let mut doc = state.doc.borrow_mut();
        if doc.control_disabled(select) || doc.disabled_by_fieldset(select) {
            return Ok(());
        }
        let multiple = matches!(&doc.get(select).data,NodeData::Element(e) if e.attrs.contains_key("multiple"));
        let options = doc.select_options(select);
        let old = doc.selected_options(select);
        let position = |id: NodeId| options.iter().position(|&o| o == id);
        // A programmatic selection can replace the keyboard cursor.
        let last = cursor
            .0
            .get()
            .filter(|v| v.0 == select && (modifier || old.contains(&v.1)));
        let current = last
            .and_then(|v| position(v.1))
            .or_else(|| old.first().copied().and_then(position));
        let enabled = |i: &usize| !doc.control_disabled(options[*i]);
        let index = match key {
            "Home" => (0..options.len()).find(enabled),
            "End" => (0..options.len()).rfind(enabled),
            "ArrowDown" => (current.map_or(0, |i| i + 1)..options.len()).find(enabled),
            "ArrowUp" => (0..current.unwrap_or(options.len())).rfind(enabled),
            " " => current.or_else(|| (0..options.len()).find(enabled)),
            _ => clicked.and_then(position),
        };
        let Some(i) = index.filter(enabled) else {
            return Ok(());
        };
        let target = options[i];
        let anchor = if multiple && shift {
            last.and_then(|v| position(v.2)).or(current).unwrap_or(i)
        } else {
            i
        };
        cursor.0.set(Some((select, target, options[anchor])));
        if multiple && shift {
            for (j, &option) in options.iter().enumerate() {
                if !doc.control_disabled(option) {
                    doc.set_option_selected(option, (anchor.min(i)..=anchor.max(i)).contains(&j));
                }
            }
        } else if multiple && (key == " " || (modifier && clicked.is_some())) {
            doc.set_option_selected(target, !old.contains(&target));
        } else if !(multiple && modifier) {
            doc.choose_option(select, Some(target));
        }
        let changed = old != doc.selected_options(select);
        if changed {
            doc.get_mut(target).option_dirty = true;
            elements::controls::sync_content(&mut doc, select);
        }
        (changed, target)
    };
    if changed {
        state.bump_dom_version();
    }
    let el = creation::document::wrap(ctx, select)?;
    if clicked.is_none() {
        let option = creation::document::wrap(ctx, target)?;
        let top = invoke(ctx, &el, "getBoundingClientRect", &[])?;
        let row = invoke(ctx, &option, "getBoundingClientRect", &[])?;
        let metric = |ctx: &mut Ctx, obj: &Value, k: &str| -> Js<f64> {
            Ok(ctx.member_get(obj, k)?.as_num_opt().unwrap_or_default())
        };
        let (start, end, axis) = if vertical {
            ("left", "right", "scrollLeft")
        } else {
            ("top", "bottom", "scrollTop")
        };
        let above = metric(ctx, &row, start)? - metric(ctx, &top, start)?;
        let below = metric(ctx, &row, end)? - metric(ctx, &top, end)?;
        let delta = above.min(0.) + below.max(0.);
        if delta != 0. {
            let scroll = metric(ctx, &el, axis)?;
            ctx.member_set(&el, axis, Num(scroll + delta))?;
        }
    }
    if changed {
        for kind in ["input", "change"] {
            send(ctx, &el, kind, true, false);
        }
    }
    Ok(())
}
