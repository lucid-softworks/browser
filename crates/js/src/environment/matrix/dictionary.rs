//! Web IDL dictionary conversion shared by DOMMatrix, canvas and Path2D.
use super::*;

fn optional(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<Option<f64>> {
    let v = ctx.member_get(obj, key)?;
    if matches!(v, Undefined) {
        Ok(None)
    } else {
        ctx.coerce_number(&v).map(Some)
    }
}

pub(crate) fn affine(ctx: &mut Ctx, obj: &Value) -> Js<[f64; 6]> {
    let mut result = [1., 0., 0., 1., 0., 0.];
    if matches!(obj, Undefined | Null) {
        return Ok(result);
    }
    if obj.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a matrix dictionary"));
    }
    // Convert members in Web IDL order. Getters may have side effects or throw.
    let mut aliases = [None; 6];
    let mut components = [None; 6];
    for (i, (k, _)) in ALIASES.into_iter().enumerate() {
        aliases[i] = optional(ctx, obj, k)?
    }
    for (i, (_, idx)) in ALIASES.into_iter().enumerate() {
        components[i] = optional(ctx, obj, COMPONENTS[idx])?;
    }
    for i in 0..6 {
        if let (Some(a), Some(b)) = (aliases[i], components[i]) {
            // SameValueZero permits matching NaNs and either sign of zero.
            if a != b && !(a.is_nan() && b.is_nan()) {
                return Err(ctx.make_error("TypeError", "Conflicting matrix aliases"));
            }
        }
        result[i] = components[i].or(aliases[i]).unwrap_or(result[i]);
    }
    Ok(result)
}
fn planar(values: [f64; 6]) -> Matrix {
    let mut m = Matrix::default();
    for ((_, i), x) in ALIASES.into_iter().zip(values) {
        m.values[i] = x
    }
    m
}
pub(super) fn convert(ctx: &mut Ctx, obj: &Value) -> Js<Matrix> {
    let mut matrix = planar(affine(ctx, obj)?);
    if matches!(obj, Undefined | Null) {
        return Ok(matrix);
    }
    let is_2d = ctx.member_get(obj, "is2D")?;
    for (i, name) in COMPONENTS.into_iter().enumerate() {
        if ALIASES.iter().any(|&(_, index)| index == i) {
            continue;
        }
        if let Some(x) = optional(ctx, obj, name)? {
            if x != matrix.values[i] {
                matrix.is_2d = false
            }
            matrix.values[i] = x;
        }
    }
    if !matches!(is_2d, Undefined) {
        if is_2d.boolean_value(ctx) && !matrix.is_2d {
            return Err(ctx.make_error("TypeError", "Non-planar matrix marked is2D"));
        }
        matrix.is_2d = is_2d.boolean_value(ctx);
    }
    Ok(matrix)
}
pub(super) fn create(ctx: &mut Ctx, name: &str, m: Matrix) -> Js {
    let proto = collections::root(ctx, name);
    let obj = ctx.new_object_with_proto(&proto);
    write(ctx, &obj, m)?;
    Ok(obj)
}
pub(crate) fn canvas_matrix(ctx: &mut Ctx, values: [f64; 6]) -> Js {
    create(ctx, "matrix.mutable", planar(values))
}
fn multiply(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let rhs = convert(ctx, arg(args, 0))?;
    let lhs = read(ctx, &obj)?;
    let result = if op == "preMultiplySelf" {
        rhs.product(lhs)
    } else {
        lhs.product(rhs)
    };
    if op == "multiply" {
        create(ctx, "matrix.mutable", result)
    } else {
        write(ctx, &obj, result)?;
        Ok(obj)
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    for (name, key) in [
        ("DOMMatrixReadOnly", "matrix.readonly"),
        ("DOMMatrix", "matrix.mutable"),
    ] {
        let ctor = global(ctx, name)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        ctx.set_realm_value_for_host(&ctx.global_this(), key, proto.clone());
        let f = ctx.new_native_fn(
            "fromMatrix",
            0,
            Rc::new(move |ctx, _, args| {
                let m = convert(ctx, arg(args, 0))?;
                create(ctx, key, m)
            }),
        );
        hidden(ctx, &ctor, "fromMatrix", f)?;
        if name == "DOMMatrix" {
            methods(
                ctx,
                &proto,
                &[("multiplySelf", 0), ("preMultiplySelf", 0)],
                multiply,
            )?
        } else {
            methods(ctx, &proto, &[("multiply", 0)], multiply)?
        }
    }
    Ok(())
}
