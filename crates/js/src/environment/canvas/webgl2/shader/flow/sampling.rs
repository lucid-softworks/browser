//! Texture operations in ordered shaders execute when control reaches
//! the instruction. Implicit LOD uses coordinates from the helper lanes.
use super::super::{Fragment, LookupOp, MAX_LOOKUPS};
use super::*;

#[derive(Clone, Copy)]
enum Source {
    Uniform {
        binding: usize,
        index_register: Option<usize>,
    },
    Argument {
        unit: usize,
        gl_type: i32,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    source: Source,
    coord: Value,
    level: Option<usize>,
    gradients: Option<[Value; 2]>,
    dst: Value,
    operation: LookupOp,
}
impl Sample {
    pub(super) fn implicit(self) -> bool {
        self.gradients.is_none() && matches!(self.operation, LookupOp::Implicit(..))
    }

    pub(super) fn execute(
        self,
        registers: &mut [f64],
        inputs: &Inputs<'_>,
        bindings: &[(usize, usize)],
        trace: Option<&mut Vec<[f32; 4]>>,
        neighbors: &[Vec<[f32; 4]>; 2],
        index: usize,
    ) {
        let mut coord = [0.; 4];
        for (i, x) in coord.iter_mut().take(self.coord.ty.width).enumerate() {
            *x = registers[self.coord.start + i] as f32;
        }
        let op = if let LookupOp::Implicit(_, offset) = self.operation {
            let adjacent = if let Some(gradients) = self.gradients {
                gradients.map(|g| {
                    let mut p = coord;
                    for (i, x) in p.iter_mut().enumerate().take(g.ty.width) {
                        *x += registers[g.start + i] as f32;
                    }
                    p
                })
            } else {
                if let Some(trace) = trace {
                    trace.push(coord);
                }
                std::array::from_fn(|k| neighbors[k].get(index).copied().unwrap_or(coord))
            };
            LookupOp::Implicit(adjacent, offset)
        } else {
            self.operation
        };
        let level = self.level.map_or(0., |i| registers[i] as f32);
        let Some(sample) = inputs.texture else {
            return;
        };
        let (unit, gl_type) = match self.source {
            Source::Argument { unit, gl_type } => (registers[unit], gl_type),
            Source::Uniform {
                binding,
                index_register,
            } => {
                let (slot, element) = bindings[binding];
                let u = &inputs.uniform[slot];
                let element = index_register.map_or(element, |i| registers[i] as i32 as usize);
                let Some(&unit) = u.data.get(element) else {
                    registers[self.dst.start..self.dst.start + self.dst.ty.width].fill(0.);
                    return;
                };
                (unit, u.gl_type)
            }
        };
        let pixel = sample(unit as usize, op, coord, level, gl_type);
        for i in 0..self.dst.ty.width {
            registers[self.dst.start + i] = match pixel {
                Fragment::Normalized(v) => v[i] as f64,
                Fragment::Integer(v) if self.dst.ty.kind == Kind::Int => v[i] as i32 as f64,
                Fragment::Integer(v) => v[i] as f64,
            };
        }
    }
}
// A sampler can come from a global uniform or from a field in a
// function argument. Calls target earlier definitions with disjoint
// register frames, so each callee can be summarized once.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SamplerUse {
    Uniform(usize, usize),
    Register(usize),
}

