//! Live DOMStringMap access to an element's data-* attributes.
use super::*;
fn dataset(ctx: &mut Ctx, el: Value, _: &[Value]) -> Js {
    let state = reflection::wrapper_state(ctx, &el)?;
    let cached = ctx.member_get(&state, "dataset")?;
    if !matches!(cached, Undefined) {
        return Ok(cached);
    }
    let id = number(ctx, &el, "__node")?;
    let handler = Value::Obj(ctx.new_object());
    for (op, n) in [("get", 3), ("has", 2), ("set", 4), ("deleteProperty", 2)] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, _, args| {
                let Value::Str(key) = arg(args, 1) else {
                    return collections::reflect(ctx, op, args);
                };
                let mut name = String::from("data-");
                for c in key.chars() {
                    if c.is_ascii_uppercase() {
                        name.push('-')
                    }
                    name.push(c.to_ascii_lowercase());
                }
                let doc = global(ctx, "document")?;
                let key = Value::str(name);
                match op {
                    "set" => {
                        let v = match arg(args, 2) {
                            Null | Undefined => Value::str(""),
                            v => Value::str(ctx.coerce_string(v)?),
                        };
                        invoke(ctx, &doc, "__setAttr", &[Num(id), key, v])?;
                    }
                    "deleteProperty" => {
                        invoke(ctx, &doc, "__removeAttr", &[Num(id), key])?;
                    }
                    _ => {
                        let v = invoke(ctx, &doc, "__getAttr", &[Num(id), key])?;
                        let has = !matches!(v, Null | Undefined);
                        return Ok(if op == "has" {
                            Bool(has)
                        } else if has {
                            v
                        } else {
                            Undefined
                        });
                    }
                }
                Ok(Bool(true))
            }),
        );
        hidden(ctx, &handler, op, f)?;
    }
    let proxy = global(ctx, "Proxy")?;
    let target = Value::Obj(ctx.new_object());
    let value = ctx.construct_value(proxy, &[target, handler])?;
    ctx.member_set(&state, "dataset", value.clone())?;
    Ok(value)
}
pub(crate) fn install(ctx: &mut Ctx, proto: &Value) {
    let get = ctx.new_native_fn("get dataset", 0, Rc::new(dataset));
    let set = ctx.new_native_fn(
        "set dataset",
        1,
        Rc::new(|ctx, el, args| {
            hidden(ctx, &el, "dataset", arg(args, 0).clone())?;
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(proto, "dataset", Some(get), Some(set), false);
}
