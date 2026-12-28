//! SVGMatrix and SVGTransform work at DOM (double) precision. SVG transforms
//! post-multiply, so the last transform in a list acts on the point first.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Matrix(pub(super) [f64; 6]);

impl Matrix {
    pub(super) const IDENTITY: Self = Self([1., 0., 0., 1., 0., 0.]);
    pub(super) fn read(ctx: &mut Ctx, obj: &Value) -> Js<Self> {
        let mut data = [0.; 6];
        for (v, name) in data.iter_mut().zip(["a", "b", "c", "d", "e", "f"]) {
            let field = ctx.member_get(obj, name)?;
            *v = ctx.coerce_number(&field)?;
        }
        Ok(Self(data))
    }
    pub(super) fn object(self, ctx: &mut Ctx) -> Js {
        geometry::make(ctx, "SVGMatrix", &self.0)
    }
    pub(super) fn point(self, x: f64, y: f64) -> [f64; 2] {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }
    pub(super) fn product(self, rhs: Self) -> Self {
        let [a, b, c, d, _, _] = self.0;
        let [x, y, z, w, u, v] = rhs.0;
        let [e, f] = self.point(u, v);
        Self([
            a * x + c * y,
            b * x + d * y,
            a * z + c * w,
            b * z + d * w,
            e,
            f,
        ])
    }
    pub(super) fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if det == 0. || !det.is_finite() {
            return None;
        }
        Some(Self([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]))
    }
    fn rotate(radians: f64, x: f64, y: f64) -> Self {
        let (s, c) = radians.sin_cos();
        Self([c, s, -s, c, x - c * x + s * y, y - s * x - c * y])
    }
    pub(super) fn transform(name: &str, args: &[f64]) -> (Self, u8, f64) {
        let x = args.first().copied().unwrap_or_default();
        let y = args.get(1).copied().unwrap_or_default();
        match name {
            "matrix" => {
                let mut m = [0.; 6];
                for (v, a) in m.iter_mut().zip(args) {
                    *v = *a;
                }
                (Self(m), 1, 0.)
            }
            "translate" => (Self([1., 0., 0., 1., x, y]), 2, 0.),
            "scale" | "scaleNonUniform" => (
                Self([x, 0., 0., args.get(1).copied().unwrap_or(x), 0., 0.]),
                3,
                0.,
            ),
            "rotate" => (
                Self::rotate(x.to_radians(), y, args.get(2).copied().unwrap_or_default()),
                4,
                x,
            ),
            "skewX" | "skewx" => (Self([1., 0., x.to_radians().tan(), 1., 0., 0.]), 5, x),
            "skewY" | "skewy" => (Self([1., x.to_radians().tan(), 0., 1., 0., 0.]), 6, x),
            "flipX" => (Self([-1., 0., 0., 1., 0., 0.]), 0, 0.),
            "flipY" => (Self([1., 0., 0., -1., 0., 0.]), 0, 0.),
            "rotateFromVector" => (Self::rotate(y.atan2(x), 0., 0.), 0, 0.),
            _ => (Self::IDENTITY, 0, 0.),
        }
    }
}

fn set_transform(ctx: &mut Ctx, obj: &Value, matrix: Value, kind: u8, angle: f64) -> Js {
    for (key, value) in [
        ("__matrix", matrix),
        ("__type", Num(kind as f64)),
        ("__angle", Num(angle)),
    ] {
        wrappers::hidden(ctx, obj, key, value)?;
    }
    Ok(Undefined)
}

pub(super) fn update(ctx: &mut Ctx, obj: &Value, m: Matrix, kind: u8, angle: f64) -> Js {
    let matrix = ctx.member_get(obj, "__matrix")?;
    let data = ctx.member_get(&matrix, "__d")?;
    for (i, n) in m.0.into_iter().enumerate() {
        ctx.member_set(&data, &i.to_string(), Num(n))?;
    }
    ctx.member_set(obj, "__type", Num(kind as f64))?;
    ctx.member_set(obj, "__angle", Num(angle))?;
    Ok(Undefined)
}

