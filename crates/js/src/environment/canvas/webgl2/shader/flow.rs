//! Ordered code for GLSL functions with side effects. Values occupy successive
//! scalar registers. Calls can only target earlier definitions, so each
//! function owns a disjoint frame and no recursive allocation is necessary.
use super::{
    arrays, identifier, language_identifier, HashMap, Input, Inputs, Kind, Result, Tokens,
};
use std::{collections::HashSet, sync::Arc};
mod expressions;
mod prototypes;
pub(super) use prototypes::skip_array_size;
mod records;
mod sampling;
pub(super) use records::Records;
use sampling::Sample;
// Prototypes may precede uniform and attribute declarations. Keep their
// signatures for overload resolution after the interface has been parsed.
pub(super) fn take_prototype<'a>(source: &'a str, t: &mut Tokens<'a>) -> Result<Option<&'a str>> {
    if !prototypes::starts_with_prototype(Tokens(source))? {
        return Ok(None);
    }
    while t.next()? != ";" {
        if t.0.is_empty() {
            return Err("Incomplete prototype");
        }
    }
    Ok(Some(&source[..source.len() - t.0.len()]))
}

// A full 1,024-vector uniform bank must leave room for temporaries.
const SLOTS: usize = 2048;
// Vertex programs with several constant-bound loops can require many
// more steps than a fragment. Keep the tighter per-pixel execution limit.
const FRAGMENT_STEPS: usize = 32768;
const VERTEX_STEPS: usize = 98304;

#[derive(Clone, Copy, PartialEq)]
struct Ty {
    kind: Kind,
    width: usize,
    cols: usize,
    record: Option<usize>,
    sampler: Option<i32>,
    count: Option<usize>,
}
const fn scalar(kind: Kind) -> Ty {
    Ty {
        kind,
        width: 1,
        cols: 1,
        record: None,
        sampler: None,
        count: None,
    }
}
const INT: Ty = scalar(Kind::Int);
const BOOL: Ty = scalar(Kind::Bool);
const FLOAT: Ty = scalar(Kind::Float);
const VOID: Ty = Ty { width: 0, ..FLOAT };
impl Ty {
    fn named(s: &str) -> Result<Self> {
        if s == "void" {
            return Ok(VOID);
        }
        if s.starts_with("mat") {
            let m = super::Uniform::new("", s, false, 1, true)?;
            return Ok(Self {
                width: m.cols * m.rows,
                cols: m.cols,
                ..FLOAT
            });
        }
        let width = arrays::width(s).ok_or("Expected scalar or vector type")?;
        let kind = match s.as_bytes()[0] {
            b'i' => Kind::Int,
            b'u' => Kind::Uint,
            b'b' => Kind::Bool,
            _ => Kind::Float,
        };
        Ok(Self {
            kind,
            width,
            cols: 1,
            record: None,
            sampler: None,
            count: None,
        })
    }
    fn array(self, t: &mut Tokens<'_>) -> Result<Self> {
        if t.peek()? != "[" {
            return Ok(self);
        }
        let n = t.index()?;
        if self.count.is_some() || self == VOID || !(1..=64).contains(&n) {
            return Err("Invalid array extent");
        }
        Ok(Self {
            count: Some(n),
            ..self
        })
    }
    fn len(self) -> usize {
        self.width * self.count.unwrap_or(1)
    }
}
#[derive(Clone, Copy)]
struct Value {
    start: usize,
    ty: Ty,
}
#[derive(Clone, Copy)]
enum Place {
    Direct(Value),
    Swizzle([usize; 4]),
    // The register holds a checked scalar offset from the root variable.
    Indexed(Value, usize),
    IndexedSwizzle(Value, usize, [usize; 4]),
}
#[derive(Clone, Copy)]
struct Term {
    value: Value,
    place: Option<Place>,
}
impl From<Value> for Term {
    fn from(value: Value) -> Self {
        Self { value, place: None }
    }
}