impl Compiler<'_> {
    pub(super) fn sampler_uses(&self, start: usize) -> Result<Vec<SamplerUse>> {
        use SamplerUse::{Register, Uniform};
        let mut uses = Vec::new();
        // Follow only registers consumed by texture operations. Walk
        // backwards so a reused temporary resolves to its last write.
        for &op in self.code[start..].iter().rev() {
            match op {
                Op::Sample(sample) => match sample.source {
                    Source::Uniform {
                        binding,
                        index_register,
                    } => {
                        let (slot, element) = self.samplers[binding];
                        let count = if index_register.is_some() {
                            self.uniforms[slot].count
                        } else {
                            1
                        };
                        uses.extend((element..element + count).rev().map(|i| Uniform(slot, i)));
                    }
                    Source::Argument { unit, .. } => uses.push(Register(unit)),
                },
                Op::Call(entry) => {
                    for &source in &self.function_samplers[&entry] {
                        if !uses.contains(&source) {
                            uses.push(source);
                        }
                    }
                }
                Op::Copy(dst, src, len) => {
                    for source in &mut uses {
                        if let Register(r) = source {
                            if (dst..dst + len).contains(r) {
                                *r = src + (*r - dst);
                            }
                        }
                    }
                }
                Op::Index { base, part, .. } if !uses.is_empty() => {
                    // A runtime subscript can select any record, but only
                    // the sampled field within each record is relevant.
                    let width = part.ty.len();
                    for k in 0..uses.len() {
                        if let Register(r) = uses[k] {
                            if (part.start..part.start + width).contains(&r) {
                                let first = base.start + (r - part.start);
                                uses[k] = Register(first);
                                for i in 1..base.ty.len() / width {
                                    uses.push(Register(first + i * width));
                                    if uses.len() > MAX_LOOKUPS {
                                        return Err("Too many active sampler sources");
                                    }
                                }
                            }
                        }
                    }
                }
                _ => (),
            }
            if uses.len() > MAX_LOOKUPS {
                return Err("Too many active sampler sources");
            }
        }
        Ok(uses)
    }

    pub(super) fn active_samplers(
        &self,
        start: usize,
        external: &[(usize, Kind, Input)],
    ) -> Result<Vec<(usize, usize)>> {
        let mut active = Vec::new();
        for source in self.sampler_uses(start)?.into_iter().rev() {
            let binding = match source {
                SamplerUse::Uniform(slot, element) => (slot, element),
                SamplerUse::Register(unit) => external
                    .iter()
                    .find_map(|(r, kind, input)| match input {
                        Input::Uniform(slot, element) if *r == unit && *kind == Kind::Sampler => {
                            Some((*slot, *element))
                        }
                        _ => None,
                    })
                    .ok_or("Unbound sampler argument")?,
            };
            if !active.contains(&binding) {
                active.push(binding);
            }
        }
        Ok(active)
    }
}

