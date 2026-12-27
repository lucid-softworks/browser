//! Serialize the stored components, without invoking user-defined getters.
use super::*;

fn stringify(ctx: &mut Ctx, obj: Value, _args: &[Value]) -> Js {
    let matrix = read(ctx, &obj)?;
    if !matrix.values.iter().all(|x| x.is_finite()) {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "Cannot serialize a non-finite matrix",
        ));
    }
    let mut result = String::from(if matrix.is_2d { "matrix(" } else { "matrix3d(" });
    for (i, v) in matrix.values.into_iter().enumerate() {
        if matrix.is_2d && !ALIASES.iter().any(|&(_, index)| index == i) {
            continue;
        }
        if i != 0 {
            result.push_str(", ")
        }
        // Use the VM's number-to-string conversion for precision, exponent
        // thresholds and the canonical spelling of negative zero.
        result.push_str(&ctx.coerce_string(&Num(v))?);
    }
    result.push(')');
    Ok(Value::str(result))
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "DOMMatrixReadOnly")?;
    let f = ctx.new_native_fn("toString", 0, Rc::new(stringify));
    hidden(ctx, &proto, "toString", f)
}