#[derive(Clone, Copy)]
enum Geometry {
    Dot,
    Cross,
    Normalize,
    FaceForward,
    Reflect,
    Refract,
}
#[derive(Clone, Copy)]
enum Packing {
    Snorm,
    Unorm,
    Half,
}
impl Packing {
    fn builtin(name: &str) -> Option<(Self, bool)> {
        let (name, unpack) = name.strip_prefix("un").map_or((name, false), |s| (s, true));
        Some((
            match name {
                "packSnorm2x16" => Self::Snorm,
                "packUnorm2x16" => Self::Unorm,
                "packHalf2x16" => Self::Half,
                _ => return None,
            },
            unpack,
        ))
    }
    fn pack(self, value: f64) -> u16 {
        let x = value as f32;
        match self {
            Self::Snorm => (x.clamp(-1., 1.) * 32767.).round() as i16 as u16,
            Self::Unorm => (x.clamp(0., 1.) * 65535.).round() as u16,
            Self::Half => half::f16::from_f32(x).to_bits(),
        }
    }
    fn unpack(self, value: u16) -> f64 {
        f64::from(match self {
            Self::Snorm => (f32::from(value as i16) / 32767.).max(-1.),
            Self::Unorm => f32::from(value) / 65535.,
            Self::Half => half::f16::from_bits(value).to_f32(),
        })
    }
}
#[derive(Clone, Copy)]
enum Op {
    // ES 3.00 sequence results cannot participate in constant folding.
    Sequence,
    Sample(Sample),
    Geometry(Geometry, Value, Value, Value, Value),
    Literal(usize, f64),
    Derivative(Value, Value, usize),
    Copy(usize, usize, usize),
    Cast(usize, usize, Kind),
    FloatToInteger(usize, usize, Kind),
    Reinterpret(Value, Value),
    Pack(Packing, usize, usize),
    Unpack(Packing, usize, usize),
    Math(usize, super::math::Op, [usize; 3]),
    MatrixMath(usize, super::math::Op, usize),
    Select(usize, usize, usize, usize),
    Unary(usize, &'static str, usize),
    Integer(usize, &'static str, usize, usize, Kind),
    Binary(usize, &'static str, usize, usize),
    Product {
        dst: usize,
        left: Value,
        right: Value,
        rows: usize,
        cols: usize,
        shared: usize,
    },
    // Keep each dimension's bounds when writing through nested records.
    Subscript {
        dst: usize,
        outer: Option<usize>,
        inner: usize,
        count: usize,
        stride: usize,
    },
    Store {
        base: Value,
        offset: usize,
        part: Value,
    },
    BlockLoad {
        first: usize,
        index: Option<(usize, usize)>,
        part: Value,
    },
    Index {
        base: Value,
        index: usize,
        part: Value,
    },
    Branch(usize, bool, usize),
    Jump(usize),
    Call(usize),
    Return,
}
#[derive(Clone)]
pub struct Program {
    code: Arc<[Op]>,
    steps: usize,
    registers: usize,
    samplers: Vec<(usize, usize)>,
    derivatives: bool,
    external: Vec<(usize, Kind, Input)>,
    block_offsets: Arc<[usize]>,
}
impl Program {
    pub(super) fn remap(&mut self, indices: &[usize]) {
        for (slot, _) in &mut self.samplers {
            *slot = indices[*slot];
        }
        for (_, _, x) in &mut self.external {
            x.remap(indices)
        }
    }
    pub(super) fn run(&self, inputs: &Inputs<'_>, start: usize) -> [f64; 4] {
        // Run helper fragments along uniform control flow and record only
        // operands consumed by derivatives. The same instruction limit
        // bounds the number of recorded values for each invocation.
        let mut traces = [Vec::new(), Vec::new()];
        if self.derivatives && inputs.neighbors.is_some() {
            for (k, trace) in traces.iter_mut().enumerate() {
                self.lane(
                    &inputs.neighbor(k),
                    start,
                    Some(trace),
                    &[Vec::new(), Vec::new()],
                );
            }
        }
        self.lane(inputs, start, None, &traces)
    }
    fn lane(
        &self,
        inputs: &Inputs<'_>,
        start: usize,
        record: Option<&mut Vec<[f32; 4]>>,
        traces: &[Vec<[f32; 4]>; 2],
    ) -> [f64; 4] {
        // Keep small programs on the stack. Large local matrices and
        // arrays pay for only their own high-water mark.
        let mut small = [0.; 128];
        let mut large;
        let r = if self.registers <= small.len() {
            &mut small[..]
        } else {
            large = vec![0.; self.registers];
            &mut large[..]
        };
        self.execute(inputs, r, record, traces);
        std::array::from_fn(|i| r.get(start + i).copied().unwrap_or_default())
    }
    pub(super) fn vertex(&self, inputs: &Inputs<'_>, registers: &mut Vec<f64>) {
        registers.clear();
        registers.resize(self.registers, 0.);
        self.execute(inputs, registers, None, &[Vec::new(), Vec::new()]);
    }
    fn execute(
        &self,
        inputs: &Inputs<'_>,
        r: &mut [f64],
        mut record: Option<&mut Vec<[f32; 4]>>,
        traces: &[Vec<[f32; 4]>; 2],
    ) {
        let mut derivative = 0;
        for (i, kind, input) in &self.external {
            r[*i] = match kind {
                Kind::Int => inputs.word(input, false) as i32 as f64,
                Kind::Uint => inputs.word(input, true) as f64,
                _ => inputs.read(input) as f64,
            };
        }
        let mut stack = [0; 32];
        let mut sp = 0;
        let mut pc = 0;
        for _ in 0..self.steps {
            let Some(&instruction) = self.code.get(pc) else {
                return;
            };
            pc += 1;
            match instruction {
                Op::Sequence => (),
                Op::Sample(op) => {
                    op.execute(
                        r,
                        inputs,
                        &self.samplers,
                        record.as_deref_mut(),
                        traces,
                        derivative,
                    );
                    derivative += usize::from(op.implicit());
                }
                Op::Literal(dst, n) => r[dst] = n,
                Op::Derivative(dst, src, axis) => {
                    let mut values = [0.; 4];
                    for (k, v) in values.iter_mut().enumerate().take(src.ty.width) {
                        *v = r[src.start + k] as f32;
                        let delta = |i: usize| traces[i].get(derivative).map_or(0., |x| x[k] - *v);
                        r[dst.start + k] = if axis == 2 {
                            delta(0).abs() + delta(1).abs()
                        } else {
                            delta(axis)
                        } as f64;
                    }
                    if let Some(trace) = record.as_mut() {
                        trace.push(values);
                    }
                    derivative += 1;
                }
                Op::Copy(dst, src, len) => r.copy_within(src..src + len, dst),
                Op::Reinterpret(dst, src) => {
                    for i in 0..src.ty.width {
                        let value = r[src.start + i];
                        r[dst.start + i] = match dst.ty.kind {
                            Kind::Int => f64::from((value as f32).to_bits() as i32),
                            Kind::Uint => f64::from((value as f32).to_bits()),
                            _ => f64::from(f32::from_bits(value as i64 as u32)),
                        };
                    }
                }
                Op::Pack(format, dst, src) => {
                    let lo = u32::from(format.pack(r[src]));
                    let hi = u32::from(format.pack(r[src + 1]));
                    r[dst] = f64::from(lo | hi << 16);
                }
                Op::Unpack(format, dst, src) => {
                    let word = r[src] as u32;
                    r[dst] = format.unpack(word as u16);
                    r[dst + 1] = format.unpack((word >> 16) as u16);
                }
                Op::FloatToInteger(dst, src, kind) => {
                    r[dst] = float_to_integer(r[src], kind);
                }
                Op::Cast(dst, src, kind) => r[dst] = cast(r[src], kind),
                Op::Geometry(op, dst, x, y, z) => {
                    let a = if matches!(op, Geometry::FaceForward) {
                        z
                    } else {
                        x
                    };
                    let dot: f64 = (0..x.ty.width)
                        .map(|k| r[a.start + k] * r[y.start + k])
                        .sum();
                    for i in 0..dst.ty.width {
                        let left = r[x.start + i];
                        let right = r[y.start + i];
                        r[dst.start + i] = match op {
                            Geometry::Dot => dot,
                            Geometry::Normalize => left / dot.sqrt(),
                            Geometry::FaceForward => {
                                if dot < 0. {
                                    left
                                } else {
                                    -left
                                }
                            }
                            Geometry::Reflect => left - 2. * dot * right,
                            Geometry::Refract => {
                                let eta = r[z.start];
                                let k = 1. - eta * eta * (1. - dot * dot);
                                if k < 0. {
                                    0.
                                } else {
                                    eta * left - (eta * dot + k.sqrt()) * right
                                }
                            }
                            Geometry::Cross => {
                                let j = (i + 1) % 3;
                                let k = (i + 2) % 3;
                                r[x.start + j] * r[y.start + k] - r[x.start + k] * r[y.start + j]
                            }
                        };
                    }
                }
                Op::Select(dst, test, yes, no) => {
                    r[dst] = r[if r[test] != 0. { yes } else { no }];
                }
                Op::MatrixMath(dst, op, base) => {
                    r[dst] = f64::from(op.apply(|k| r[base + k] as f32));
                }
                Op::Math(dst, op, src) => r[dst] = op.apply(|k| r[src[k]] as f32) as f64,
                Op::Unary(dst, op, src) => {
                    r[dst] = match op {
                        "!" => f64::from(r[src] == 0.),
                        "-" => -r[src],

                        "abs" => r[src].abs(),
                        "trunc" => r[src].trunc(),
                        "sqrt" => r[src].sqrt(),
                        _ => unreachable!(),
                    }
                }
                Op::Integer(dst, op, x, y, kind) => {
                    r[dst] = integer(op, r[x], r[y], kind);
                }
                Op::Binary(dst, op, x, y) => {
                    let (a, b) = (r[x], r[y]);
                    r[dst] = match op {
                        "min" => a.min(b),
                        "max" => a.max(b),
                        "+" => a + b,
                        "-" => a - b,
                        "*" => a * b,
                        "/" => a / b,
                        "==" => f64::from(a == b),
                        "!=" => f64::from(a != b),
                        "<" => f64::from(a < b),
                        ">" => f64::from(a > b),
                        "<=" => f64::from(a <= b),
                        ">=" => f64::from(a >= b),
                        _ => unreachable!(),
                    }
                }
                Op::Product {
                    dst,
                    left,
                    right,
                    rows,
                    cols,
                    shared,
                } => {
                    for col in 0..cols {
                        for row in 0..rows {
                            r[dst + col * rows + row] = (0..shared)
                                .map(|i| {
                                    r[left.start + i * rows + row]
                                        * r[right.start + col * shared + i]
                                })
                                .sum();
                        }
                    }
                }
                Op::Subscript {
                    dst,
                    outer,
                    inner,
                    count,
                    stride,
                } => {
                    let index = r[inner];
                    r[dst] = if (0. ..count as f64).contains(&index) {
                        outer.map_or(0., |i| r[i]) + index * stride as f64
                    } else {
                        // Adding field offsets must never turn an invalid address
                        // back into a valid location.
                        f64::NAN
                    };
                }
                Op::Store { base, offset, part } => {
                    let n = part.ty.len();
                    let at = r[offset];
                    if at >= 0. && at + n as f64 <= base.ty.len() as f64 {
                        r.copy_within(part.start..part.start + n, base.start + at as usize);
                    }
                }
                Op::BlockLoad { first, index, part } => {
                    let width = part.ty.len();
                    let offset = if let Some((reg, count)) = index {
                        let i = r[reg];
                        if !(0. ..count as f64).contains(&i) {
                            r[part.start..part.start + width].fill(0.);
                            continue;
                        }
                        i as usize * width
                    } else {
                        0
                    };
                    let start = first + offset;
                    for (k, &word) in self.block_offsets[start..start + width].iter().enumerate() {
                        let raw = inputs.blocks[word / 4][word % 4];
                        r[part.start + k] = match part.ty.kind {
                            Kind::Int => raw.to_bits() as i32 as f64,
                            Kind::Uint => raw.to_bits() as f64,
                            Kind::Bool => f64::from(raw.to_bits() != 0),
                            _ => raw as f64,
                        };
                    }
                }
                Op::Index { base, index, part } => {
                    let n = part.ty.len();
                    let i = r[index];
                    if (0. ..(base.ty.len() / n) as f64).contains(&i) {
                        let pos = base.start + i as usize * n;
                        r.copy_within(pos..pos + n, part.start);
                    } else {
                        r[part.start..part.start + n].fill(0.);
                    }
                }
                Op::Branch(test, flag, dest) => {
                    if (r[test] != 0.) == flag {
                        pc = dest
                    }
                }
                Op::Jump(dest) => pc = dest,
                Op::Call(dest) => {
                    stack[sp] = pc;
                    sp += 1;
                    pc = dest
                }
                Op::Return => {
                    if sp == 0 {
                        return;
                    }
                    sp -= 1;
                    pc = stack[sp]
                }
            }
        }
        // Discard all outputs if the instruction budget was exhausted.
        r.fill(0.);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    In,
    Out,
    InOut,
}
#[derive(Clone)]
struct Function {
    vertex_reads: Vec<usize>,
    entry: usize,
    params: Vec<(Value, Mode)>,
    result: Value,
}
fn float_to_integer(value: f64, kind: Kind) -> f64 {
    if kind == Kind::Int {
        value as i32 as f64
    } else {
        value as u32 as f64
    }
}

fn cast(value: f64, kind: Kind) -> f64 {
    match kind {
        Kind::Float => value as f32 as f64,
        Kind::Bool => f64::from(value != 0.),
        Kind::Int => value.trunc().rem_euclid(4294967296.) as u32 as i32 as f64,
        _ => value.trunc().rem_euclid(4294967296.),
    }
}

fn integer(op: &str, x: f64, y: f64, kind: Kind) -> f64 {
    let a = x as i64 as u32;
    let b = y as i64 as u32;
    let signed = kind == Kind::Int;
    let bits = match op {
        "&" => a & b,
        "|" => a | b,
        "^" => a ^ b,
        "<<" => a.wrapping_shl(b),
        ">>" if signed => (a as i32).wrapping_shr(b) as u32,
        ">>" => a.wrapping_shr(b),
        "+" => a.wrapping_add(b),
        "-" => a.wrapping_sub(b),
        "*" => a.wrapping_mul(b),
        "%" | "/" if b == 0 => 0,
        "%" if signed => (a as i32).wrapping_rem(b as i32) as u32,
        "%" => a % b,
        "/" if signed => (a as i32).wrapping_div(b as i32) as u32,
        "/" => a / b,
        _ => unreachable!(),
    };
    if signed {
        bits as i32 as f64
    } else {
        bits as f64
    }
}

#[derive(Default)]
struct Compiler<'a> {
    // Resolve reads by global symbol slot so local names cannot activate inputs.
    vertex_symbols: HashSet<usize>,
    vertex_reads: HashSet<usize>,
    t: Tokens<'a>,
    next: usize,
    scope: usize,
    type_scope: usize,
    symbols: Vec<(&'a str, Value, bool)>,
    functions: HashMap<&'a str, Vec<Function>>,
    code: Vec<Op>,
    breaks: Vec<Vec<usize>>,
    continues: Vec<Vec<usize>>,
    loop_indices: Vec<usize>,
    fragment: bool,
    uniforms: &'a [super::Uniform],
    samplers: Vec<(usize, usize)>,
    discard: Option<usize>,
    es3: bool,
    records: Records,
    extents: HashMap<String, usize>,
    float_constants: HashMap<String, f32>,
    local_extents: HashMap<usize, usize>,
    constants: HashMap<usize, f64>,
    // Symbol index to the first component in the std140 address table.
    block_sources: HashMap<usize, usize>,
    fragment_arrays: Vec<usize>,
    sampler_symbols: std::collections::HashSet<usize>,
    function_samplers: HashMap<usize, Vec<sampling::SamplerUse>>,
    instance_arrays: HashMap<String, usize>,
    block_offsets: Vec<usize>,
    register_limit: usize,
    high_water: usize,
    return_value: Option<Value>,
    returned: bool,
}
impl<'a> Compiler<'a> {
    fn alloc(&mut self, ty: Ty) -> Result<Value> {
        let start = self.next;
        self.next += ty.len();
        self.high_water = self.high_water.max(self.next);
        if self.next > self.register_limit {
            return Err("Shader register limit");
        }
        Ok(Value { start, ty })
    }
    fn declare(&mut self, name: &'a str, ty: Ty) -> Result<Value> {
        if !language_identifier(name, self.es3)
            || ty == VOID
            || self.symbols[self.scope..].iter().any(|s| s.0 == name)
            || self.return_value.is_none() && self.functions.contains_key(name)
        {
            return Err("Invalid variable name");
        }
        let v = self.alloc(ty)?;
        self.symbols.push((name, v, true));
        Ok(v)
    }
    fn copy(&mut self, dst: Value, src: Value) -> Result<()> {
        if dst.ty != src.ty {
            return Err("Assignment type mismatch");
        }
        self.code.push(Op::Copy(dst.start, src.start, src.ty.len()));
        Ok(())
    }
    fn patch(&mut self, at: usize) {
        let end = self.code.len();
        match &mut self.code[at] {
            Op::Branch(_, _, dest) | Op::Jump(dest) => *dest = end,
            _ => unreachable!(),
        }
    }
    fn jump(&mut self, op: Op) -> usize {
        let at = self.code.len();
        self.code.push(op);
        at
    }
    fn condition(&mut self) -> Result<usize> {
        let v = self.expr(0, 0)?.value;
        if v.ty != BOOL {
            return Err("Expected boolean condition");
        }
        Ok(v.start)
    }
    fn take_inferred_extent(t: &mut Tokens<'_>) -> Result<bool> {
        let mut probe = Tokens(t.0);
        if probe.next()? == "[" && probe.next()? == "]" {
            *t = probe;
            return Ok(true);
        }
        Ok(false)
    }
    fn inferred_array(&mut self, ty: Ty, name: &'a str) -> Result<()> {
        self.t.expect("=")?;
        let mark = self.next;
        let value = self.expr(1, 0)?.value;
        if value.ty.count.is_none() || ty.count.is_some() || self.records.opaque(ty) {
            return Err("Expected array initializer");
        }
        // Move the result into the space just used by its temporaries.
        self.next = mark;
        let dst = self.declare(
            name,
            Ty {
                count: value.ty.count,
                ..ty
            },
        )?;
        self.copy(dst, value)
    }
    fn declaration(&mut self, ty: Ty, name: &'a str) -> Result<()> {
        if self.return_value.is_none() && self.records.block_names.contains(name) {
            return Err("Global variable conflicts with a uniform block");
        }
        if self.records.opaque(ty) {
            return Err("Sampler variables must be uniforms or parameters");
        }
        if self.es3 && Self::take_inferred_extent(&mut self.t)? {
            return self.inferred_array(ty, name);
        }
        let ty = self.array_extent(ty)?;
        self.initialize(ty, name)
    }
    fn array_extent(&mut self, ty: Ty) -> Result<Ty> {
        Ok(if self.t.peek()? == "[" {
            let n = self.constant_extent(0)?;
            if ty == VOID || ty.count.is_some() || !(1..=64).contains(&n) {
                return Err("Invalid array extent");
            }
            Ty {
                count: Some(n),
                ..ty
            }
        } else {
            ty
        })
    }
    fn constant_extent(&mut self, depth: usize) -> Result<usize> {
        let n = self.constant_index(depth)?;
        if n == 0 {
            return Err("Invalid array extent");
        }
        Ok(n)
    }
    fn constant_index(&mut self, depth: usize) -> Result<usize> {
        self.t.expect("[")?;
        let mark = self.code.len();
        let first = self.next;
        let size = self.expr(0, depth)?.value;
        if size.ty != INT && !(self.es3 && size.ty == scalar(Kind::Uint)) {
            return Err("Invalid array size type");
        }
        let mut known = self.constants.clone();
        sampling::fold_constants(&self.code[mark..], first, &mut known)?;
        let n = *known.get(&size.start).ok_or("Expected integer constant")?;
        self.code.truncate(mark);
        self.next = first;
        self.t.expect("]")?;
        if !(0. ..=u32::MAX as f64).contains(&n) {
            return Err("Invalid constant index");
        }
        Ok(n as usize)
    }
    fn initialize(&mut self, ty: Ty, name: &'a str) -> Result<()> {
        let dest = self.declare(name, ty)?;
        if self.t.peek()? == "=" {
            let mark = self.next;
            self.t.next()?;
            // The new name enters scope only after its initializer, so
            // the initializer can still refer to the enclosing declaration.
            let symbol = self.symbols.pop().unwrap();
            let value = self.expr(1, 0)?.value;
            self.symbols.push(symbol);
            self.copy(dest, value)?;
            self.next = mark;
        } else {
            for i in 0..ty.len() {
                self.code.push(Op::Literal(dest.start + i, 0.))
            }
        }
        Ok(())
    }
    fn finish_constant(&mut self, mark: usize, first: usize) -> Result<()> {
        if self.code[mark..]
            .iter()
            .any(|op| matches!(op, Op::Call(_) | Op::Sequence))
        {
            return Err("Nonconstant initializer");
        }
        let (_, dest, writable) = self.symbols.last_mut().unwrap();
        *writable = false;
        let ops = &self.code[mark..];
        if ops.iter().any(|op| match op {
            Op::Copy(_, src, _) => *src < first && !self.constants.contains_key(src),
            Op::Sample(_) | Op::Derivative(..) => true,
            _ => false,
        }) {
            return Err("Expected constant initializer");
        }
        let mut known = self.constants.clone();
        let folded = sampling::fold_constants(ops, first, &mut known).is_ok();
        for i in dest.start..dest.start + dest.ty.len() {
            self.constants.insert(
                i,
                if folded {
                    known.get(&i).copied().unwrap_or(f64::NAN)
                } else {
                    f64::NAN
                },
            );
        }

        Ok(())
    }
    fn loop_condition(&mut self) -> Result<usize> {
        let mut probe = Tokens(self.t.0);
        let constant = self.es3 && probe.peek()? == "const";
        if constant {
            probe.next()?;
        }
        if !self.es3 || probe.next()? != "bool" || !identifier(probe.peek()?) {
            return self.condition();
        }
        self.t = probe;
        let name = self.t.next()?;
        if self.t.peek()? != "=" {
            return Err("Missing loop condition initializer");
        }
        let mark = self.code.len();
        let first = self.next;
        self.initialize(BOOL, name)?;
        if constant {
            self.finish_constant(mark, first)?;
        }
        Ok(self.symbols.last().unwrap().1.start)
    }
    fn branch_body(&mut self, depth: usize) -> Result<()> {
        let base = self.symbols.len();
        let scope = self.records.len();
        let enclosing = std::mem::replace(&mut self.type_scope, scope);
        let parent = std::mem::replace(&mut self.scope, base);
        self.statement(depth + 1)?;
        self.symbols.truncate(base);
        self.records.leave(scope);
        self.scope = parent;
        self.type_scope = enclosing;
        Ok(())
    }
    fn statement(&mut self, depth: usize) -> Result<()> {
        if depth > 32 || self.code.len() > 8192 {
            return Err("Shader block limit");
        }
        if self.t.peek()? == "precision" {
            self.t.next()?;
            super::precision_level(self.t.next()?).ok_or("Expected precision")?;
            let ty = self.t.next()?;
            if !matches!(ty, "float" | "int") && super::sampler_type(ty, self.es3).is_none() {
                return Err("Invalid precision type");
            }
            return self.t.expect(";");
        }
        let constant = self.t.peek()? == "const";
        if constant {
            self.t.next()?;
        }
        if matches!(self.t.peek()?, "mediump" | "highp" | "lowp") {
            self.t.next()?;
            if Ty::named(self.t.peek()?).is_err() {
                return Err("Expected type after precision");
            }
        }
        let inline = self.t.peek()? == "struct";
        let token = if inline {
            let name = self.local_record()?;
            if self.t.peek()? == ";" {
                self.t.next()?;
                return Ok(());
            }
            name
        } else {
            self.t.peek()?
        };
        let base = self.symbols.len();
        if constant && self.records.named(token).is_err() {
            return Err("Expected constant type");
        }
        match token {
            "{" => {
                let scope = self.records.len();
                let enclosing = std::mem::replace(&mut self.type_scope, scope);
                let parent = std::mem::replace(&mut self.scope, base);
                self.t.next()?;
                while self.t.peek()? != "}" {
                    self.statement(depth + 1)?;
                }
                self.t.next()?;
                self.symbols.truncate(base);
                self.records.leave(scope);
                self.type_scope = enclosing;
                self.scope = parent;
            }
            "if" => {
                self.t.next()?;
                self.t.expect("(")?;
                let mark = self.next;
                let test = self.condition()?;
                self.t.expect(")")?;
                let no = self.jump(Op::Branch(test, false, 0));
                self.next = mark;
                self.branch_body(depth)?;
                if self.t.peek()? == "else" {
                    self.t.next()?;
                    let end = self.jump(Op::Jump(0));
                    self.patch(no);
                    self.branch_body(depth)?;
                    self.patch(end);
                } else {
                    self.patch(no)
                }
            }
            "switch" => {
                self.t.next()?;
                self.t.expect("(")?;
                let selector = self.expr(0, 0)?.value;
                if !self.es3 || !(selector.ty == INT || selector.ty == scalar(Kind::Uint)) {
                    return Err("Expected integer selector");
                }
                self.t.expect(")")?;
                self.t.expect("{")?;
                // All labels share one block. A declaration may shadow an
                // outer name, but cannot redeclare one from another case.
                let scope = self.records.len();
                let enclosing = std::mem::replace(&mut self.type_scope, scope);
                let parent = std::mem::replace(&mut self.scope, base);
                self.breaks.push(Vec::new());
                let dispatch = self.jump(Op::Jump(0));
                let mut labels = Vec::new();
                let mut fallback = None;
                let mut pending_label = false;
                while self.t.peek()? != "}" {
                    let token = self.t.peek()?;
                    pending_label = matches!(token, "case" | "default");
                    if !pending_label && labels.is_empty() && fallback.is_none() {
                        return Err("Statement before first switch label");
                    }
                    match token {
                        "case" => {
                            self.t.next()?;
                            let mark = self.code.len();
                            let first = self.next;
                            let label = self.expr(1, depth + 1)?.value;
                            if label.ty != selector.ty {
                                return Err("Case type does not match selector");
                            }
                            let mut known = self.constants.clone();
                            sampling::fold_constants(&self.code[mark..], first, &mut known)?;
                            let n = known
                                .get(&label.start)
                                .copied()
                                .filter(|n| n.is_finite())
                                .ok_or("Expected constant case")?
                                as i64;
                            self.next = first;
                            self.code.truncate(mark);
                            if labels.iter().any(|&(value, _)| value == n) {
                                return Err("Duplicate case");
                            }
                            self.t.expect(":")?;
                            labels.push((n, self.code.len()));
                        }
                        "default" => {
                            self.t.next()?;
                            self.t.expect(":")?;
                            if fallback.replace(self.code.len()).is_some() {
                                return Err("Duplicate default");
                            }
                        }
                        _ => self.statement(depth + 1)?,
                    }
                }
                if pending_label {
                    return Err("Missing statement after switch label");
                }
                self.t.next()?;
                let end = self.jump(Op::Jump(0));
                self.patch(dispatch);
                let key = self.alloc(selector.ty)?;
                let test = self.alloc(BOOL)?;
                for (n, target) in labels {
                    self.code.push(Op::Literal(key.start, n as f64));
                    self.code
                        .push(Op::Binary(test.start, "==", selector.start, key.start));
                    self.code.push(Op::Branch(test.start, true, target));
                }
                if let Some(target) = fallback {
                    self.code.push(Op::Jump(target));
                }
                for at in self.breaks.pop().unwrap() {
                    self.patch(at);
                }
                self.patch(end);
                self.symbols.truncate(base);
                self.records.leave(scope);
                self.type_scope = enclosing;
                self.scope = parent;
            }
            "while" | "for" | "do" => {
                self.t.next()?;
                let parent = std::mem::replace(&mut self.scope, base);
                let scope = self.records.len();
                let enclosing = std::mem::replace(&mut self.type_scope, scope);
                self.breaks.push(Vec::new());
                self.continues.push(Vec::new());
                if token == "do" {
                    let head = self.code.len();
                    // A bare declaration has the same scope as a braced body.
                    self.branch_body(depth)?;
                    // Continue in a do-loop evaluates the trailing condition.
                    for at in self.continues.pop().unwrap() {
                        self.patch(at);
                    }
                    self.t.expect("while")?;
                    self.t.expect("(")?;
                    let test = self.condition()?;
                    self.t.expect(")")?;
                    self.t.expect(";")?;
                    self.code.push(Op::Branch(test, true, head));
                } else {
                    self.t.expect("(")?;
                    if !self.es3 {
                        let mut constants = self.extents.clone();
                        for &(name, v, _) in &self.symbols {
                            if let Some(&n) = self.local_extents.get(&v.start) {
                                constants.insert(name.to_owned(), n);
                            } else {
                                constants.remove(name);
                            }
                        }
                        legacy_loop(Tokens(self.t.0), &constants, &self.float_constants)?;
                    }
                    if token == "for" {
                        // Only an expression statement or declaration can initialize a loop.
                        if matches!(
                            self.t.peek()?,
                            "{" | "if"
                                | "switch"
                                | "while"
                                | "for"
                                | "do"
                                | "discard"
                                | "return"
                                | "continue"
                                | "break"
                        ) {
                            return Err("Invalid for initializer");
                        }
                        self.statement(depth + 1)?;
                    }
                    let head = self.code.len();
                    if self.t.peek()? != ";" {
                        let test = self.loop_condition()?;
                        let end = self.jump(Op::Branch(test, false, 0));
                        self.breaks.last_mut().unwrap().push(end);
                    }
                    let mut step = head;
                    if token == "for" {
                        self.t.expect(";")?;
                        let body = self.jump(Op::Jump(0));
                        step = self.code.len();
                        if self.t.peek()? != ")" {
                            self.expr(0, 0)?;
                        }
                        self.code.push(Op::Jump(head));
                        self.patch(body);
                    }
                    self.t.expect(")")?;
                    if !self.es3 {
                        let index = self.symbols.get_mut(base).ok_or("Missing loop index")?;
                        index.2 = false;
                        self.loop_indices.push(index.1.start);
                    }
                    // The loop index and declarations in the immediate
                    // body share a scope. Nested blocks introduce their own.
                    if self.t.peek()? == "{" {
                        self.t.next()?;
                        while self.t.peek()? != "}" {
                            self.statement(depth + 1)?;
                        }
                        self.t.next()?;
                    } else {
                        self.statement(depth + 1)?;
                    }
                    if !self.es3 {
                        self.loop_indices.pop();
                    }
                    for at in self.continues.pop().unwrap() {
                        self.code[at] = Op::Jump(step);
                    }
                    self.code.push(Op::Jump(step));
                }
                for at in self.breaks.pop().unwrap() {
                    self.patch(at)
                }
                self.symbols.truncate(base);
                self.records.leave(scope);
                self.type_scope = enclosing;
                self.scope = parent;
            }
            "discard" => {
                let slot = self.discard.ok_or("Discard outside fragment shader")?;
                self.t.next()?;
                self.t.expect(";")?;
                self.code.push(Op::Literal(slot, 1.));
                // Terminate the entire invocation, even inside a helper.
                self.code.push(Op::Jump(usize::MAX));
            }
            "return" => {
                self.t.next()?;
                let result = self.return_value.ok_or("Unexpected return")?;
                if result.ty != VOID {
                    let value = self.expr(0, 0)?.value;
                    self.copy(result, value)?;
                }
                self.t.expect(";")?;
                self.returned = true;
                self.code.push(Op::Return);
            }
            "continue" => {
                self.t.next()?;
                self.t.expect(";")?;
                let at = self.jump(Op::Jump(0));
                self.continues
                    .last_mut()
                    .ok_or("Continue outside loop")?
                    .push(at);
            }
            "break" => {
                self.t.next()?;
                self.t.expect(";")?;
                let at = self.jump(Op::Jump(0));
                self.breaks.last_mut().ok_or("Break outside loop")?.push(at);
            }
            ";" => {
                self.t.next()?;
            }
            _ if inline
                || (token != "void" && self.records.named(token).is_ok()) && {
                    let mut probe = Tokens(self.t.0);
                    probe.next()?;
                    identifier(probe.peek()?)
                        || matches!(probe.peek()?, ";" | ",")
                        || self.es3 && probe.peek()? == "[" && {
                            let mut nesting = 0;
                            loop {
                                match probe.next()? {
                                    "[" => nesting += 1,
                                    "]" if nesting == 1 => break,
                                    "]" => nesting -= 1,
                                    "" => return Err("Missing array extent terminator"),
                                    _ => (),
                                }
                            }
                            identifier(probe.peek()?)
                        }
                } =>
            {
                if !inline {
                    self.t.next()?;
                }
                let inferred = self.es3 && Self::take_inferred_extent(&mut self.t)?;
                let ty = self.array_extent(self.records.named(token)?)?;
                match self.t.peek()? {
                    ";" => {
                        self.t.next()?;
                        return Ok(());
                    }
                    "," => {
                        self.t.next()?;
                    }
                    _ => (),
                }
                loop {
                    let name = self.t.next()?;
                    if constant && !matches!(self.t.peek()?, "=" | "[") {
                        return Err("Missing constant initializer");
                    }
                    let mark = self.code.len();
                    let first = self.next;
                    let mut init = Tokens(self.t.0);
                    if constant && init.peek()? == "[" {
                        let mut nesting = 0;
                        loop {
                            match init.next()? {
                                "[" => nesting += 1,
                                "]" if nesting == 1 => break,
                                "]" => nesting -= 1,
                                "" => return Err("Incomplete constant declaration"),
                                _ => (),
                            }
                        }
                        if init.peek()? != "=" {
                            return Err("Missing constant initializer");
                        }
                    }
                    if inferred {
                        self.inferred_array(ty, name)?;
                    } else {
                        self.declaration(ty, name)?;
                    }
                    if constant && token == "int" && init.next()? == "=" {
                        if let Ok(n) = init.next()?.parse::<usize>() {
                            if matches!(init.peek()?, ";" | ",") {
                                self.local_extents
                                    .insert(self.symbols.last().unwrap().1.start, n);
                            }
                        }
                    }
                    if constant {
                        self.finish_constant(mark, first)?;
                    }
                    if self.t.peek()? != "," {
                        break;
                    }
                    self.t.next()?;
                }
                self.t.expect(";")?;
            }
            _ => {
                // Reuse temporaries within this function. Its full high-water
                // mark is reserved before allocating any caller registers.
                let mark = self.next;
                self.expr(0, 0)?;
                self.t.expect(";")?;
                self.next = mark;
            }
        }
        Ok(())
    }

    fn invalid_function_name(&self, name: &str) -> bool {
        !language_identifier(name, self.es3)
            || self.records.block_names.contains(name)
            || self.records.named(name).is_ok_and(|ty| ty.record.is_some())
            || self.symbols.iter().any(|s| s.0 == name)
            || self.es3
                && (super::math::Op::named(name, true).is_some()
                    || super::textures::builtin(name)
                    || Packing::builtin(name).is_some())
    }
    fn function(&mut self, name: &'a str, ty: Ty) -> Result<()> {
        if self.invalid_function_name(name)
            || self.functions.values().map(Vec::len).sum::<usize>() >= 32
        {
            return Err("Invalid function definition");
        }
        let skip = self.jump(Op::Jump(0));
        let entry = self.code.len();
        let enclosing_reads = std::mem::take(&mut self.vertex_reads);
        let base = self.symbols.len();
        let parent = std::mem::replace(&mut self.scope, base);
        let mut params = Vec::new();
        self.t.expect("(")?;
        if self.t.peek()? == "void" {
            self.t.next()?;
        } else {
            while self.t.peek()? != ")" {
                if !params.is_empty() {
                    self.t.expect(",")?;
                }
                let (id, pt, mode, constant) = self.parameter()?;
                let v = if id.is_empty() {
                    self.alloc(pt)?
                } else {
                    self.declare(id, pt)?
                };
                if (constant || self.records.opaque(pt)) && !id.is_empty() {
                    self.symbols.last_mut().unwrap().2 = false;
                }
                params.push((v, mode));
            }
        }
        self.t.expect(")")?;
        self.t.expect("{")?;
        let result = self.alloc(ty)?;
        self.type_scope = self.records.len();
        self.return_value = Some(result);
        self.returned = false;
        while self.t.peek()? != "}" {
            self.statement(0)?;
        }
        if ty != VOID && !self.returned {
            return Err("Missing return value");
        }
        self.function_samplers
            .insert(entry, self.sampler_uses(entry)?);
        self.records.leave(self.type_scope);
        self.type_scope = 0;
        self.return_value = None;
        self.next = self.high_water;
        self.t.expect("}")?;
        self.code.push(Op::Return);
        self.patch(skip);
        self.symbols.truncate(base);
        self.scope = parent;
        let overloads = self.functions.entry(name).or_default();
        if overloads.iter().any(|f| {
            f.params
                .iter()
                .map(|p| p.0.ty)
                .eq(params.iter().map(|p| p.0.ty))
        }) {
            return Err("Duplicate function definition");
        }
        overloads.push(Function {
            vertex_reads: std::mem::replace(&mut self.vertex_reads, enclosing_reads)
                .into_iter()
                .collect(),
            entry,
            params,
            result,
        });
        Ok(())
    }
}

// GLSL ES 1.00 Appendix A requires a constant loop bound and step.
// Keep the counter read-only in the body, including for out arguments.
fn legacy_loop(
    mut t: Tokens<'_>,
    constants: &HashMap<String, usize>,
    floats: &HashMap<String, f32>,
) -> Result<()> {
    if matches!(t.peek()?, "lowp" | "mediump" | "highp") {
        t.next()?;
    }
    if t.peek()? == "float" {
        t.next()?;
        let name = t.next()?;
        let number = |t: &mut Tokens<'_>| {
            let negative = matches!(t.peek()?, "+" | "-") && t.next()? == "-";
            let token = t.next()?;
            token
                .parse::<f32>()
                .ok()
                .or_else(|| floats.get(token).copied())
                .filter(|n| n.is_finite())
                .map(|n| if negative { -n } else { n })
                .ok_or("Expected float loop constant")
        };
        t.expect("=")?;
        let start = number(&mut t)?;
        t.expect(";")?;
        t.expect(name)?;
        let cmp = t.next()?;
        if !matches!(cmp, "<" | ">" | "!") {
            return Err("Invalid float comparison");
        }
        let equal = t.peek()? == "=";
        if equal || cmp == "!" {
            t.expect("=")?;
        }
        let end = number(&mut t)?;
        t.expect(";")?;
        let prefix = t.peek()? != name;
        if !prefix {
            t.next()?;
        }
        let op = t.next()?;
        let step = match op {
            "+" => 1.0,
            "-" => -1.0,
            _ => return Err("Invalid float increment"),
        };
        let step = if !prefix && t.peek()? == "=" {
            t.next()?;
            step * number(&mut t)?
        } else {
            t.expect(op)?;
            if prefix {
                t.expect(name)?;
            }
            step
        };
        t.expect(")")?;
        let mut index = start;
        for _ in 0..=1024 {
            if !(match cmp {
                "<" => index < end || equal && index == end,
                ">" => index > end || equal && index == end,
                _ => index != end,
            }) {
                return Ok(());
            }
            index += step;
        }
        return Err("Float loop exceeds limit");
    }
    let term = |t: &mut Tokens<'_>| {
        let negative = matches!(t.peek()?, "+" | "-") && t.next()? == "-";
        let token = t.next()?;
        token
            .parse::<i64>()
            .ok()
            .or_else(|| constants.get(token).and_then(|n| i64::try_from(*n).ok()))
            .and_then(|n| if negative { n.checked_neg() } else { Some(n) })
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("Expected integer loop constant")
    };
    let number = |t: &mut Tokens<'_>| -> Result<i32> {
        let mut n = term(t)?;
        while matches!(t.peek()?, "+" | "-") {
            let add = t.next()? == "+";
            let rhs = term(t)?;
            n = if add {
                n.checked_add(rhs)
            } else {
                n.checked_sub(rhs)
            }
            .ok_or("Loop bound overflow")?;
        }
        Ok(n)
    };
    t.expect("int")?;
    let name = t.next()?;
    t.expect("=")?;
    let start = number(&mut t)?;
    t.expect(";")?;
    t.expect(name)?;
    let sign = match t.next()? {
        "<" => 1i64,
        ">" => -1,
        _ => return Err("Expected loop comparison"),
    };
    let inclusive = t.peek()? == "=";
    if inclusive {
        t.next()?;
    }
    let end = number(&mut t)?;
    t.expect(";")?;
    let prefix = t.peek()? != name;
    if !prefix {
        t.expect(name)?;
    }
    let op = if sign > 0 { "+" } else { "-" };
    t.expect(op)?;
    let step = if t.peek()? == op {
        t.next()?;
        if prefix {
            t.expect(name)?;
        }
        1
    } else {
        if prefix {
            return Err("Missing loop index");
        }
        t.expect("=")?;
        number(&mut t)?
    };
    t.expect(")")?;
    let range = (i64::from(end) - i64::from(start)) * sign + i64::from(inclusive);
    if step <= 0 || range > 1024 * i64::from(step) {
        return Err("Invalid loop step or bound");
    }
    Ok(())
}

// GLSL ES 1.00 is also accepted in WebGL 2. Use ordered evaluation
// when a helper mutates local values inside a conditional.
pub(super) fn legacy_control(source: &str, constants: &HashMap<String, usize>) -> Result<bool> {
    let mut t = Tokens(source);
    t.next()?;
    let name = t.next()?;
    if t.peek()? != "(" {
        return Ok(matches!(t.peek()?, "=" | ";") && source.contains("void main"));
    }
    if prototypes::starts_with_prototype(Tokens(source))? {
        return Ok(true);
    }
    let mut chain = 0;
    let mut branches = 0;
    let mut inside_helper = name != "main";
    let mut returns = 0;
    let mut depth = 0usize;
    let mut previous = "";
    let mut params = Tokens(t.0);
    params.expect("(")?;
    let mut ordered = super::math::Op::named(name, false).is_some()
        || inside_helper && matches!(params.peek()?, ")" | "void");
    loop {
        let token = t.next()?;
        match token {
            "" => return Ok(ordered),
            "(" => {
                let mut probe = Tokens(t.0);
                if identifier(probe.next()?) && probe.next()? == "=" && probe.peek()? != "=" {
                    ordered = true;
                }
            }
            // A comma can separate assignments in an expression, including
            // the arms of a conditional. Preserve their side effects.
            "," => {
                let mut next = Tokens(t.0);
                if identifier(next.next()?) && next.peek()? == "=" {
                    next.next()?;
                    ordered |= next.peek()? != "=";
                }
            }
            ";" => chain = 0,
            "+" | "-" | "*" | "/" if t.peek()? != "=" => {
                chain += 1;
                ordered |= chain >= 24;
            }
            "main" => inside_helper = false,
            _ if depth == 0 && token == name && t.peek()? == "(" => ordered = true,
            _ if inside_helper && token.contains('.') && t.peek()? == "=" && {
                let mut p = Tokens(t.0);
                p.next()?;
                p.peek()? != "="
            } =>
            {
                ordered = true
            }
            _ if token.contains('.')
                && (token.matches('.').count() > 1
                    && token
                        .split('.')
                        .skip(1)
                        .all(|part| super::channels(4, part).is_ok())
                    || (token.starts_with(|c: char| c.is_ascii_alphabetic()) && {
                        let mut probe = Tokens(t.0);
                        matches!(probe.next()?, "+" | "-") && probe.peek()? == "="
                    })) =>
            {
                ordered = true
            }
            "+" | "-" | "*" | "/" if t.peek()? == "=" => ordered = true,
            "texture2DProj" => return Ok(false),
            _ if token.starts_with("gl_Position.") || token.starts_with("gl_FragColor.") => {
                ordered = true
            }
            "gl_Position" if t.peek()? != "=" => ordered = true,
            "struct" | "break" | "continue" => ordered = true,
            "for" => {
                let mut header = Tokens(t.0);
                header.expect("(")?;
                ordered |= header.peek()? == "int"
                    || legacy_loop(header, constants, &HashMap::new()).is_ok();
            }
            _ if !matches!(token, "void" | "uint" | "uvec2" | "uvec3" | "uvec4")
                && Ty::named(token).is_ok() =>
            {
                let mut next = Tokens(t.0);
                if matches!(previous, "{" | ";") && matches!(next.peek()?, ";" | ",")
                    || identifier(next.next()?)
                        && (matches!(next.peek()?, ";" | "[" | ",")
                            || token.starts_with("mat") && next.peek()? == "=")
                {
                    ordered = true;
                }
            }
            "{" => {
                ordered |= depth > 0 && matches!(previous, ";" | "{");
                depth += 1;
            }
            "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    returns = 0;
                }
            }
            "return" => {
                returns += 1;
                ordered |= depth != 1 || returns > 1;
            }
            "if" => {
                ordered |= source.contains("texture2D(") || source.contains("textureCube(");
                ordered |= source.contains("&&") || source.contains("||");
                branches += 1;
                ordered |= inside_helper || branches > 1;
            }
            "uint" | "uvec2" | "uvec3" | "uvec4" | "fwidth" if token == name => ordered = true,
            "switch" | "uint" | "uvec2" | "uvec3" | "uvec4" | "while" | "do" | "dFdx" | "dFdy"
            | "fwidth" | "gl_FragData" => return Ok(false),
            _ => (),
        }
        previous = token;
    }
}

