//! Component-wise GLSL built-ins. Resolve overloads once at compile time.
use super::*;

#[derive(Clone, Copy)]
pub enum Op {
    Abs,
    Sign,
    Floor,
    Trunc,
    Ceil,
    Fract,
    Round,
    RoundEven,
    Degrees,
    Radians,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Sqrt,
    InverseSqrt,
    Exp,
    Log,
    Exp2,
    Log2,
    Pow,
    Mod,
    Min,
    Max,
    Step,
    Clamp,
    Mix,
    Smoothstep,
    Derivative(usize),
    FloatBits(bool),
    BitsFloat(bool),
    IsNan,
    IsInf,
    Determinant(usize),
    Inverse(usize, usize),
}

// GLSL matrices have at most four rows and columns. Use fixed storage
// for each minor and preserve column-major ordering.
fn cofactor(data: &[f32; 16], n: usize, col: usize, row: usize) -> f32 {
    let mut minor = [0.; 16];
    let mut index = 0;
    for (i, &x) in data[..n * n].iter().enumerate() {
        if i / n != col && i % n != row {
            minor[index] = x;
            index += 1;
        }
    }
    let d = determinant(&minor, n - 1);
    if (col + row).is_multiple_of(2) {
        d
    } else {
        -d
    }
}
fn determinant(data: &[f32; 16], n: usize) -> f32 {
    match n {
        1 => data[0],
        2 => data[0] * data[3] - data[1] * data[2],
        _ => (0..n)
            .map(|row| data[row] * cofactor(data, n, 0, row))
            .sum(),
    }
}
pub(super) fn matrix_call(name: &str, arg: &[Input]) -> Result<Vec<Input>> {
    let [Input::Matrix(cols, data)] = arg else {
        return Err("Expected matrix");
    };
    let n = *cols;
    let rows = data.len() / n;
    if name == "transpose" {
        return Ok(arithmetic::matrix(rows, n, |c, r| {
            data[r * rows + c].clone()
        }));
    }
    if n != rows {
        return Err("Expected square matrix");
    }
    if name == "determinant" {
        return Ok(vec![Input::Math(
            Op::Determinant(n),
            data.clone().into_boxed_slice(),
        )]);
    }
    if arithmetic::cost(data) * data.len() > 4096 {
        return Err("Matrix expression too large");
    }
    Ok(arithmetic::matrix(n, n, |c, r| {
        Input::Math(Op::Inverse(n, c * n + r), data.clone().into_boxed_slice())
    }))
}

impl Op {
    pub(super) fn eval(self, values: &[Input], inputs: &Inputs<'_>) -> f32 {
        match self {
            Self::Derivative(axis) => {
                let Some(_) = inputs.neighbors else {
                    return 0.;
                };
                let center = inputs.read(&values[0]);
                let delta = |k: usize| inputs.neighbor(k).read(&values[0]) - center;
                if axis == 2 {
                    delta(0).abs() + delta(1).abs()
                } else {
                    delta(axis)
                }
            }
            Self::BitsFloat(unsigned) => f32::from_bits(inputs.word(&values[0], unsigned)),
            _ => self.apply(|k| inputs.read(&values[k])),
        }
    }
    pub(super) fn apply(self, component: impl Fn(usize) -> f32) -> f32 {
        use Op::*;
        let a = component(0);
        let b = || component(1);
        let c = || component(2);
        match self {
            Determinant(n) | Inverse(n, _) => {
                let mut data = [0.; 16];
                for (k, x) in data.iter_mut().take(n * n).enumerate() {
                    *x = component(k)
                }
                let det = determinant(&data, n);
                if let Inverse(_, index) = self {
                    // Inverse is the transposed cofactor matrix divided by det.
                    cofactor(&data, n, index % n, index / n) / det
                } else {
                    det
                }
            }
            Derivative(_) | BitsFloat(_) => unreachable!("requires fragment or integer inputs"),
            FloatBits(true) => a.to_bits() as f32,
            FloatBits(false) => a.to_bits() as i32 as f32,
            IsNan => f32::from(a.is_nan()),
            IsInf => f32::from(a.is_infinite()),
            Abs => a.abs(),
            Sign => {
                if a == 0. {
                    0.
                } else {
                    a.signum()
                }
            }
            Floor => a.floor(),
            Trunc => a.trunc(),
            Ceil => a.ceil(),
            Fract => a - a.floor(),
            Round => a.round(),
            RoundEven => a.round_ties_even(),
            Degrees => a.to_degrees(),
            Radians => a.to_radians(),
            Sin => a.sin(),
            Cos => a.cos(),
            Tan => a.tan(),
            Asin => a.asin(),
            Acos => a.acos(),
            Atan => a.atan(),
            Atan2 => a.atan2(b()),
            Sinh => a.sinh(),
            Cosh => a.cosh(),
            Tanh => a.tanh(),
            Asinh => a.asinh(),
            Acosh => a.acosh(),
            Atanh => a.atanh(),
            Sqrt => a.sqrt(),
            InverseSqrt => a.sqrt().recip(),
            Exp => a.exp(),
            Log => a.ln(),
            Exp2 => a.exp2(),
            Log2 => a.log2(),
            Pow => a.powf(b()),
            Mod => {
                let y = b();
                a - y * (a / y).floor()
            }
            Min => a.min(b()),
            Max => a.max(b()),
            Step => f32::from(b() >= a),
            Clamp => a.max(b()).min(c()),
            Mix => {
                let t = c();
                a * (1. - t) + b() * t
            }
            Smoothstep => {
                let t = ((c() - a) / (b() - a)).clamp(0., 1.);
                t * t * (3. - 2. * t)
            }
        }
    }