impl Compiler<'_> {
    pub(super) fn texture(&mut self, name: &str, depth: usize) -> Result<Value> {
        let id = self.t.peek()?;
        let mut index_register = None;
        let source;
        let sampler = self.samplers.len();
        let ty;
        let shadowed = self
            .symbols
            .iter()
            .enumerate()
            .rev()
            .find(|(_, s)| s.0 == id)
            .is_some_and(|(slot, _)| !self.sampler_symbols.contains(&slot));
        if let Some((slot, u)) = self.uniforms.iter().enumerate().find(|(_, u)| {
            !shadowed && u.kind == Kind::Sampler && u.name == id && !id.contains('.')
        }) {
            self.t.next()?;
            ty = u.gl_type;
            let (count, array) = (u.count, u.array);
            let mut element = 0;
            if array {
                self.t.expect("[")?;
                let mark = self.code.len();
                let first = self.next;
                let index = self.expr(1, depth + 1)?.value;
                self.t.expect("]")?;
                if index.ty != INT && !(self.es3 && index.ty == scalar(Kind::Uint)) {
                    return Err("Expected integer sampler index");
                }
                // GLSL ES 1.00 permits constant-index expressions involving
                // induction variables of enclosing validated for loops. NaN
                // propagates through folding to mark loop-dependent results.
                let mut known = self.constants.clone();
                for &i in &self.loop_indices {
                    known.insert(i, f64::NAN);
                }
                fold_constants(&self.code[mark..], first, &mut known)?;
                let n = *known.get(&index.start).ok_or("Nonconstant sampler index")?;
                if n.is_nan() && !self.es3 && !self.loop_indices.is_empty() {
                    index_register = Some(index.start);
                } else {
                    if !n.is_finite() || n < 0. {
                        return Err("Invalid sampler index");
                    }
                    element = n as usize;
                    self.code.truncate(mark);
                    self.next = first;
                }
            }
            let active = if index_register.is_some() { count } else { 1 };
            if element >= count || sampler + active > MAX_LOOKUPS {
                return Err("Invalid sampler index or too many lookups");
            }
            self.samplers
                .extend((element..element + active).map(|i| (slot, i)));
            source = Source::Uniform {
                binding: sampler,
                index_register,
            };
        } else {
            let value = self.expr(1, depth + 1)?.value;
            ty = value
                .ty
                .sampler
                .filter(|_| value.ty.count.is_none())
                .ok_or("Expected sampler field")?;
            source = Source::Argument {
                unit: value.start,
                gl_type: ty,
            };
        }
        let cube = matches!(ty, 0x8b60 | 0x8dcc | 0x8dd4 | 0x8dc5);
        let shadow = matches!(ty, 0x8b62 | 0x8dc4 | 0x8dc5);
        let dim = if matches!(ty, 0x8b5e | 0x8dca | 0x8dd2 | 0x8b62) {
            2
        } else {
            3
        };
        let fetch = name.starts_with("texelFetch");
        let projected = name.contains("Proj");
        let array = matches!(ty, 0x8dc1 | 0x8dcf | 0x8dd7 | 0x8dc4);
        let offset = name.ends_with("Offset");
        let spatial = if array { 2 } else { dim };
        let size = name == "textureSize";
        let explicit = name.contains("Lod");
        let legacy = name.starts_with("texture2D") || name.starts_with("textureCube");
        if legacy == self.es3
            || legacy && explicit && self.fragment
            || legacy && cube != name.starts_with("textureCube")
            || fetch && (cube || shadow)
            || projected && (cube || array)
            || array && shadow && name == "textureOffset"
            || cube && offset
            || explicit && shadow && dim == 3
        {
            return Err("Invalid sampler overload");
        }
        self.t.expect(",")?;
        let coord = if size {
            Value { ty: VOID, start: 0 }
        } else {
            let coord = self.expr(1, depth + 1)?.value;
            let expected = Ty {
                width: dim + usize::from(shadow),
                ..if fetch { INT } else { FLOAT }
            };
            if projected {
                if coord.ty.width <= expected.width
                    || coord.ty
                        != (Ty {
                            width: coord.ty.width,
                            ..FLOAT
                        })
                {
                    return Err("Invalid projective texture coordinates");
                }
                let projected = self.alloc(expected)?;
                for c in 0..expected.width {
                    self.code.push(Op::Binary(
                        projected.start + c,
                        "/",
                        coord.start + c,
                        coord.start + coord.ty.width - 1,
                    ));
                }
                projected
            } else {
                if coord.ty != expected {
                    return Err("Invalid texture coordinates");
                }
                coord
            }
        };
        let gradients = if name.contains("Grad") {
            let mut gradient = || -> Result<Value> {
                self.t.expect(",")?;
                let g = self.expr(1, depth + 1)?.value;
                if g.ty
                    != (Ty {
                        width: spatial,
                        ..FLOAT
                    })
                {
                    return Err("Invalid texture gradient");
                }
                Ok(g)
            };
            Some([gradient()?, gradient()?])
        } else {
            None
        };
        let mut level = None;
        if size || fetch || explicit {
            if !size {
                self.t.expect(",")?;
            }
            let value = self.expr(1, depth + 1)?.value;
            if value.ty != if size || fetch { INT } else { FLOAT } {
                return Err("Invalid texture level");
            }
            level = Some(value.start);
        }
        let mut offsets = [0; 3];
        if offset {
            self.t.expect(",")?;
            let mark = self.code.len();
            let first = self.next;
            let value = self.expr(1, depth + 1)?.value;
            if value.ty
                != (Ty {
                    width: spatial,
                    ..INT
                })
            {
                return Err("Invalid texture offset type");
            }
            offsets = constant_offset(&self.code[mark..], value, first, self.constants.clone())?;
            self.code.truncate(mark);
            self.next = first;
        }
        if self.t.peek()? == "," {
            if !self.fragment || level.is_some() || gradients.is_some() || array && shadow {
                return Err("Invalid texture bias");
            }
            self.t.next()?;
            let bias = self.expr(1, depth + 1)?.value;
            if bias.ty != FLOAT {
                return Err("Expected float texture bias");
            }
            level = Some(bias.start);
        }
        self.t.expect(")")?;
        let kind = if size {
            Kind::Int
        } else {
            match ty {
                0x8dca..=0x8dcf => Kind::Int,
                0x8dd2..=0x8dd7 => Kind::Uint,
                _ => Kind::Float,
            }
        };
        let width = if size {
            if cube {
                2
            } else {
                dim
            }
        } else if shadow {
            1
        } else {
            4
        };
        let dst = self.alloc(Ty {
            width,
            ..scalar(kind)
        })?;
        let operation = if size {
            LookupOp::Size
        } else if fetch {
            LookupOp::Fetch(offsets)
        } else if explicit || !self.fragment && gradients.is_none() {
            LookupOp::Sample(offsets)
        } else {
            LookupOp::Implicit([[0.; 4]; 2], offsets)
        };
        self.code.push(Op::Sample(Sample {
            source,
            coord,
            level,
            gradients,
            dst,
            operation,
        }));
        Ok(dst)
    }
}