// Leave straight-line shaders on the expression path. A mutable global,
// array result or control flow with runtime trip counts needs ordered code.
pub(super) fn needed(
    vars: &HashMap<String, Vec<Input>>,
    source: &str,
    records: &HashMap<String, super::Layout>,
) -> Result<bool> {
    if prototypes::starts_with_prototype(Tokens(source))? {
        return Ok(true);
    }
    let mut scan = Tokens(source);
    scan.next()?;
    let name = scan.next()?;
    if name == "[" || scan.peek()? != "(" {
        return Ok(true);
    }
    scan.next()?;
    if name != "main" {
        return Ok(true);
    }
    let mut previous = "";
    let mut terms = 0;
    let mut assignment = false;
    let mut grouping = Vec::new();
    let mut derivative = false;
    let mut branching = false;
    loop {
        let token = scan.next()?;
        if token.is_empty() {
            return Ok(derivative && branching);
        }
        // Assignment expressions yield their stored value. A comma in
        // grouping parentheses sequences expressions, while commas in a
        // constructor or function call just separate arguments.
        match token {
            "(" => grouping.push(matches!(
                previous,
                "=" | "(" | "," | "?" | ":" | "return" | "+" | "-" | "*" | "/" | "{" | ";"
            )),
            ")" => {
                grouping.pop();
            }
            "," if grouping.last() == Some(&true) => return Ok(true),
            ";" => assignment = false,
            "=" if !matches!(previous, "=" | "!" | "<" | ">") && scan.peek()? != "=" => {
                if assignment {
                    return Ok(true);
                }
                assignment = true;
            }
            "+" | "-" if previous == "=" && identifier(scan.peek()?) => return Ok(true),
            _ => (),
        }
        if matches!(token, "modf" | "abs" | "min" | "max" | "clamp" | "mix")
            || Packing::builtin(token).is_some()
            || matches!(token, "+" | "-") && scan.0.starts_with(token)
        {
            return Ok(true);
        }
        if matches!(token, "&" | "|" | "^") {
            if scan.peek()? != token {
                return Ok(true);
            }
            scan.next()?;
        }
        if matches!(token, "~" | "%") || matches!(token, "<" | ">") && scan.peek()? == token {
            return Ok(true);
        }
        // An uninitialized local or local array can have separate
        // component writes before its first full read.
        if token != "void" && scan.peek()? == "[" {
            let mut probe = Tokens(scan.0);
            probe.next()?;
            if Ty::named(token).is_ok() || probe.peek()? == "]" {
                return Ok(true);
            }
        }
        if records.contains_key(token) {
            let mut probe = Tokens(scan.0);
            if identifier(probe.next()?) && matches!(probe.peek()?, ";" | "=" | "[") {
                return Ok(true);
            }
        }
        if Ty::named(token).is_ok() && token != "void" {
            let mut probe = Tokens(scan.0);
            let name = probe.next()?;
            if identifier(name) && (matches!(probe.peek()?, ";" | "[") || vars.contains_key(name)) {
                return Ok(true);
            }
        }
        // The expression compiler can unroll a braced, constant-count
        // loop. Keep runtime bounds and single statements in ordered code.
        if token == "for" && super::preprocess::fixed_loop(&mut scan).is_err() {
            return Ok(true);
        }
        // Long arithmetic chains would exceed the expression tree's depth limit.
        if token == ";" {
            terms = 0;
        } else if matches!(token, "+" | "-" | "*" | "/") {
            terms += 1;
            if terms > 24 {
                return Ok(true);
            }
        }
        derivative |= matches!(token, "dFdx" | "dFdy" | "fwidth");
        // Branch-local declarations and side effects require lexical scope.
        if matches!(token, "const" | "if") {
            return Ok(true);
        }
        branching |= matches!(token, "if" | "for");
        if matches!(
            token,
            "switch" | "while" | "continue" | "break" | "struct" | "return"
        ) || previous == ")" && matches!(token, "[" | ".length")
        {
            return Ok(true);
        }
        previous = token;
    }
}

