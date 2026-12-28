//! The Selection keeps a single live Range. Anchor/focus order is
//! independent of document order and survives backwards extensions.
use super::*;
fn current(ctx: &mut Ctx, s: &Value) -> Js {
    ctx.member_get(s, "_range")
}
fn update(ctx: &mut Ctx, s: &Value, r: Value, reverse: bool) -> Js {
    let _host = enter_host(ctx);
    let selection = if r.boolean_value(ctx) {
        let (a, b) = pair(ctx, &r)?;
        match (a.id, b.id) {
            (Some(i), Some(j)) if !a.same(ctx, &b) => {
                Some((i.0, a.offset as u32, j.0, b.offset as u32))
            }
            _ => None,
        }
    } else {
        None
    };
    ctx.member_set(s, "_range", r)?;
    ctx.member_set(s, "_backwards", Bool(reverse))?;
    set_active_selection(selection);
    Ok(Undefined)
}
fn get(ctx: &mut Ctx, s: &Value, key: &str) -> Js {
    let r = current(ctx, s)?;
    let empty = !r.boolean_value(ctx);
    if key == "rangeCount" {
        return Ok(Num(if empty { 0. } else { 1. }));
    }
    if matches!(key, "type" | "isCollapsed") {
        let collapsed = empty || flag(ctx, &r, "collapsed")?;
        return Ok(if key == "isCollapsed" {
            Bool(collapsed)
        } else {
            Value::str(if empty {
                "None"
            } else if collapsed {
                "Caret"
            } else {
                "Range"
            })
        });
    }
    let node = key.ends_with("Node");
    if empty {
        return Ok(if node { Null } else { Num(0.) });
    }
    let start = key.starts_with("anchor") != flag(ctx, s, "_backwards")?;
    let p = Point::read(ctx, &r, start)?;
    Ok(if node { p.node } else { Num(p.offset as f64) })
}
fn attached(ctx: &mut Ctx, p: &Point) -> bool {
    p.id.is_some_and(|n| root(ctx, n) == host_state(ctx).doc.borrow().root())
}
fn run(ctx: &mut Ctx, s: Value, op: &str, args: &[Value]) -> Js {
    let v = arg(args, 0);
    let r = current(ctx, &s)?;
    let empty = !r.boolean_value(ctx);
    match op {
        "getRangeAt" => {
            if uint(ctx, v)? != 0 || empty {
                return Err(exception(ctx, "IndexSizeError", "Invalid selection index."));
            }
            Ok(r)
        }
        "addRange" => {
            let ctor = global(ctx, "Range")?;
            if !ctx.instance_of_value(v, &ctor)? {
                return Err(ctx.make_error("TypeError", "Expected a Range"));
            }
            let a = Point::read(ctx, v, true)?;
            if !empty || !attached(ctx, &a) {
                return Ok(Undefined);
            }
            update(ctx, &s, v.clone(), false)
        }
        "removeRange" | "removeAllRanges" | "empty" => {
            if op == "removeRange" && (empty || !ctx.values_strict_equal(v, &r)) {
                return Err(exception(
                    ctx,
                    "NotFoundError",
                    "Could not find the given range.",
                ));
            }
            update(ctx, &s, Null, false)
        }
        "extend" | "setBaseAndExtent" => {
            if op == "setBaseAndExtent" && args.len() < 4 {
                return Err(ctx.make_error("TypeError", "setBaseAndExtent requires four arguments"));
            }
            let (a, b) = if op == "extend" {
                let a = if empty {
                    Point::valid(ctx, v, &Num(0.), op)?
                } else {
                    let backwards = flag(ctx, &s, "_backwards")?;
                    Point::read(ctx, &r, !backwards)?
                };
                (a, Point::valid(ctx, v, arg(args, 1), op)?)
            } else {
                (
                    Point::valid(ctx, v, arg(args, 1), op)?,
                    Point::valid(ctx, arg(args, 2), arg(args, 3), op)?,
                )
            };
            if !attached(ctx, &a) || !attached(ctx, &b) {
                return Ok(Undefined);
            }
            let r = create(ctx)?;
            let reverse = a.cmp(ctx, &b) > 0;
            if reverse {
                assign(ctx, &r, &b, &a)?;
            } else {
                assign(ctx, &r, &a, &b)?;
            }
            update(ctx, &s, r, reverse)
        }
        "collapseToStart" | "collapseToEnd" | "collapse" => {
            let p = if op == "collapse" {
                if matches!(v, Null | Undefined) {
                    return update(ctx, &s, Null, false);
                }
                // Invalid offsets and doctypes still throw for detached targets.
                let point = Point::valid(ctx, v, arg(args, 1), op)?;
                if !attached(ctx, &point) {
                    return Ok(Undefined);
                }
                point
            } else {
                if empty {
                    return Err(exception(
                        ctx,
                        "InvalidStateError",
                        "There is no selection to collapse.",
                    ));
                }
                Point::read(ctx, &r, op == "collapseToStart")?
            };
            let r = create(ctx)?;
            assign(ctx, &r, &p, &p)?;
            update(ctx, &s, r, false)
        }
        "selectAllChildren" => {
            let mut point = Point::valid(ctx, v, &Num(0.), op)?;
            if !attached(ctx, &point) {
                return Ok(Undefined);
            }
            let r = create(ctx)?;
            point.write(ctx, &r, true)?;
            // Unlike Range.selectNodeContents, this always counts child nodes,
            // including for CharacterData, which has no children.
            if let Some(n) = point.id {
                point.offset = host_state(ctx).doc.borrow().get(n).children.len();
            }
            point.write(ctx, &r, false)?;
            update(ctx, &s, r, false)
        }
        "containsNode" => Ok(if empty {
            Bool(false)
        } else {
            invoke(ctx, &r, "intersectsNode", args).unwrap_or(Bool(false))
        }),
        "deleteFromDocument" => {
            if empty {
                Ok(Undefined)
            } else {
                invoke(ctx, &r, "deleteContents", &[])
            }
        }
        "getComposedRanges" => Ok(ctx.make_array(if empty { vec![] } else { vec![r] })),
        _ => {
            if empty {
                Ok(Value::str(""))
            } else {
                contents::stringify(ctx, &r, true)
            }
        }
    }
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let ctor = global(ctx, "Selection")?;
    let p = ctx.member_get(&ctor, "prototype")?;
    for key in [
        "rangeCount",
        "isCollapsed",
        "type",
        "anchorNode",
        "focusNode",
        "anchorOffset",
        "focusOffset",
    ] {
        let f = ctx.new_native_fn(key, 0, Rc::new(move |ctx, s, _| get(ctx, &s, key)));
        ctx.define_accessor_value(&p, key, Some(f), None, true);
    }
    methods(
        ctx,
        &p,
        &[
            ("getRangeAt", 1),
            ("addRange", 1),
            ("removeRange", 1),
            ("removeAllRanges", 0),
            ("empty", 0),
            ("setBaseAndExtent", 4),
            ("collapse", 2),
            ("collapseToStart", 0),
            ("collapseToEnd", 0),
            ("extend", 2),
            ("selectAllChildren", 1),
            ("containsNode", 1),
            ("deleteFromDocument", 0),
            ("getComposedRanges", 0),
            ("toString", 0),
        ],
        run,
    )?;
    let f = ctx.member_get(&p, "collapse")?;
    hidden(ctx, &p, "setPosition", f)?;
    noop(ctx, &p, "modify selectAll")?;
    let s = ctx.new_object_with_proto(&p);
    hidden(ctx, &s, "_range", Null)?;
    hidden(ctx, &s, "_backwards", Bool(false))?;
    ctx.set_realm_value_for_host(g, "window.selection", s);
    let f = ctx.new_native_fn(
        "getSelection",
        0,
        Rc::new(|ctx, _, _| Ok(collections::root(ctx, "window.selection"))),
    );
    let doc = global(ctx, "document")?;
    hidden(ctx, &doc, "getSelection", f.clone())?;
    ctx.member_set(g, "getSelection", f)
}