    pub(super) fn named(name: &str, es3: bool) -> Option<Self> {
        use Op::*;
        Some(match name {
            "abs" => Abs,
            "sign" => Sign,
            "floor" => Floor,
            "ceil" => Ceil,
            "fract" => Fract,
            "degrees" => Degrees,
            "radians" => Radians,
            "sin" => Sin,
            "cos" => Cos,
            "tan" => Tan,
            "asin" => Asin,
            "acos" => Acos,
            "atan" => Atan,
            "sqrt" => Sqrt,
            "inversesqrt" => InverseSqrt,
            "exp" => Exp,
            "log" => Log,
            "exp2" => Exp2,
            "log2" => Log2,
            "pow" => Pow,
            "mod" => Mod,
            "min" => Min,
            "max" => Max,
            "step" => Step,
            "clamp" => Clamp,
            "mix" => Mix,
            "smoothstep" => Smoothstep,
            "round" if es3 => Round,
            "roundEven" if es3 => RoundEven,
            "trunc" if es3 => Trunc,
            "sinh" if es3 => Sinh,
            "cosh" if es3 => Cosh,
            "tanh" if es3 => Tanh,
            "asinh" if es3 => Asinh,
            "acosh" if es3 => Acosh,
            "atanh" if es3 => Atanh,
            _ => return None,
        })
    }

    pub(super) fn overload(
        mut self,
        sizes: &[usize],
        kind: Option<Kind>,
        es3: bool,
    ) -> Result<(Self, usize)> {
        use Op::*;
        if matches!(self, Atan) && sizes.len() == 2 {
            self = Atan2;
        }
        let n = *sizes.iter().max().ok_or("Expected argument")?;
        let valid = match self {
            Min | Max | Mod => sizes == [n, n] || sizes == [n, 1],
            Step => sizes == [n, n] || sizes == [1, n],
            Clamp => sizes == [n, n, n] || sizes == [n, 1, 1],
            Mix => sizes == [n, n, n] || sizes == [n, n, 1],
            Smoothstep => sizes == [n, n, n] || sizes == [1, 1, n],
            Atan2 | Pow => sizes == [n, n],
            _ => sizes == [n],
        };
        let valid_type = match kind {
            Some(Kind::Int) => es3 && matches!(self, Abs | Sign | Min | Max | Clamp),
            Some(Kind::Uint) => es3 && matches!(self, Min | Max | Clamp),
            None | Some(Kind::Float) => true,
            _ => false,
        };
        if !valid || !valid_type || !(1..=4).contains(&n) {
            return Err("No matching built-in overload");
        }
        Ok((self, n))
    }
    pub(super) fn lower(
        self,
        args: Vec<Vec<Input>>,
        kind: Option<Kind>,
        es3: bool,
    ) -> Result<Vec<Input>> {
        let sizes: Vec<_> = args.iter().map(Vec::len).collect();
        let (op, n) = self.overload(&sizes, kind, es3)?;
        Ok((0..n)
            .map(|i| Input::Math(op, args.iter().map(|v| v[i % v.len()].clone()).collect()))
            .collect())
    }
}

pub(super) fn geometry(
    name: &str,
    a: &[Input],
    b: &[Input],
    reference: Option<&[Input]>,
) -> Result<Vec<Input>> {
    let n = a.len();
    if !(1..=4).contains(&n)
        || n != b.len()
        || reference.is_some_and(|v| v.len() != if name == "refract" { 1 } else { n })
    {
        return Err("Incompatible vector sizes");
    }
    let mul = |x: &Input, y: &Input| Input::Binary(b'*', Box::new((x.clone(), y.clone())));
    let sub = |x, y| Input::Binary(b'-', Box::new((x, y)));
    if name == "cross" {
        if n != 3 {
            return Err("cross requires vec3 arguments");
        }
        return Ok((0..3)
            .map(|k| {
                let i = (k + 1) % 3;
                let j = (k + 2) % 3;
                sub(mul(&a[i], &b[j]), mul(&a[j], &b[i]))
            })
            .collect());
    }
    let dot = reference
        .filter(|_| name == "faceforward")
        .unwrap_or(a)
        .iter()
        .zip(b)
        .map(|(x, y)| mul(x, y))
        .reduce(|x, y| Input::Binary(b'+', Box::new((x, y))))
        .ok_or("Expected vector")?;
    if name == "dot" {
        return Ok(vec![dot]);
    }
    if name == "refract" {
        let eta = &reference.ok_or("Missing refraction ratio")?[0];
        let k = sub(
            Input::Number(1.),
            mul(&mul(eta, eta), &sub(Input::Number(1.), mul(&dot, &dot))),
        );
        let negative = Input::Binary(b'<', Box::new((k.clone(), Input::Number(0.))));
        let scale = Input::Binary(
            b'+',
            Box::new((mul(eta, &dot), Input::Math(Op::Sqrt, Box::new([k])))),
        );
        return Ok(a
            .iter()
            .zip(b)
            .map(|(x, y)| {
                Input::Select(Box::new((
                    negative.clone(),
                    Input::Number(0.),
                    sub(mul(eta, x), mul(&scale, y)),
                )))
            })
            .collect());
    }
    if name == "reflect" {
        let twice = mul(&Input::Number(2.), &dot);
        return Ok(a
            .iter()
            .zip(b)
            .map(|(x, y)| sub(x.clone(), mul(&twice, y)))
            .collect());
    }
    let negative = Input::Binary(b'<', Box::new((dot, Input::Number(0.))));
    Ok(a.iter()
        .map(|v| {
            Input::Select(Box::new((
                negative.clone(),
                v.clone(),
                sub(Input::Number(0.), v.clone()),
            )))
        })
        .collect())
}