// Interface arrays use the same typed constant expressions as local
// arrays. Only the declaration's own resource limit constrains its size.
pub(super) fn interface_extent(
    tokens: &mut Tokens<'_>,
    kinds: &HashMap<String, Kind>,
    vars: &HashMap<String, Vec<Input>>,
) -> Result<usize> {
    let mut p = Compiler {
        t: Tokens(tokens.0),
        es3: true,
        register_limit: SLOTS,
        ..Default::default()
    };
    let mut scan = Tokens(tokens.0);
    let mut depth = 0;
    loop {
        let name = scan.next()?;
        match name {
            "[" => depth += 1,
            "]" => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            "" | ";" => return Err("Missing array extent terminator"),
            _ => (),
        }
        let Some(values) = vars.get(name) else {
            continue;
        };
        let kind = match kinds.get(name) {
            Some(kind) => *kind,
            None if name.starts_with("gl_") && matches!(values.as_slice(), [Input::Number(_)]) => {
                Kind::Int
            }
            None => continue,
        };
        if !(1..=4).contains(&values.len()) || p.symbols.iter().any(|s| s.0 == name) {
            continue;
        }
        let v = p.alloc(Ty {
            width: values.len(),
            ..scalar(kind)
        })?;
        p.symbols.push((name, v, false));
        for (i, input) in values.iter().enumerate() {
            p.constants
                .insert(v.start + i, input.constant().ok_or("Expected constant")?);
        }
    }
    let n = p.constant_extent(0)?;
    tokens.0 = scan.0;
    Ok(n)
}

