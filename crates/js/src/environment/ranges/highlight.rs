//! Project highlighted range endpoints and selected subtrees into the
//! renderer's per-node registry whenever either collection changes.
use super::*;
fn sync(ctx: &mut Ctx) -> Js<()> {
    let _host = enter_host(ctx);
    clear_active_highlights();
    let map = collections::root(ctx, "highlight.map");
    let f = ctx.new_native_fn(
        "",
        2,
        Rc::new(|ctx, _, args| {
            let name = ctx.coerce_string(arg(args, 1))?;
            if name.is_empty() {
                return Ok(Undefined);
            }
            let ranges = ctx.member_get(arg(args, 0), "_ranges")?;
            if matches!(ranges, Undefined) {
                return Ok(Undefined);
            }
            for range in items(ctx, &ranges)? {
                let (a, b) = pair(ctx, &range)?;
                let (Some(sc), Some(ec)) = (a.id, b.id) else {
                    continue;
                };
                let state = host_state(ctx);
                let doc = state.doc.borrow();
                let mut todo = if sc != ec {
                    vec![ec, sc]
                } else if matches!(doc.get(sc).data, dom::NodeData::Element(_)) {
                    doc.get(sc)
                        .children
                        .iter()
                        .take(b.offset)
                        .skip(a.offset)
                        .rev()
                        .copied()
                        .collect()
                } else {
                    vec![sc]
                };
                while let Some(n) = todo.pop() {
                    add_active_highlight(n.0, name.to_string());
                    todo.extend(doc.get(n).children.iter().rev().copied());
                }
            }
            Ok(Undefined)
        }),
    );
    invoke(ctx, &map, "forEach", &[f])?;
    Ok(())
}
fn visit(ctx: &mut Ctx, obj: Value, receiver: &Value, args: &[Value], map: bool) -> Js {
    let f = ctx.new_native_fn(
        "",
        2,
        Rc::new(move |ctx, cb, args| {
            let value = arg(args, 2).clone();
            let key = if map {
                arg(args, 3).clone()
            } else {
                value.clone()
            };
            ctx.invoke(
                cb,
                arg(args, 0).clone(),
                &[value, key, arg(args, 1).clone()],
            )
        }),
    );
    let f = bind(ctx, f, &[arg(args, 0).clone(), arg(args, 1).clone(), obj])?;
    invoke(ctx, receiver, "forEach", &[f])
}
fn set(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let list = ctx.member_get(&obj, "_ranges")?;
    match op {
        "forEach" => return visit(ctx, obj, &list, args, false),
        "values" => return invoke(ctx, &list, "values", &[]),
        "clear" => {
            ctx.member_set(&list, "length", Num(0.))?;
            sync(ctx)?;
            return Ok(Undefined);
        }
        _ => {}
    }
    let v = arg(args, 0);
    let i = invoke(ctx, &list, "indexOf", std::slice::from_ref(v))?;
    let has = i.as_num_opt().is_some_and(|n| n >= 0.);
    match op {
        "has" => return Ok(Bool(has)),
        "delete" if has => {
            invoke(ctx, &list, "splice", &[i, Num(1.)])?;
        }
        "add" if !has => {
            invoke(ctx, &list, "push", std::slice::from_ref(v))?;
        }
        _ => {}
    }
    sync(ctx)?;
    Ok(if op == "add" { obj } else { Bool(has) })
}
fn map(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let map = collections::root(ctx, "highlight.map");
    if op == "forEach" {
        return visit(ctx, obj, &map, args, true);
    }
    let ret = if matches!(op, "set" | "delete" | "has" | "get") {
        let name = Value::str(ctx.coerce_string(arg(args, 0))?);
        invoke(ctx, &map, op, &[name, arg(args, 1).clone()])?
    } else {
        invoke(ctx, &map, op, &[])?
    };
    if matches!(op, "set" | "delete" | "clear") {
        sync(ctx)?;
    }
    Ok(if op == "set" { obj } else { ret })
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let ctor = constructor(ctx, "Highlight", 0, |ctx, obj, args| {
        let a = ctx.make_array(args.to_vec());
        ctx.member_set(obj, "_ranges", a)?;
        ctx.member_set(obj, "priority", Num(0.))?;
        ctx.member_set(obj, "type", Value::str("highlight"))?;
        Ok(Undefined)
    })?;
    hidden(ctx, g, "Highlight", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &p,
        &[
            ("add", 1),
            ("delete", 1),
            ("has", 1),
            ("clear", 0),
            ("forEach", 1),
            ("values", 0),
        ],
        set,
    )?;
    let ctor = global(ctx, "Map")?;
    let registry = ctx.construct_value(ctor, &[])?;
    ctx.set_realm_value_for_host(g, "highlight.map", registry);
    let api = object(ctx, &[])?;
    methods(
        ctx,
        &api,
        &[
            ("set", 2),
            ("get", 1),
            ("has", 1),
            ("delete", 1),
            ("clear", 0),
            ("forEach", 1),
            ("entries", 0),
            ("keys", 0),
            ("values", 0),
        ],
        map,
    )?;
    for (obj, is_map) in [(&api, true), (&p, false)] {
        let get = ctx.new_native_fn(
            "get size",
            0,
            Rc::new(move |ctx, obj, _| {
                if is_map {
                    return ctx.member_get(&collections::root(ctx, "highlight.map"), "size");
                }
                let list = ctx.member_get(&obj, "_ranges")?;
                ctx.member_get(&list, "length")
            }),
        );
        ctx.define_accessor_value(obj, "size", Some(get), None, false);
        iterator(ctx, obj, if is_map { "entries" } else { "values" })?;
    }
    let css = global(ctx, "CSS")?;
    ctx.member_set(&css, "highlights", api)
}
