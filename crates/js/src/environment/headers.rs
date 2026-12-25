//! Header names are case insensitive and iteration uses sorted names.
use super::*;
pub(super) fn make(ctx: &mut Ctx, init: &Value) -> Js {
    let ctor = global(ctx, "Headers")?;
    ctx.construct_value(ctor, std::slice::from_ref(init))
}
fn append(ctx: &mut Ctx, map: &Value, k: &Value, v: &Value, combine: bool) -> Js<()> {
    let k = ctx.coerce_string(k)?.to_lowercase();
    let v = ctx.coerce_string(v)?;
    let value = match ctx.member_get(map, &k)? {
        Value::Str(old) if combine => Value::str(format!("{old}, {v}")),
        _ => Value::str(v),
    };
    ctx.member_set(map, &k, value)
}
fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let map = ctx.new_object_with_proto(&Null);
    hidden(ctx, obj, "__headers", map.clone())?;
    let src = arg(args, 0);
    if !src.boolean_value(ctx) {
        return Ok(Undefined);
    }
    if matches!(ctx.member_get(src, "length")?, Num(_)) {
        for pair in items(ctx, src)? {
            let k = ctx.member_get(&pair, "0")?;
            let v = ctx.member_get(&pair, "1")?;
            append(ctx, &map, &k, &v, true)?;
        }
    } else if ctx.member_get(src, "forEach")?.is_callable() {
        let cb = ctx.new_native_fn(
            "",
            2,
            Rc::new(|ctx, map, args| {
                append(ctx, &map, arg(args, 1), arg(args, 0), true)?;
                Ok(Undefined)
            }),
        );
        invoke(ctx, src, "forEach", &[cb, map])?;
    } else {
        for key in keys(ctx, src)? {
            let v = ctx.member_get(src, &key)?;
            append(ctx, &map, &Value::str(key), &v, true)?;
        }
    }
    Ok(Undefined)
}
fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let map = ctx.member_get(&obj, "__headers")?;
    let first = arg(args, 0);
    match op {
        "getSetCookie" => return Ok(ctx.make_array(vec![])),
        "append" | "set" => append(ctx, &map, first, arg(args, 1), op == "append")?,
        "get" | "has" | "delete" => {
            let k = ctx.coerce_string(first)?.to_lowercase();
            if op == "delete" {
                collections::reflect(ctx, "deleteProperty", &[map, Value::str(k)])?;
            } else {
                let v = ctx.member_get(&map, &k)?;
                let missing = matches!(v, Undefined);
                return Ok(if op == "has" {
                    Bool(!missing)
                } else if missing {
                    Null
                } else {
                    v
                });
            }
        }
        _ => {
            let mut names = keys(ctx, &map)?;
            names.sort();
            let mut result = vec![];
            for k in names {
                let value = ctx.member_get(&map, &k)?;
                let name = Value::str(k);
                match op {
                    "forEach" => {
                        ctx.invoke(
                            first.clone(),
                            arg(args, 1).clone(),
                            &[value, name, obj.clone()],
                        )?;
                    }
                    "keys" => result.push(name),
                    "values" => result.push(value),
                    _ => result.push(ctx.make_array(vec![name, value])),
                }
            }
            if op != "forEach" {
                let list = ctx.make_array(result);
                return invoke(ctx, &list, "values", &[]);
            }
        }
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let ctor = constructor(ctx, "Headers", 1, init)?;
    hidden(ctx, &g, "Headers", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &p,
        &[
            ("append", 2),
            ("set", 2),
            ("get", 1),
            ("has", 1),
            ("delete", 1),
            ("forEach", 2),
            ("keys", 0),
            ("values", 0),
            ("entries", 0),
            ("getSetCookie", 0),
        ],
        operation,
    )?;
    iterator(ctx, &p, "entries")
}