pub(super) struct Interface {
    pub records: Records,
    pub extents: HashMap<String, usize>,
    pub constant_kinds: HashMap<String, Kind>,
    pub readonly_aggregates: HashMap<String, (String, Option<usize>)>,
    pub varying_records: HashMap<String, (String, usize)>,
    pub matrix_outputs: HashMap<String, (usize, usize, usize)>,
    pub block_arrays: HashMap<String, usize>,
    pub instance_arrays: HashMap<String, usize>,
    pub varying_arrays: HashMap<String, super::OutputLayout>,
}

// Consume only the first field. Further subscripts on that field may
// be dynamic even though the block instance must be a constant.
fn instance_field<'a>(tokens: &mut Tokens<'a>) -> Result<&'a str> {
    let rest = tokens.0.trim_start();
    let fields = tokens
        .next()?
        .strip_prefix('.')
        .ok_or("Expected uniform block field")?;
    if let Some((field, tail)) = fields.split_once('.') {
        tokens.0 = &rest[rest.len() - tokens.0.len() - tail.len() - 1..];
        Ok(field)
    } else {
        Ok(fields)
    }
}

fn indexed_member<T>(
    token: &str,
    probe: &mut Tokens<'_>,
    mut lookup: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    if probe.peek().ok()? != "[" {
        return None;
    }
    let mut path = token.to_owned();
    // Traverse arrays of structures until a leaf is reached. An array
    // leaf is itself a symbol, so its value subscript stays in the stream.
    loop {
        let index = probe.index().ok()?;
        let rest = probe.0.trim_start();
        let field = probe.next().ok()?.strip_prefix('.')?;
        path.push_str(&format!("[{index}].{field}"));
        if let Some(value) = lookup(&path) {
            return Some(value);
        }
        if let Some((base, suffix)) = path.rsplit_once('.').filter(|_| field.contains('.')) {
            if let Some(value) = lookup(base) {
                // Leave the final swizzle or array length for the postfix parser.
                probe.0 = &rest[rest.len() - probe.0.len() - suffix.len() - 1..];
                return Some(value);
            }
        }
    }
}

