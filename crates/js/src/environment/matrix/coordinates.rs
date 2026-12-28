//! DOMPoint and DOMPointReadOnly share four unrestricted double coordinates.
use super::*;
const POINTS: &str = "geometry.points";
const KEYS: [&str; 4] = ["x", "y", "z", "w"];

fn store(ctx: &mut Ctx, obj: &Value, coords: [f64; 4]) -> Js {
    let map = collections::root(ctx, POINTS);
    let values = ctx.make_array(coords.into_iter().map(Num).collect());
    invoke(ctx, &map, "set", &[obj.clone(), values])
}
fn coordinates(ctx: &mut Ctx, obj: &Value) -> Js {
    let map = collections::root(ctx, POINTS);
    let coords = invoke(ctx, &map, "get", std::slice::from_ref(obj))?;
    if matches!(coords, Undefined) {
        return Err(ctx.make_error("TypeError", "Expected a DOMPointReadOnly"));
    }
    Ok(coords)
}
fn create(ctx: &mut Ctx, key: &str, coords: [f64; 4]) -> Js {
    let obj = ctx.new_object_with_proto(&collections::root(ctx, key));
    store(ctx, &obj, coords)?;
    Ok(obj)
}
fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let mut coords = [0., 0., 0., 1.];
    for (v, n) in args.iter().zip(&mut coords) {
        if !matches!(v, Undefined) {
            *n = ctx.coerce_number(v)?;
        }
    }
    store(ctx, obj, coords)
}
fn from_dict(ctx: &mut Ctx, obj: &Value) -> Js<[f64; 4]> {
    let mut coords = [0., 0., 0., 1.];
    if matches!(obj, Undefined | Null) {
        return Ok(coords);
    }
    if obj.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a point dictionary"));
    }
    // Read dictionary members in Web IDL order.
    for i in [3, 0, 1, 2] {
        let v = ctx.member_get(obj, KEYS[i])?;
        if !matches!(v, Undefined) {
            coords[i] = ctx.coerce_number(&v)?;
        }
    }
    Ok(coords)
}
fn transform(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let (matrix, point) = if op == "matrixTransform" {
        let matrix = dictionary::convert(ctx, arg(args, 0))?;
        let data = coordinates(ctx, &obj)?;
        let mut p = [0.; 4];
        for (i, n) in p.iter_mut().enumerate() {
            *n = number(ctx, &data, &i.to_string())?;
        }
        (matrix, p)
    } else {
        let p = from_dict(ctx, arg(args, 0))?;
        (read(ctx, &obj)?, p)
    };
    let result = std::array::from_fn(|row| {
        (0..4)
            .map(|col| matrix.values[col * 4 + row] * point[col])
            .sum()
    });
    create(ctx, "point.mutable", result)
}
fn translate(ctx: &mut Ctx, obj: Value, _: &str, args: &[Value]) -> Js {
    let mut m = Matrix::default();
    for (i, v) in args.iter().take(3).enumerate() {
        if !matches!(v, Undefined) {
            m.values[12 + i] = ctx.coerce_number(v)?;
        }
    }
    m.is_2d = m.values[14] == 0.;
    let matrix = read(ctx, &obj)?.product(m);
    dictionary::create(ctx, "matrix.mutable", matrix)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let points = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, POINTS, points);
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, slot) in [
        ("DOMPointReadOnly", "point.readonly"),
        ("DOMPoint", "point.mutable"),
    ] {
        let mutable = name == "DOMPoint";
        let ctor = constructor(ctx, name, 0, init)?;
        hidden(ctx, &g, name, ctor.clone())?;
        api.install(ctx, name, mutable.then_some("DOMPointReadOnly"), false)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        ctx.set_realm_value_for_host(&g, slot, proto.clone());
        let from = ctx.new_native_fn(
            "fromPoint",
            0,
            Rc::new(move |ctx, _, args| {
                let coords = from_dict(ctx, arg(args, 0))?;
                create(ctx, slot, coords)
            }),
        );
        hidden(ctx, &ctor, "fromPoint", from)?;
        for (index, key) in KEYS.into_iter().enumerate() {
            let get = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, obj, _| {
                    let values = coordinates(ctx, &obj)?;
                    ctx.member_get_index(&values, index)
                }),
            );
            let set = mutable.then(|| {
                ctx.new_native_fn(
                    &format!("set {key}"),
                    1,
                    Rc::new(move |ctx, obj, args| {
                        let values = coordinates(ctx, &obj)?;
                        let v = ctx.coerce_number(arg(args, 0))?;
                        ctx.member_set(&values, &index.to_string(), Num(v))?;
                        Ok(Undefined)
                    }),
                )
            });
            ctx.define_accessor_value(&proto, key, Some(get), set, true);
        }
        if !mutable {
            methods(ctx, &proto, &[("matrixTransform", 0)], transform)?;
            methods(ctx, &proto, &[("toJSON", 0)], |ctx, obj, _, _| {
                let data = coordinates(ctx, &obj)?;
                let out = object(ctx, &[])?;
                for (index, key) in KEYS.into_iter().enumerate() {
                    let v = ctx.member_get_index(&data, index)?;
                    ctx.member_set(&out, key, v)?;
                }
                Ok(out)
            })?;
        }
    }
    let proto = collections::root(ctx, "matrix.readonly");
    methods(ctx, &proto, &[("transformPoint", 0)], transform)?;
    methods(ctx, &proto, &[("translate", 0)], translate)
}
