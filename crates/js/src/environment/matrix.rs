//! DOMMatrix and DOMMatrixReadOnly share their column-major component store.
//! Whether a matrix is 2D depends on how it was created and modified.
use super::*;
pub(crate) mod coordinates;
pub(super) mod dictionary;
mod stringifier;
mod transform;

const STATES: &str = "geometry.matrices";
const COMPONENTS: [&str; 16] = [
    "m11", "m12", "m13", "m14", "m21", "m22", "m23", "m24", "m31", "m32", "m33", "m34", "m41",
    "m42", "m43", "m44",
];
const ALIASES: [(&str, usize); 6] = [("a", 0), ("b", 1), ("c", 4), ("d", 5), ("e", 12), ("f", 13)];

#[derive(Clone, Copy)]
struct Matrix {
    values: [f64; 16],
    is_2d: bool,
}
impl Default for Matrix {
    fn default() -> Self {
        Self {
            values: [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
            ],
            is_2d: true,
        }
    }
}

fn state(ctx: &mut Ctx, obj: &Value) -> Js {
    let states = collections::root(ctx, STATES);
    let data = invoke(ctx, &states, "get", std::slice::from_ref(obj))?;
    if data.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a DOMMatrixReadOnly"));
    }
    Ok(data)
}
fn read(ctx: &mut Ctx, obj: &Value) -> Js<Matrix> {
    let data = state(ctx, obj)?;
    let mut matrix = Matrix::default();
    for (i, n) in matrix.values.iter_mut().enumerate() {
        *n = ctx
            .member_get_index(&data, i)?
            .as_num_opt()
            .unwrap_or_default();
    }
    matrix.is_2d = flag(ctx, &data, "16")?;
    Ok(matrix)
}
fn write(ctx: &mut Ctx, obj: &Value, matrix: Matrix) -> Js<()> {
    let states = collections::root(ctx, STATES);
    let mut data = matrix.values.into_iter().map(Num).collect::<Vec<_>>();
    data.push(Bool(matrix.is_2d));
    let array = ctx.make_array(data);
    invoke(ctx, &states, "set", &[obj.clone(), array])?;
    Ok(())
}

fn iterable(ctx: &mut Ctx, input: &Value) -> Js<bool> {
    if input.as_obj().is_none() {
        return Ok(false);
    }
    let symbol = global(ctx, "Symbol")?;
    let iterator = ctx.member_get(&symbol, "iterator")?;
    Ok(collections::reflect(ctx, "get", &[input.clone(), iterator])?.is_callable())
}
fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let input = arg(args, 0);
    let mut matrix = Matrix::default();
    if !matches!(input, Undefined) {
        let states = collections::root(ctx, STATES);
        if invoke(ctx, &states, "has", std::slice::from_ref(input))?.boolean_value(ctx) {
            matrix = read(ctx, input)?;
        } else if iterable(ctx, input)? {
            let array = global(ctx, "Array")?;
            let sequence = invoke(ctx, &array, "from", std::slice::from_ref(input))?;
            let len = number(ctx, &sequence, "length")?;
            if len != 6. && len != 16. {
                return Err(
                    ctx.make_error("TypeError", "Expected six or sixteen matrix components")
                );
            }
            matrix.is_2d = len == 6.;
            for i in 0..len as usize {
                let component = ctx.member_get_index(&sequence, i)?;
                let index = if matrix.is_2d { ALIASES[i].1 } else { i };
                matrix.values[index] = ctx.coerce_number(&component)?;
            }
        } else {
            let css = ctx.coerce_string(input)?;
            matrix = transform::parse(&css)
                .ok_or_else(|| exception(ctx, "SyntaxError", "Invalid CSS transform"))?;
        }
    }
    write(ctx, obj, matrix)?;
    Ok(Undefined)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let states = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, STATES, states);
    let api = wrappers::Interfaces::new(ctx)?;
    for name in ["DOMMatrixReadOnly", "DOMMatrix"] {
        let mutable = name == "DOMMatrix";
        let ctor = constructor(ctx, name, 0, init)?;
        hidden(ctx, &g, name, ctor.clone())?;
        api.install(ctx, name, mutable.then_some("DOMMatrixReadOnly"), false)?;
        if mutable {
            hidden(ctx, &g, "WebKitCSSMatrix", ctor.clone())?;
        }
        let proto = ctx.member_get(&ctor, "prototype")?;
        for (key, index) in COMPONENTS
            .into_iter()
            .enumerate()
            .map(|(i, key)| (key, i))
            .chain(ALIASES)
        {
            let get = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, obj, _| {
                    let data = state(ctx, &obj)?;
                    ctx.member_get_index(&data, index)
                }),
            );
            let set = mutable.then(|| {
                ctx.new_native_fn(
                    &format!("set {key}"),
                    1,
                    Rc::new(move |ctx, obj, args| {
                        let n = ctx.coerce_number(arg(args, 0))?;
                        let data = state(ctx, &obj)?;
                        ctx.member_set(&data, &index.to_string(), Num(n))?;
                        if !ALIASES.iter().any(|&(_, i)| i == index)
                            && n != Matrix::default().values[index]
                        {
                            ctx.member_set(&data, "16", Bool(false))?;
                        }
                        Ok(Undefined)
                    }),
                )
            });
            ctx.define_accessor_value(&proto, key, Some(get), set, true);
        }
        if !mutable {
            for key in ["is2D", "isIdentity"] {
                let get = ctx.new_native_fn(
                    &format!("get {key}"),
                    0,
                    Rc::new(move |ctx, obj, _| {
                        let matrix = read(ctx, &obj)?;
                        Ok(Bool(if key == "is2D" {
                            matrix.is_2d
                        } else {
                            matrix.values == Matrix::default().values
                        }))
                    }),
                );
                ctx.define_accessor_value(&proto, key, Some(get), None, true);
            }
        }
    }
    dictionary::install(ctx)?;
    stringifier::install(ctx)
}