pub(super) fn indexed_array<T>(source: &str, arrays: &HashMap<String, T>) -> Result<bool> {
    let mut scan = Tokens(source);
    loop {
        let token = scan.next()?;
        if token.is_empty() {
            return Ok(false);
        }
        if scan.peek()? == "[" {
            let mut probe = Tokens(scan.0);
            if arrays.contains_key(token) && probe.index().is_err() {
                return Ok(true);
            }
            let mut probe = Tokens(scan.0);
            if indexed_member(token, &mut probe, |path| arrays.get(path)).is_some()
                && probe.peek()? == "["
                && probe.index().is_err()
            {
                return Ok(true);
            }
        }
    }
}

pub(super) struct Compiled {
    pub(super) vertex_reads: HashSet<String>,
    pub(super) values: HashMap<String, super::Expr>,
    pub(super) samplers: Vec<(usize, usize)>,
}
pub(super) fn compile(
    source: &str,
    es3: bool,
    Interface {
        records,
        extents,
        constant_kinds,
        readonly_aggregates,
        varying_records,
        matrix_outputs,
        block_arrays,
        instance_arrays,
        varying_arrays,
    }: Interface,
    vars: &HashMap<String, Vec<Input>>,
    uniforms: &[super::Uniform],
    integer: &[Option<bool>],
    outputs: &[(&str, Kind, usize)],
) -> Result<Compiled> {
    let mut p = Compiler {
        t: Tokens(source),
        es3,
        next: 0,
        records,
        instance_arrays,
        float_constants: vars
            .iter()
            .filter_map(|(name, values)| {
                if let [Input::Number(n)] = values.as_slice() {
                    if !extents.contains_key(name) && !name.starts_with("gl_") {
                        return Some((name.clone(), *n as f32));
                    }
                }
                None
            })
            .collect(),
        extents,
        uniforms,
        fragment: vars.contains_key("gl_FragCoord"),
        register_limit: SLOTS + super::COMBINED_COMPONENTS,
        ..Default::default()
    };
    let mut external = Vec::new();
    let mut referenced = std::collections::HashSet::new();
    let mut scan = Tokens(source);
    loop {
        let token = scan.next()?;
        if token.is_empty() {
            break;
        }
        referenced.insert(token);
        if let Some(&count) = p
            .instance_arrays
            .get(token)
            .filter(|_| scan.peek() == Ok("["))
        {
            // Local constants have no value during interface discovery.
            // Retain this field for every possible instance until lowering.
            let mut probe = Tokens(scan.0);
            skip_array_size(&mut probe)?;
            if let Ok(field) = instance_field(&mut probe) {
                for index in 0..count {
                    let path = format!("{token}[{index}].{field}");
                    if let Some(key) = vars
                        .get_key_value(&path)
                        .map(|(k, _)| k)
                        .or_else(|| block_arrays.get_key_value(&path).map(|(k, _)| k))
                        .or_else(|| readonly_aggregates.get_key_value(&path).map(|(k, _)| k))
                    {
                        referenced.insert(key.as_str());
                    }
                }
            }
        } else if let Some(key) = indexed_member(token, &mut Tokens(scan.0), |path| {
            vars.get_key_value(path)
                .map(|(k, _)| k)
                .or_else(|| block_arrays.get_key_value(path).map(|(k, _)| k))
        }) {
            referenced.insert(key.as_str());
        }
        if let Some((root, _)) = token.split_once('.') {
            referenced.insert(root);
        }
    }
    for records::Binding {
        ty,
        first,
        leaves: n,
    } in std::mem::take(&mut p.records.uniforms)
    {
        let name = uniforms[first].name.split(['[', '.']).next().unwrap();
        if !referenced.contains(name) {
            continue;
        }
        let v = p.alloc(ty)?;
        p.symbols.push((name, v, false));
        let mut start = v.start;
        for (k, u) in uniforms[first..first + n].iter().enumerate() {
            for i in 0..u.data.len() {
                external.push((start, u.kind, Input::Uniform(first + k, i)));
                start += 1;
            }
        }
        if start != v.start + ty.len() {
            return Err("Invalid uniform structure layout");
        }
    }
    for (slot, u) in uniforms.iter().enumerate() {
        if es3
            && u.kind == Kind::Sampler
            && !u.name.contains('.')
            && referenced.contains(u.name.as_str())
        {
            // A sampler passed as an argument carries the bound unit. Keep
            // its uniform location for draw-time texture validation.
            let v = p.alloc(Ty {
                sampler: Some(u.gl_type),
                count: u.array.then_some(u.count),
                ..scalar(Kind::Sampler)
            })?;
            p.sampler_symbols.insert(p.symbols.len());
            p.symbols.push((&u.name, v, false));
            for i in 0..u.count {
                external.push((v.start + i, u.kind, Input::Uniform(slot, i)));
            }
        }
        if u.array
            && !u.name.contains('.')
            && u.kind != Kind::Sampler
            && referenced.contains(u.name.as_str())
        {
            let v = p.alloc(Ty {
                width: u.width(),
                cols: u.cols,
                count: Some(u.count),
                ..scalar(u.kind)
            })?;
            p.symbols.push((&u.name, v, false));
            for i in 0..v.ty.len() {
                external.push((v.start + i, u.kind, Input::Uniform(slot, i)));
            }
        }
    }
    for (name, (element, count)) in &readonly_aggregates {
        if !referenced.contains(name.as_str()) {
            continue;
        }
        let ty = Ty {
            count: *count,
            ..p.records.named(element)?
        };
        let v = p.alloc(ty)?;
        p.symbols.push((name, v, false));
        p.records.load_inputs(name, v, vars, &mut external)?;
    }
    // Each array is a contiguous sequence of column vectors. Shader
    // registers omit padding, while interpolants use four lanes per slot.
    let mut destinations = Vec::new();
    for (name, (record, first)) in &varying_records {
        let ty = p.records.named(record)?;
        let v = p.alloc(ty)?;
        p.symbols.push((name, v, !p.fragment));
        let mut start = v.start;
        let mut slot = *first;
        for (_, field) in p.records.fields(ty).ok_or("Expected structure")? {
            let rows = field.width / field.cols;
            for _ in 0..field.cols {
                if p.fragment {
                    for row in 0..rows {
                        external.push((
                            start + row,
                            field.kind,
                            Input::Varying(slot * 4 + row, field.kind),
                        ));
                    }
                } else {
                    let key = outputs
                        .iter()
                        .filter(|(key, _, _)| !key.starts_with("gl_"))
                        .nth(slot)
                        .ok_or("Missing output field")?
                        .0;
                    destinations.push((
                        key,
                        Value {
                            start,
                            ty: Ty {
                                width: rows,
                                ..scalar(field.kind)
                            },
                        },
                    ));
                }
                start += rows;
                slot += 1;
            }
        }
    }
    // A matrix is a single writable variable inside the shader, with
    // one varying and one transform feedback expression per column.
    for (name, &(first, cols, rows)) in &matrix_outputs {
        if name.contains('[') {
            continue;
        }
        let value = p.alloc(Ty {
            width: cols * rows,
            cols,
            ..FLOAT
        })?;
        p.symbols.push((name, value, true));
        for col in 0..cols {
            let key = outputs
                .iter()
                .filter(|(key, _, _)| !key.starts_with("gl_"))
                .nth(first + col)
                .ok_or("Missing matrix output")?
                .0;
            destinations.push((
                key,
                Value {
                    start: value.start + col * rows,
                    ty: Ty {
                        width: rows,
                        ..FLOAT
                    },
                },
            ));
        }
    }
    for (name, layout) in &varying_arrays {
        let ty = Ty {
            count: Some(layout.count),
            width: layout.rows * layout.columns,
            cols: layout.columns,
            ..scalar(layout.kind)
        };
        let v = p.alloc(ty)?;
        p.symbols.push((name, v, !p.fragment));
        for col in 0..layout.columns * layout.count {
            let start = v.start + col * layout.rows;
            if p.fragment {
                for row in 0..layout.rows {
                    external.push((
                        start + row,
                        layout.kind,
                        Input::Varying((layout.first + col) * 4 + row, layout.kind),
                    ));
                }
            } else {
                let (key, _, _) = outputs
                    .iter()
                    .filter(|(key, _, _)| key.split_once('[').is_some_and(|(base, _)| base == name))
                    .nth(col)
                    .ok_or("Missing output column")?;
                destinations.push((
                    *key,
                    Value {
                        start,
                        ty: Ty {
                            width: layout.rows,
                            ..scalar(layout.kind)
                        },
                    },
                ));
            }
        }
    }
    // Link the packed scalar registers to the already laid-out block
    // components. Matrix inputs here are in GLSL column order even for
    // row-major storage, and array padding never occupies a register.
    for (name, count) in &block_arrays {
        if !referenced.contains(name.as_str()) {
            continue;
        }
        let element = |i| -> Result<&[Input]> {
            vars.get(&format!("{name}[{i}]"))
                .map(Vec::as_slice)
                .ok_or("Missing block array element")
        };
        let (cols, rows) = super::arithmetic::shape(element(0)?);
        let kind = match element(0)? {
            [Input::Block(_, _, kind), ..] => *kind,
            [Input::Matrix(..)] => Kind::Float,
            _ => return Err("Invalid block element"),
        };
        // A full array can span a 16 KiB block. Retain its component
        // addresses and load just the selected element per invocation.
        let ty = Ty {
            count: Some(*count),
            width: rows * cols,
            cols,
            ..scalar(kind)
        };
        let first = p.block_offsets.len();
        p.block_sources.insert(p.symbols.len(), first);
        p.symbols.push((name, Value { start: first, ty }, false));
        for i in 0..*count {
            let data = match element(i)? {
                [Input::Matrix(_, entries)] => entries.as_slice(),
                data => data,
            };
            if data.len() != ty.width {
                return Err("Invalid block array element size");
            }
            for input in data {
                let Input::Block(vector, lane, _) = input else {
                    return Err("Invalid block array component");
                };
                p.block_offsets.push(vector * 4 + lane);
            }
        }
    }
    for (name, values) in vars {
        if matches!(values.first(), Some(Input::DepthRange(_)))
            || !referenced.contains(name.as_str())
            || (name.contains('.')
                && !name.starts_with("gl_")
                && matches!(values.first(), Some(Input::Uniform(..))))
        {
            continue;
        }
        if let [Input::Matrix(cols, entries)] = values.as_slice() {
            if !name.contains('[') || name.contains("].") {
                let v = p.alloc(Ty {
                    width: entries.len(),
                    cols: *cols,
                    ..FLOAT
                })?;
                if matches!(entries.first(), Some(Input::Attribute(..))) {
                    p.vertex_symbols.insert(p.symbols.len());
                }
                p.symbols.push((name, v, false));
                for (i, input) in entries.iter().enumerate() {
                    external.push((v.start + i, Kind::Float, input.clone()));
                }
            }
            continue;
        }
        let kind = match values.first() {
            _ if constant_kinds.contains_key(name) => constant_kinds[name],
            Some(Input::Uniform(i, _)) => uniforms[*i].kind,
            Some(Input::Varying(_, kind) | Input::Block(_, _, kind)) => *kind,
            Some(Input::Attribute(i, _)) => match integer[*i] {
                Some(true) => Kind::Uint,
                Some(false) => Kind::Int,
                None => Kind::Float,
            },
            Some(Input::Instance | Input::Vertex) => Kind::Int,
            Some(Input::FrontFacing) => Kind::Bool,
            Some(Input::Number(_)) if name.starts_with("gl_") || p.extents.contains_key(name) => {
                Kind::Int
            }
            Some(Input::Matrix(..)) | None => continue,
            _ => Kind::Float,
        };
        if values.len() > 4 || name.contains('[') && !name.contains("].") {
            continue;
        }
        let v = p.alloc(Ty {
            width: values.len(),
            ..scalar(kind)
        })?;
        if let Some(&n) = p.extents.get(name) {
            p.local_extents.insert(v.start, n);
        }
        if matches!(
            values.first(),
            Some(Input::Attribute(..) | Input::Instance | Input::Vertex)
        ) {
            p.vertex_symbols.insert(p.symbols.len());
        }
        p.symbols.push((name, v, false));
        for (i, input) in values.iter().enumerate() {
            if let Some(value) = input.constant() {
                p.constants.insert(v.start + i, value);
            }
            external.push((v.start + i, kind, input.clone()))
        }
    }
    p.register_limit = SLOTS + p.next.min(super::COMBINED_COMPONENTS);
    for &(name, kind, width) in outputs {
        if name
            .split_once(':')
            .is_some_and(|(base, _)| matrix_outputs.contains_key(base))
            || name
                .split_once('.')
                .is_some_and(|(base, _)| varying_records.contains_key(base))
            || name
                .split_once('[')
                .is_some_and(|(base, _)| varying_arrays.contains_key(base))
        {
            continue;
        }
        if p.fragment {
            if let Some((base, index)) = name.split_once('[') {
                if index != "0]" {
                    continue;
                }
                let elements = || {
                    outputs.iter().filter(|(key, _, _)| {
                        key.split_once('[').is_some_and(|(root, _)| root == base)
                    })
                };
                let ty = Ty {
                    width,
                    ..scalar(kind)
                };
                let v = p.alloc(Ty {
                    count: Some(elements().count()),
                    ..ty
                })?;
                p.fragment_arrays.push(v.start);
                p.symbols.push((base, v, true));
                for (i, &(key, _, _)) in elements().enumerate() {
                    destinations.push((
                        key,
                        Value {
                            start: v.start + i * width,
                            ty,
                        },
                    ));
                }
                continue;
            }
        }
        let v = p.alloc(Ty {
            width,
            ..scalar(kind)
        })?;
        p.symbols.push((name, v, true));
        destinations.push((name, v));
    }
    if p.fragment && referenced.contains("discard") {
        let flag = p.alloc(BOOL)?;
        p.discard = Some(flag.start);
        destinations.push(("discard", flag));
    }
    if prototypes::starts_with_prototype(Tokens(p.t.0))? {
        p.resolve()?;
    }
    let main_start;
    loop {
        if matches!(p.t.peek()?, "struct" | "const") {
            p.statement(0)?;
            continue;
        }
        let ty = p.signature_type()?;
        let name = p.t.next()?;
        if name == "main" {
            if ty != VOID {
                return Err("Invalid main result");
            }
            p.t.expect("(")?;
            if p.t.peek()? == "void" {
                p.t.next()?;
            }
            p.t.expect(")")?;
            p.t.expect("{")?;
            main_start = p.code.len();
            p.return_value = Some(Value { start: 0, ty: VOID });
            p.scope = p.symbols.len();
            p.type_scope = p.records.len();
            while p.t.peek()? != "}" {
                p.statement(0)?;
            }
            p.t.expect("}")?;
            p.t.expect("")?;
            break;
        }
        if p.t.peek()? == "(" {
            p.function(name, ty)?;
            if prototypes::starts_with_prototype(Tokens(p.t.0))? {
                p.resolve()?;
            }
        } else {
            let mark = p.code.len();
            let start = p.next;
            let source = p.t.0;
            p.declaration(ty, name)?;
            // A global initializer cannot invoke user code, sample a
            // texture, modify another variable or read per-vertex inputs.
            for op in &p.code[mark..] {
                match op {
                    Op::Call(_) | Op::Sample(_) | Op::Store { .. } => {
                        return Err("Invalid global initializer")
                    }
                    Op::Copy(dst, ..) if *dst < start => {
                        return Err("Global initializer writes a variable")
                    }
                    _ => (),
                }
            }
            let mut scan = Tokens(&source[..source.len() - p.t.0.len()]);
            loop {
                let token = scan.next()?;
                if token.is_empty() {
                    break;
                }
                let base = token.split('.').next().unwrap();
                if matches!(
                    base,
                    "gl_Position" | "gl_PointSize" | "gl_FragColor" | "gl_DepthRange"
                ) || vars.get(base).is_some_and(|values| {
                    values
                        .iter()
                        .any(|v| !v.is_constant() && !matches!(v, Input::Uniform(..)))
                }) {
                    return Err("Nonconstant shader input in global initializer");
                }
            }
            p.t.expect(";")?;
            if prototypes::starts_with_prototype(Tokens(p.t.0))? {
                p.resolve()?;
            }
        }
    }
    let samplers = p.active_samplers(main_start, &external)?;
    let program = Arc::new(Program {
        samplers: p.samplers,
        registers: p.high_water,
        steps: if p.fragment {
            FRAGMENT_STEPS
        } else {
            VERTEX_STEPS
        },
        derivatives: p.code.iter().any(|op| {
            matches!(op, Op::Derivative(..)) || matches!(op,Op::Sample(s) if s.implicit())
        }),
        code: p.code.into(),
        block_offsets: p.block_offsets.into(),
        external,
    });
    Ok(Compiled {
        vertex_reads: p
            .vertex_reads
            .iter()
            .map(|&slot| p.symbols[slot].0.to_owned())
            .collect(),
        samplers,
        values: destinations
            .into_iter()
            .map(|(name, v)| {
                let expr = super::Expr(std::array::from_fn(|i| {
                    if i < v.ty.width {
                        Input::Run(program.clone(), v.start + i)
                    } else {
                        Input::Number(0.)
                    }
                }));
                (name.to_string(), expr)
            })
            .collect(),
    })
}
