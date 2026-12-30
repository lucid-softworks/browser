//! CharacterData offsets are unsigned UTF-16 code unit indices. Use Lumen's
//! slice intrinsic so even a boundary between surrogate halves is preserved.
use super::*;

fn data(ctx: &mut Ctx, n: NodeId) -> Js {
    call(ctx, "__textContent", &[number(n)])
}
fn len(ctx: &mut Ctx, s: &Value) -> Js<usize> {
    Ok(ctx
        .member_get(s, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize)
}
pub(crate) fn slice(ctx: &mut Ctx, s: &Value, start: usize, end: usize) -> Js {
    let f = ctx
        .realm_value_for_host(&ctx.global_this(), "mutation.slice")
        .unwrap();
    ctx.invoke(f, s.clone(), &[Num(start as f64), Num(end as f64)])
}
pub(crate) fn replace(ctx: &mut Ctx, n: NodeId, offset: usize, count: usize, insert: Value) -> Js {
    let d = data(ctx, n)?;
    let length = len(ctx, &d)?;
    if offset > length {
        return Err(error(ctx, "IndexSizeError"));
    }
    let count = count.min(length - offset);
    let value = if offset == 0 && count == length {
        insert.clone()
    } else {
        let left = slice(ctx, &d, 0, offset)?;
        let right = slice(ctx, &d, offset + count, length)?;
        Value::str(format!(
            "{}{}{}",
            ctx.coerce_string(&left)?,
            ctx.coerce_string(&insert)?,
            ctx.coerce_string(&right)?
        ))
    };
    call(ctx, "__setTextContent", &[number(n), value])?;
    // Appending cannot move an endpoint. Complete any other relocation
    // before scheduling observers, which can themselves edit the node.
    if offset < length {
        let added = len(ctx, &insert)?;
        environment::ranges::live::replace_data(ctx, n, offset, count, added)?;
    }
    notify(ctx, "__scheduleMODelivery", &[])?;
    Ok(Undefined)
}
pub(super) fn normalize(ctx: &mut Ctx, root: NodeId) -> Js {
    let mut stack = vec![];
    let push = |ctx: &mut Ctx, stack: &mut Vec<_>, p| {
        stack.extend(kids(ctx, p).into_iter().rev().map(|n| (p, n)))
    };
    push(ctx, &mut stack, root);
    while let Some((p, n)) = stack.pop() {
        if parent(ctx, n) != Some(p) {
            continue;
        }
        if ty(ctx, n) != 3 {
            push(ctx, &mut stack, n);
            continue;
        }
        let mut d = data(ctx, n)?;
        if len(ctx, &d)? == 0 {
            call(ctx, "__removeChild", &[number(p), number(n)])?;
            continue;
        }
        while let Some(other) = next(ctx, n) {
            if ty(ctx, other) != 3 {
                break;
            }
            let rhs = data(ctx, other)?;
            let Some(index) = kids(ctx, p).iter().position(|v| *v == other) else {
                break;
            };
            let offset = len(ctx, &d)?;
            notify(
                ctx,
                "__rangesMergeText",
                &[
                    number(n),
                    number(other),
                    number(p),
                    Num(index as f64),
                    Num(offset as f64),
                ],
            )?;
            d = Value::str(format!(
                "{}{}",
                ctx.coerce_string(&d)?,
                ctx.coerce_string(&rhs)?
            ));
            call(ctx, "__setTextContent", &[number(n), d.clone()])?;
            call(ctx, "__removeChild", &[number(p), number(other)])?;
        }
    }
    Ok(Undefined)
}
fn index(ctx: &mut Ctx, v: &Value) -> Js<usize> {
    Ok(ctx.coerce_number(v)?.trunc().rem_euclid(4294967296.) as usize)
}
pub(super) fn method(ctx: &mut Ctx, n: NodeId, op: &str, args: &[Value]) -> Js {
    let required = match op {
        "appendData" | "splitText" => 1,
        "replaceData" => 3,
        _ => 2,
    };
    if args.len() < required {
        return Err(ctx.make_error("TypeError", format!("{op} requires {required} arguments")));
    }
    let offset = if op == "appendData" {
        let s = data(ctx, n)?;
        len(ctx, &s)?
    } else {
        index(ctx, &args[0])?
    };
    let count = if matches!(op, "substringData" | "replaceData" | "deleteData") {
        index(ctx, &args[1])?
    } else {
        0
    };
    if matches!(op, "substringData" | "splitText") {
        let s = data(ctx, n)?;
        let length = len(ctx, &s)?;
        if offset > length {
            return Err(error(ctx, "IndexSizeError"));
        }
        if op == "substringData" {
            return slice(ctx, &s, offset, offset.saturating_add(count).min(length));
        }
        let tail = slice(ctx, &s, offset, length)?;
        let new = call(ctx, "__createText", &[tail])?;
        if let Some(p) = parent(ctx, n) {
            let i = kids(ctx, p).iter().position(|id| *id == n).unwrap();
            let before = optional(next(ctx, n));
            call(ctx, "__insertBefore", &[number(p), new.clone(), before])?;
            notify(
                ctx,
                "__rangesSplit",
                &[
                    number(n),
                    new.clone(),
                    Num(offset as f64),
                    number(p),
                    Num(i as f64),
                ],
            )?;
        }
        replace(ctx, n, offset, length - offset, Value::str(""))?;
        return call(ctx, "__nodeFor", &[new]);
    }
    let insert = if op == "deleteData" {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(&args[required - 1])?)
    };
    replace(ctx, n, offset, count, insert)
}