fn numbers(ctx: &mut Ctx, args: &[Value]) -> Js<Vec<f64>> {
    args.iter().map(|v| ctx.coerce_number(v)).collect()
}

pub(super) fn make(ctx: &mut Ctx, name: &str, v: &[f64]) -> Js {
    let (matrix, kind, angle) = Matrix::transform(&name.to_ascii_lowercase(), v);
    let obj = ctx.new_object_with_proto(&root(ctx, "SVGTransform"));
    let m = matrix.object(ctx)?;
    wrappers::hidden(ctx, &m, "__transform", obj.clone())?;
    set_transform(ctx, &obj, m, kind, angle)?;
    Ok(obj)
}

pub(super) fn prepare(ctx: &mut Ctx) -> Js<()> {
    let p = proto(ctx, "SVGTransform")?;
    ctx.set_realm_value_for_host(&ctx.global_this(), "SVGTransform", p);
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let point = root(ctx, "SVGPoint");
    operation(
        ctx,
        &point,
        "matrixTransform",
        1,
        Rc::new(|ctx, this, args| {
            let m = Matrix::read(ctx, &args[0])?;
            let x = ctx.member_get(&this, "x")?.as_num_opt().unwrap_or_default();
            let y = ctx.member_get(&this, "y")?.as_num_opt().unwrap_or_default();
            geometry::make(ctx, "SVGPoint", &m.point(x, y))
        }),
    )?;
    let p = root(ctx, "SVGMatrix");
    for (op, n) in [
        ("multiply", 1),
        ("translate", 2),
        ("scale", 1),
        ("scaleNonUniform", 2),
        ("rotate", 1),
        ("rotateFromVector", 2),
        ("flipX", 0),
        ("flipY", 0),
        ("skewX", 1),
        ("skewY", 1),
        ("inverse", 0),
    ] {
        operation(
            ctx,
            &p,
            op,
            n,
            Rc::new(move |ctx, this, args| {
                let lhs = Matrix::read(ctx, &this)?;
                if op == "inverse" {
                    if let Some(inverse) = lhs.inverse() {
                        return inverse.object(ctx);
                    }
                    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
                    return Err(ctx.construct_value(
                        ctor,
                        &[
                            Value::str("non-invertible"),
                            Value::str("InvalidStateError"),
                        ],
                    )?);
                }
                let rhs = if op == "multiply" {
                    Matrix::read(ctx, &args[0])?
                } else {
                    Matrix::transform(op, &numbers(ctx, &args[..n])?).0
                };
                lhs.product(rhs).object(ctx)
            }),
        )?;
    }
    let t = root(ctx, "SVGTransform");
    for (name, field) in [
        ("type", "__type"),
        ("angle", "__angle"),
        ("matrix", "__matrix"),
    ] {
        accessor(
            ctx,
            &t,
            name,
            Rc::new(move |ctx, this, _| ctx.member_get(&this, field)),
            None,
        );
    }
    for (op, kind, n) in [
        ("setMatrix", "matrix", 1),
        ("setTranslate", "translate", 2),
        ("setScale", "scale", 2),
        ("setRotate", "rotate", 3),
        ("setSkewX", "skewX", 1),
        ("setSkewY", "skewY", 1),
    ] {
        operation(
            ctx,
            &t,
            op,
            n,
            Rc::new(move |ctx, this, args| {
                let values = if kind == "matrix" {
                    Matrix::read(ctx, &args[0])?.0.to_vec()
                } else {
                    numbers(ctx, &args[..n])?
                };
                let (m, ty, angle) = Matrix::transform(kind, &values);
                update(ctx, &this, m, ty, angle)?;
                let params = values
                    .iter()
                    .map(f64::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                values::items::commit(ctx, &this, Some(format!("{kind}({params})")))?;
                Ok(Undefined)
            }),
        )?;
    }
    Ok(())
}
