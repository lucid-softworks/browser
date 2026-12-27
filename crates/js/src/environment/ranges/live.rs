//! Keep only weak handles to live ranges. A Selection holds its own range
//! strongly through a traced field, and StaticRange never registers here.
use super::*;
use lumen::embed::WeakObject;
#[derive(Default)]
struct Live(RefCell<Vec<WeakObject>>);
pub(super) fn register(ctx: &Ctx, r: &Value) {
    let list = ctx
        .realm_resource_for_host::<Live>(&ctx.global_this())
        .unwrap();
    if let Some(w) = WeakObject::new(r) {
        list.0.borrow_mut().push(w);
    }
}
fn each(ctx: &mut Ctx, mut adjust: impl FnMut(&mut Ctx, &mut Point, NodeId) -> Js<()>) -> Js<()> {
    let Some(list) = ctx.realm_resource_for_host::<Live>(&ctx.global_this()) else {
        return Ok(());
    };
    if list.0.borrow().is_empty() {
        return Ok(());
    }
    let mut ranges = vec![];
    list.0.borrow_mut().retain(|w| {
        if let Some(r) = w.upgrade() {
            ranges.push(r);
            true
        } else {
            false
        }
    });
    for r in ranges {
        for start in [true, false] {
            let mut p = Point::read(ctx, &r, start)?;
            let Some(old) = p.id else { continue };
            let offset = p.offset;
            adjust(ctx, &mut p, old)?;
            if p.id != Some(old) || offset != p.offset {
                p.write(ctx, &r, start)?;
            }
        }
    }
    Ok(())
}
fn move_to(ctx: &mut Ctx, p: &mut Point, n: NodeId, i: usize) -> Js<()> {
    *p = Point {
        node: wrap(ctx, n)?,
        id: Some(n),
        offset: i,
    };
    Ok(())
}
pub(crate) fn removing(ctx: &mut Ctx, n: NodeId) {
    let mut pos = None;
    let _ = each(ctx, |ctx, p, id| {
        let Some((parent, i)) = *pos.get_or_insert_with(|| index(ctx, n)) else {
            return Ok(());
        };
        if contains(ctx, n, id) {
            move_to(ctx, p, parent, i)?;
        } else if id == parent && p.offset > i {
            p.offset -= 1;
        }
        Ok(())
    });
}
pub(crate) fn inserted(ctx: &mut Ctx, n: NodeId) {
    let mut pos = None;
    let _ = each(ctx, |ctx, p, id| {
        if let Some((parent, i)) = *pos.get_or_insert_with(|| index(ctx, n)) {
            if id == parent && p.offset > i {
                p.offset += 1;
            }
        }
        Ok(())
    });
}
pub(crate) fn replace_data(
    ctx: &mut Ctx,
    node: NodeId,
    offset: usize,
    removed: usize,
    added: usize,
) -> Js<()> {
    each(ctx, |_, p, id| {
        if id == node && p.offset > offset {
            p.offset = if p.offset - offset <= removed {
                offset
            } else {
                p.offset - removed + added
            };
        }
        Ok(())
    })
}

fn change(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    let Some(node) = wrappers::node_id(ctx, arg(args, 0)) else {
        return Ok(Undefined);
    };
    let second = wrappers::node_id(ctx, arg(args, 1));
    let value = |i| arg(args, i).as_num_opt().unwrap_or_default() as u32 as usize;
    let (b, c, d) = (value(2), value(3), value(4));
    each(ctx, |ctx, p, id| {
        match op {
            "__rangesMergeText" => {
                if Some(id) == second {
                    move_to(ctx, p, node, p.offset + d)?;
                } else if id.0 == b && p.offset == c {
                    move_to(ctx, p, node, d)?;
                }
            }
            "__rangesSplit" => {
                if id == node && p.offset > b {
                    if let Some(new) = second {
                        move_to(ctx, p, new, p.offset - b)?;
                    }
                } else if Some(id) == wrappers::node_id(ctx, arg(args, 3)) && p.offset == d + 1 {
                    p.offset += 1;
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    ctx.set_realm_resource_for_host(g, Rc::new(Live::default()));
    methods(
        ctx,
        g,
        &[("__rangesSplit", 5), ("__rangesMergeText", 5)],
        change,
    )
}