// Fold only instructions emitted by the offset expression. Reads of
// uniforms and mutable locals must never become dynamic texture offsets.
fn constant_offset(
    code: &[Op],
    value: Value,
    first: usize,
    mut constants: HashMap<usize, f64>,
) -> Result<[i32; 3]> {
    fold_constants(code, first, &mut constants)?;
    let mut result = [0; 3];
    for (i, x) in result.iter_mut().enumerate().take(value.ty.width) {
        let n = constants
            .get(&(value.start + i))
            .ok_or("Nonconstant texture operand")?;
        if !(-8.0..=7.0).contains(n) || n.fract() != 0. {
            return Err("Texture offset out of range");
        }
        *x = *n as i32;
    }
    Ok(result)
}
pub(super) fn fold_constants(
    code: &[Op],
    first: usize,
    constants: &mut HashMap<usize, f64>,
) -> Result<()> {
    for op in code {
        let get = |i: &usize| {
            constants
                .get(i)
                .copied()
                .ok_or("Nonconstant texture operand")
        };
        let (dst, n) = match op {
            Op::Literal(i, n) => (*i, *n),
            Op::Cast(i, x, kind) | Op::FloatToInteger(i, x, kind) => {
                let value = get(x)?;
                let result = if value.is_nan() {
                    f64::NAN
                } else if matches!(op, Op::Cast(..)) {
                    cast(value, *kind)
                } else {
                    float_to_integer(value, *kind)
                };
                (*i, result)
            }
            Op::Copy(i, x, len) if *i >= first => {
                let data = (0..*len)
                    .map(|k| get(&(x + k)))
                    .collect::<Result<Vec<_>>>()?;
                for (k, value) in data.into_iter().enumerate() {
                    constants.insert(i + k, value);
                }
                continue;
            }
            Op::Index { base, index, part } if part.start >= first => {
                let index = get(index)?;
                if !index.is_finite() || index < 0. {
                    return Err("Invalid constant index");
                }
                let index = index as usize;
                if index >= base.ty.len() / part.ty.len() {
                    return Err("Invalid constant index");
                }
                let src = base.start + index * part.ty.len();
                let data = (0..part.ty.len())
                    .map(|k| get(&(src + k)))
                    .collect::<Result<Vec<_>>>()?;
                for (k, value) in data.into_iter().enumerate() {
                    constants.insert(part.start + k, value);
                }
                continue;
            }
            code_op @ (Op::Math(i, op, _) | Op::MatrixMath(i, op, _)) => {
                let missing = std::cell::Cell::new(false);
                let source = |k: usize| match code_op {
                    Op::Math(_, _, src) => src[k],
                    Op::MatrixMath(_, _, base) => base + k,
                    _ => unreachable!(),
                };
                let value = op.apply(|k| match get(&source(k)) {
                    Ok(v) => v as f32,
                    Err(_) => {
                        missing.set(true);
                        0.
                    }
                });
                if missing.get() {
                    return Err("Nonconstant math argument");
                }
                if !value.is_finite() {
                    return Err("Nonconstant math operand");
                }
                (*i, f64::from(value))
            }
            Op::Select(i, test, yes, no) => {
                let (test, yes, no) = (get(test)?, get(yes)?, get(no)?);
                (
                    *i,
                    if test.is_nan() {
                        f64::NAN
                    } else if test != 0. {
                        yes
                    } else {
                        no
                    },
                )
            }
            Op::Unary(i, "abs", x) => (*i, get(x)?.abs()),
            Op::Unary(i, "-", x) => (*i, -get(x)?),
            Op::Integer(i, op, x, y, kind) => {
                let (a, b) = (get(x)?, get(y)?);
                (
                    *i,
                    if a.is_nan() || b.is_nan() {
                        f64::NAN
                    } else {
                        integer(op, a, b, *kind)
                    },
                )
            }
            Op::Binary(i, op, x, y) => {
                let (a, b) = (get(x)?, get(y)?);
                (
                    *i,
                    match *op {
                        "min" => a.min(b),
                        "max" => a.max(b),
                        "+" => a + b,
                        "-" => a - b,
                        "*" => a * b,
                        "/" => a / b,
                        ">" => f64::from(a > b),
                        "<" => f64::from(a < b),
                        "==" => f64::from(a == b),
                        "!=" => f64::from(a != b),
                        ">=" => f64::from(a >= b),
                        "<=" => f64::from(a <= b),
                        _ => return Err("Invalid offset arithmetic"),
                    },
                )
            }
            _ => return Err("Nonconstant texture operand"),
        };
        if dst < first {
            return Err("Texture operand has side effects");
        }
        constants.insert(dst, n);
    }
    Ok(())
}
