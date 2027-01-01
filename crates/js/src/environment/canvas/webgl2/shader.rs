//! CPU GLSL ES 1.00 and 3.00 compiler. A shader consists of declarations and vec4
//! assignments. Reject unsupported syntax during compilation. In particular
//! do not pass untrusted source to a system graphics driver.
use super::{Color, Fragment, MAX_ATTRIBUTES};
use std::collections::HashMap;
mod arithmetic;
mod arrays;
mod functions;
mod interpolation;
pub(super) use interpolation::{Interpolants, Varyings, MAX_VARYINGS};
mod flow;
mod math;
mod preprocess;
mod textures;

pub(super) const STAGE_UNITS: usize = 16;
pub(super) const COMBINED_UNITS: usize = 2 * STAGE_UNITS;
pub(super) const UNIFORM_COMPONENTS: usize = 4096;
pub(super) const STAGE_BLOCKS: usize = 12;
pub(super) const BLOCK_BYTES: usize = 16384;
pub(super) const COMBINED_COMPONENTS: usize = UNIFORM_COMPONENTS + STAGE_BLOCKS * (BLOCK_BYTES / 4);
const MAX_LOOKUPS: usize = 64;

type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone)]
pub enum Input {
    Number(f64),
    Math(math::Op, Box<[Input]>),
    Run(std::sync::Arc<flow::Program>, usize),
    Parameter(usize),
    Texel(usize, usize, bool),
    Select(Box<(Input, Input, Input)>),
    Integer(Box<Input>, bool),
    Instance,
    Vertex,
    PointCoord(usize),
    FragCoord(usize),
    FrontFacing,
    DepthRange(usize),
    Block(usize, usize, Kind),
    Binary(u8, Box<(Input, Input)>),
    Attribute(usize, usize),
    Varying(usize, Kind),
    Uniform(usize, usize),
    UniformElement(usize, usize, Box<Input>),
    Matrix(usize, Vec<Input>),
}
#[derive(Clone)]
pub struct Expr([Input; 4]);
// Apply a conditional write to a vector or a single matrix column. A
// branch that is not taken preserves each component's earlier expression.
fn assign_output(
    dest: &mut Option<Expr>,
    values: Vec<Input>,
    condition: Option<&Input>,
) -> Result<()> {
    let mut expr = Expr(values.try_into().map_err(|_| "Expected vector")?);
    if let Some(test) = condition {
        let prior = dest
            .take()
            .map_or_else(|| std::array::from_fn(|_| Input::Number(0.)), |v| v.0);
        if prior.iter().chain(&expr.0).map(Input::cost).sum::<usize>() + 4 * test.cost() > 4096 {
            return Err("Conditional expression too large");
        }
        let mut prior = prior.into_iter();
        expr = Expr(
            expr.0
                .map(|v| Input::Select(Box::new((test.clone(), v, prior.next().unwrap())))),
        );
    }
    *dest = Some(expr);
    Ok(())
}

#[cfg(test)]
impl Expr {
    pub fn eval(
        &self,
        attrs: &[[f64; 4]; MAX_ATTRIBUTES],
        kind: Kind,
        uniform: &[Uniform],
        blocks: &[Color],
        instance: usize,
        vertex: usize,
    ) -> Color {
        Inputs::vertex(attrs, uniform, blocks, instance, vertex).eval(self, kind)
    }
}
impl<'a> Inputs<'a> {
    pub(super) fn vertex(
        attrs: &'a [[f64; 4]; MAX_ATTRIBUTES],
        uniform: &'a [Uniform],
        blocks: &'a [Color],
        instance: usize,
        vertex: usize,
    ) -> Self {
        Inputs {
            texture: None,
            frag_coord: [0.; 4],
            samples: &[],
            attrs,
            varying: Interpolants::default(),
            neighbors: None,
            neighbor_samples: [&[]; 2],
            uniform,
            blocks,
            instance,
            vertex,
        }
    }
    pub(super) fn with_depth_range(mut self, range: [f32; 2]) -> Self {
        self.varying.depth_range = range;
        self
    }
    // Position, point size, varyings and transform feedback all read
    // the results of the same vertex invocation.
    pub(super) fn run_vertex(&self, shader: &Shader, registers: &mut Vec<f64>) {
        if let Input::Run(program, _) = &shader.output.0[0] {
            program.vertex(self, registers);
        }
    }
    pub(super) fn eval(&self, expr: &Expr, kind: Kind) -> Color {
        self.eval_output(expr, kind, &[])
    }
    pub(super) fn eval_output(&self, expr: &Expr, kind: Kind, registers: &[f64]) -> Color {
        if let Input::Run(program, start) = &expr.0[0] {
            let values = if registers.is_empty() {
                program.run(self, *start)
            } else {
                std::array::from_fn(|i| registers.get(*start + i).copied().unwrap_or_default())
            };
            return std::array::from_fn(|i| match (&expr.0[i], kind) {
                (Input::Number(_), _) => 0.,
                (_, Kind::Uint | Kind::Int) => {
                    f32::from_bits(values[i].trunc().rem_euclid(4294967296.) as u32)
                }
                _ => values[i] as f32,
            });
        }
        std::array::from_fn(|i| match kind {
            Kind::Uint | Kind::Int => f32::from_bits(self.word(&expr.0[i], kind == Kind::Uint)),
            _ => self.read(&expr.0[i]),
        })
    }
}
type TextureLookup<'a> = dyn Fn(usize, LookupOp, Color, f32, i32) -> Fragment + 'a;
pub(super) struct Inputs<'a> {
    texture: Option<&'a TextureLookup<'a>>,
    samples: &'a [Fragment],
    frag_coord: Color,
    attrs: &'a [[f64; 4]; MAX_ATTRIBUTES],
    varying: Interpolants<'a>,
    neighbors: Option<[Interpolants<'a>; 2]>,
    neighbor_samples: [&'a [Fragment]; 2],
    uniform: &'a [Uniform],
    blocks: &'a [Color],
    instance: usize,
    vertex: usize,
}
impl Inputs<'_> {
    // Keep integer constants, uniforms and arithmetic in the 32-bit domain
    // through the fragment output, including wraparound at the sign bit.
    fn element(&self, slot: usize, component: usize, index: &Input) -> f64 {
        let u = &self.uniform[slot];
        let n = self.read(index);
        if !(0.0..u.count as f32).contains(&n) {
            return 0.;
        }
        u.data[n as usize * u.width() + component]
    }
    fn word(&self, input: &Input, unsigned: bool) -> u32 {
        let cast = |n: f64| n.trunc().rem_euclid(4294967296.) as u32;
        match input {
            // The largest positive signed and unsigned texture values round
            // to 2^31 and 2^32 in highp float. Saturate float conversions at
            // those endpoints while leaving integer arithmetic wrapping.
            Input::Math(math::Op::Trunc, args) => {
                let value = self.read(&args[0]);
                if unsigned {
                    value as u32
                } else {
                    value as i32 as u32
                }
            }
            Input::Math(math::Op::FloatBits(_), args) => self.read(&args[0]).to_bits(),
            Input::Texel(i, c, _) => match self.samples[*i] {
                Fragment::Integer(v) => v[*c],
                Fragment::Normalized(v) => cast(v[*c].into()),
            },
            Input::Block(i, c, Kind::Int | Kind::Uint) => self.blocks[*i][*c].to_bits(),
            Input::Attribute(i, c) => cast(self.attrs[*i][*c]),
            Input::Varying(c, Kind::Int | Kind::Uint) => self.varying.component(*c).to_bits(),
            Input::Vertex => self.vertex as u32,
            Input::Instance => self.instance as u32,
            Input::Number(n) => cast(*n),
            Input::Run(program, start) => cast(program.run(self, *start)[0]),
            Input::UniformElement(i, c, index) => cast(self.element(*i, *c, index)),
            Input::Uniform(i, c) => cast(self.uniform[*i].data[*c]),
            Input::Integer(value, u) => self.word(value, *u),
            Input::Select(v) => {
                self.word(if self.read(&v.0) != 0. { &v.1 } else { &v.2 }, unsigned)
            }
            Input::Binary(op, args) => {
                let a = self.word(&args.0, unsigned);
                let b = self.word(&args.1, unsigned);
                match op {
                    b'+' => a.wrapping_add(b),
                    b'-' => a.wrapping_sub(b),
                    b'*' => a.wrapping_mul(b),
                    b'/' | b'%' if b == 0 => 0,
                    b'%' if unsigned => a % b,
                    b'%' => (a as i32).wrapping_rem(b as i32) as u32,
                    b'/' if unsigned => a / b,
                    b'/' => (a as i32).wrapping_div(b as i32) as u32,
                    _ => self.read(input) as u32,
                }
            }
            _ => cast(self.read(input).into()),
        }
    }

    fn neighbor(&self, k: usize) -> Inputs<'_> {
        let mut helper = Inputs {
            varying: self.neighbors.unwrap()[k],
            samples: self.neighbor_samples[k],
            neighbors: None,
            ..*self
        };
        helper.frag_coord[k] += 1.;
        helper
    }
    fn read(&self, input: &Input) -> f32 {
        match *input {
            Input::Texel(i, c, signed) => match self.samples[i] {
                Fragment::Integer(v) if signed => v[c] as i32 as f32,
                Fragment::Integer(v) => v[c] as f32,
                Fragment::Normalized(v) => v[c],
            },
            Input::Number(x) => x as f32,
            Input::Run(ref program, start) => program.run(self, start)[0] as f32,
            Input::Select(ref v) => {
                if self.read(&v.0) != 0. {
                    self.read(&v.1)
                } else {
                    self.read(&v.2)
                }
            }
            Input::Integer(ref operand, unsigned) => {
                let n = self.word(operand, unsigned);
                if unsigned {
                    n as f32
                } else {
                    n as i32 as f32
                }
            }
            Input::Math(op, ref args) => op.eval(args, self),
            Input::Instance => self.instance as f32,
            Input::Vertex => self.vertex as f32,
            Input::PointCoord(k) => self.varying.point_coord[k],
            Input::FragCoord(k) => self.frag_coord[k],
            Input::FrontFacing => u8::from(self.varying.front_facing) as f32,
            Input::DepthRange(k) => {
                let [near, far] = self.varying.depth_range;
                [near, far, far - near][k]
            }
            Input::Block(i, c, kind) => {
                let v = self.blocks[i][c];
                match kind {
                    Kind::Int => v.to_bits() as i32 as f32,
                    Kind::Uint => v.to_bits() as f32,
                    Kind::Bool => f32::from(v.to_bits() != 0),
                    _ => v,
                }
            }
            Input::Attribute(i, c) => self.attrs[i][c] as f32,
            Input::Varying(c, kind) => match kind {
                Kind::Int => self.varying.component(c).to_bits() as i32 as f32,
                Kind::Uint => self.varying.component(c).to_bits() as f32,
                _ => self.varying.component(c),
            },
            Input::UniformElement(i, c, ref index) => self.element(i, c, index) as f32,
            Input::Uniform(i, c) => self.uniform[i].data[c] as f32,
            Input::Parameter(_) | Input::Matrix(..) => unreachable!("unlowered shader operand"),
            Input::Binary(op, ref args) => {
                let a = self.read(&args.0);
                let b = self.read(&args.1);
                match op {
                    b'q' => a.sqrt(),
                    b't' => a.trunc(),
                    b'=' => f32::from(a == b),
                    b'!' => f32::from(a != b),
                    b'<' => f32::from(a < b),
                    b'>' => f32::from(a > b),
                    b'l' => f32::from(a <= b),
                    b'g' => f32::from(a >= b),
                    b'+' => a + b,
                    b'-' => a - b,
                    b'*' => a * b,
                    b'%' => a.trunc() % b.trunc(),
                    _ => a / b,
                }
            }
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Float,
    Int,
    Uint,
    Bool,
    Sampler,
}

#[derive(Clone)]
pub struct Uniform {
    precision: u8,
    pub name: String,
    pub kind: Kind,
    pub gl_type: i32,
    pub cols: usize,
    pub rows: usize,
    pub count: usize,
    pub array: bool,
    pub data: Vec<f64>,
}
pub fn vector_type(kind: Kind, n: usize) -> i32 {
    match kind {
        Kind::Float => [0, 0x1406, 0x8b50, 0x8b51, 0x8b52][n],
        Kind::Int => [0, 0x1404, 0x8b53, 0x8b54, 0x8b55][n],
        Kind::Uint => [0, 0x1405, 0x8dc6, 0x8dc7, 0x8dc8][n],
        Kind::Bool => [0, 0x8b56, 0x8b57, 0x8b58, 0x8b59][n],
        Kind::Sampler => 0x8b5e,
    }
}
fn sampler_type(ty: &str, es3: bool) -> Option<i32> {
    Some(match ty {
        "sampler2D" => 0x8b5e,
        "samplerCube" => 0x8b60,
        _ if !es3 => return None,
        "sampler3D" => 0x8b5f,
        "sampler2DShadow" => 0x8b62,
        "sampler2DArrayShadow" => 0x8dc4,
        "samplerCubeShadow" => 0x8dc5,
        "sampler2DArray" => 0x8dc1,
        "isampler2D" => 0x8dca,
        "isampler3D" => 0x8dcb,
        "isamplerCube" => 0x8dcc,
        "isampler2DArray" => 0x8dcf,
        "usampler2D" => 0x8dd2,
        "usampler3D" => 0x8dd3,
        "usamplerCube" => 0x8dd4,
        "usampler2DArray" => 0x8dd7,
        _ => return None,
    })
}
impl Uniform {
    fn new(name: &str, ty: &str, array: bool, count: usize, es3: bool) -> Result<Self> {
        let (kind, cols, rows) = match ty {
            "float" => (Kind::Float, 1, 1),
            "int" => (Kind::Int, 1, 1),
            "uint" if es3 => (Kind::Uint, 1, 1),
            "bool" => (Kind::Bool, 1, 1),
            _ if sampler_type(ty, es3).is_some() => (Kind::Sampler, 1, 1),
            _ if ty.starts_with("mat") => {
                let shape = &ty[3..];
                let (cols, rows) = match shape.as_bytes() {
                    [a @ b'2'..=b'4'] => (*a, *a),
                    [a @ b'2'..=b'4', b'x', b @ b'2'..=b'4'] if es3 => (*a, *b),
                    _ => return Err("Invalid matrix type"),
                };
                (Kind::Float, (cols - b'0') as usize, (rows - b'0') as usize)
            }
            _ => {
                let Some((prefix, n)) = ty.split_once("vec") else {
                    return Err("Unsupported uniform type");
                };
                let kind = match prefix {
                    "" => Kind::Float,
                    "i" => Kind::Int,
                    "u" if es3 => Kind::Uint,
                    "b" => Kind::Bool,
                    _ => return Err("Invalid vector type"),
                };
                (
                    kind,
                    1,
                    match n {
                        "2" => 2,
                        "3" => 3,
                        "4" => 4,
                        _ => return Err("Invalid vector size"),
                    },
                )
            }
        };
        let gl_type = if let Some(ty) = sampler_type(ty, es3) {
            ty
        } else if cols == 1 {
            vector_type(kind, rows)
        } else {
            [
                [0x8b5a, 0x8b65, 0x8b66],
                [0x8b67, 0x8b5b, 0x8b68],
                [0x8b69, 0x8b6a, 0x8b5c],
            ][cols - 2][rows - 2]
        };
        if count == 0 || count > UNIFORM_COMPONENTS / 4 / cols {
            return Err("Invalid uniform array size");
        }
        Ok(Self {
            name: name.into(),
            precision: 0,
            kind,
            gl_type,
            cols,
            rows,
            array,
            count,
            data: vec![0.; cols * rows * count],
        })
    }
    pub fn width(&self) -> usize {
        self.rows * self.cols
    }
    // Arrays, matrices and three-component vectors occupy complete
    // rows. Single scalars and vec2 uniforms can share a row.
    fn packed_components(&self) -> usize {
        let channels = if self.array || self.cols > 1 || self.rows == 3 {
            4
        } else {
            self.rows
        };
        channels * self.cols * self.count
    }
    // Default-block uniforms are packed per leaf. Keep the final array
    // dimension in one location range, distinct from any structure index.
    fn register(
        self,
        uniforms: &mut Vec<Self>,
        vars: &mut HashMap<String, Vec<Input>>,
    ) -> Result<()> {
        let slot = uniforms.len();
        if slot >= UNIFORM_COMPONENTS
            || self.packed_components()
                + uniforms.iter().map(Self::packed_components).sum::<usize>()
                > UNIFORM_COMPONENTS
            || uniforms.iter().any(|u| u.name == self.name)
        {
            return Err("Uniform limit or duplicate name");
        }
        if self.kind != Kind::Sampler {
            for element in 0..self.count {
                let key = if self.array {
                    format!("{}[{element}]", self.name)
                } else {
                    self.name.clone()
                };
                let start = element * self.width();
                let values = if self.cols > 1 {
                    arithmetic::matrix(self.cols, self.rows, |col, row| {
                        Input::Uniform(slot, start + col * self.rows + row)
                    })
                } else {
                    (0..self.rows)
                        .map(|k| Input::Uniform(slot, start + k))
                        .collect()
                };
                vars.insert(key, values);
            }
        }
        uniforms.push(self);
        Ok(())
    }
    pub fn active_name(&self) -> String {
        if self.array {
            format!("{}[0]", self.name)
        } else {
            self.name.clone()
        }
    }
    pub fn element(&self, key: &str) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        if key == self.name {
            return Some(0);
        }
        if !self.array {
            return None;
        }
        let sub = key
            .strip_prefix(&self.name)?
            .strip_prefix('[')?
            .strip_suffix(']')?;
        if !sub.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        sub.parse::<usize>().ok().filter(|&k| k < self.count)
    }
}
impl Input {
    // Integer outputs evaluate their expression trees with wrapping word
    // arithmetic. A float-to-integer constructor ends the floating point
    // subtree, so its operands must still be evaluated as floats.
    fn before_integer_cast(self, kind: Option<Kind>) -> Self {
        if kind == Some(Kind::Float) {
            Self::Math(math::Op::Trunc, Box::new([self]))
        } else {
            self
        }
    }
    fn is_constant(&self) -> bool {
        match self {
            Self::Number(_) => true,
            Self::Integer(x, _) => x.is_constant(),
            Self::Math(_, args) => args.iter().all(Self::is_constant),
            Self::Matrix(_, args) => args.iter().all(Self::is_constant),
            Self::Binary(_, v) => v.0.is_constant() && v.1.is_constant(),
            Self::Select(v) => v.0.is_constant() && v.1.is_constant() && v.2.is_constant(),
            _ => false,
        }
    }
    fn constant(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Integer(value, unsigned) => {
                let bits = value.constant()?.trunc().rem_euclid(4294967296.) as u32;
                Some(if *unsigned {
                    f64::from(bits)
                } else {
                    f64::from(bits as i32)
                })
            }
            Self::Binary(op, pair) => {
                let a = pair.0.constant()?;
                let b = pair.1.constant()?;
                Some(match op {
                    b'+' => a + b,
                    b'-' => a - b,
                    b'*' => a * b,
                    b'/' => a / b,
                    _ => return None,
                })
            }
            _ => None,
        }
    }
    fn remap(&mut self, locations: &[usize]) {
        match self {
            Self::Math(_, args) => args.iter_mut().for_each(|v| v.remap(locations)),
            Self::Integer(value, _) => value.remap(locations),
            Self::Run(program, _) => std::sync::Arc::make_mut(program).remap(locations),
            Self::Select(v) => {
                v.0.remap(locations);
                v.1.remap(locations);
                v.2.remap(locations)
            }
            Self::UniformElement(i, _, index) => {
                *i = locations[*i];
                index.remap(locations);
            }
            Self::Uniform(i, _) => *i = locations[*i],
            Self::Binary(_, pair) => {
                pair.0.remap(locations);
                pair.1.remap(locations)
            }
            _ => (),
        }
    }
    fn cost(&self) -> usize {
        if matches!(self, Self::Run(..)) {
            128
        } else if let Self::Math(_, args) = self {
            1 + arithmetic::cost(args)
        } else if matches!(self, Self::Matrix(..)) {
            4097
        } else if let Self::Select(v) = self {
            1 + v.0.cost() + v.1.cost() + v.2.cost()
        } else if let Self::Integer(value, _) | Self::UniformElement(_, _, value) = self {
            1 + value.cost()
        } else if let Self::Binary(_, pair) = self {
            1 + pair.0.cost() + pair.1.cost()
        } else {
            1
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Member {
    // Flattening the byte layout must preserve nominal types at every
    // enclosing structure level for cross-stage interface matching.
    enclosing: Vec<std::sync::Arc<str>>,
    precision: u8,
    pub name: String,
    pub offset: usize,
    pub width: usize,
    pub gl_type: i32,
    pub count: usize,
    pub array_stride: usize,
    pub matrix_stride: usize,
    // WebGL 2 requires matching effective order even on scalar members.
    // UNIFORM_IS_ROW_MAJOR, in contrast, is only true for matrices.
    pub row_major: bool,
    cols: usize,
    kind: Kind,
}
#[derive(Clone)]
pub struct Block {
    row_major: bool,
    array_len: Option<usize>,
    pub instance_index: usize,
    pub name: String,
    pub members: Vec<Member>,
    pub size: usize,
    pub binding: usize,
}
impl Block {
    fn declaration_name(&self) -> &str {
        self.name
            .split_once('[')
            .map_or(&self.name, |(name, _)| name)
    }
}
#[derive(Clone, Copy)]
pub enum LookupOp {
    Implicit([Color; 2], [i32; 3]),
    Sample([i32; 3]),
    Fetch([i32; 3]),
    Size,
}
#[derive(Clone)]
struct Lookup {
    slot: usize,
    element: usize,
    op: LookupOp,
    coord: Expr,
    lod: Input,
    gradients: Option<[Expr; 2]>,
}
// Keep the scalar type alongside lowered operands. Numeric constants lose
// their spelling after lowering, including the distinction between 1 and 1.0.
fn operand_kind(token: &str) -> Option<Kind> {
    Some(match token {
        "true" | "false" | "bool" | "bvec2" | "bvec3" | "bvec4" => Kind::Bool,
        "int" | "ivec2" | "ivec3" | "ivec4" | "gl_VertexID" | "gl_InstanceID" => Kind::Int,
        "uint" | "uvec2" | "uvec3" | "uvec4" => Kind::Uint,
        "float" | "vec2" | "vec3" | "vec4" => Kind::Float,
        t if t.starts_with("mat") && t.as_bytes().get(3).is_some_and(u8::is_ascii_digit) => {
            Kind::Float
        }
        t if t.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
            if t.ends_with('u') {
                Kind::Uint
            } else if !hex_prefix(t) && t.contains(['.', 'e', 'E']) {
                Kind::Float
            } else {
                Kind::Int
            }
        }
        _ => return None,
    })
}

fn compatible(a: Option<Kind>, b: Option<Kind>) -> Result<()> {
    if a.is_some() && b.is_some() && a != b {
        Err("Implicit conversion between different GLSL types")
    } else {
        Ok(())
    }
}

struct Lookups {
    kind: Option<Kind>,
    local_kinds: HashMap<String, Kind>,
    local_constants: std::collections::HashSet<String>,
    // Postfix writes are visible to subsequent constructor arguments,
    // but the value returned by the postfix expression is the old one.
    updates: Option<HashMap<String, Input>>,
    sampler_helpers: HashMap<String, functions::SamplerHelper>,
    functions: HashMap<String, functions::Function>,
    fields: HashMap<String, Vec<(String, usize)>>,
    records: HashMap<String, String>,
    arrays: HashMap<String, (String, usize)>,
    array_cost: usize,
    es3: bool,
    vertex: bool,
    entries: Vec<Lookup>,
}
impl Shader {
    // Built-in vertex inputs are reflected but have no generic attribute slot.
    pub fn reflected_attributes(&self) -> impl Iterator<Item = (&str, i32)> {
        self.attributes
            .iter()
            .enumerate()
            .filter(|(_, name)| !name.is_empty())
            .map(|(slot, name)| (name.as_str(), self.attribute_types[slot]))
            .chain(self.builtins.iter().map(|name| (*name, 0x1404)))
    }
    pub fn sampled_units(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.lookups
            .iter()
            .map(|l| (l.slot, l.element))
            .chain(self.ordered_samplers.iter().copied())
    }
}
// A linked varying has one reflection entry but may span multiple
// consecutive output slots, one per array element and matrix column.
#[derive(Clone, Copy)]
struct OutputLayout {
    first: usize,
    columns: usize,
    rows: usize,
    count: usize,
    gl_type: i32,
    kind: Kind,
}
#[derive(Clone)]
pub struct FeedbackVarying {
    pub name: String,
    pub gl_type: i32,
    pub count: usize,
    pub rows: usize,
    pub kind: Kind,
    pub columns: Vec<Option<Expr>>,
}
impl FeedbackVarying {
    pub fn components(&self) -> usize {
        self.rows * self.columns.len()
    }
}
// GLSL ES 3.00 requires both stages to agree on explicit qualifiers.
// The rasterizer already interpolates at a covered sample, which is a
// valid centroid location even for a partially covered pixel.
#[derive(Clone, Copy, PartialEq)]
struct Interpolation {
    flat: bool,
    smooth: bool,
    centroid: bool,
}

// Preserve the source declaration even if no fragment expression uses
// the input. Flattening alone loses array shapes and matrix boundaries.
#[derive(Clone, PartialEq)]
enum VaryingType {
    Basic(i32, Option<usize>),
    Record(UniformRecord),
}

#[derive(Clone)]
pub struct Shader {
    es3: bool,
    pub blocks: Vec<Block>,
    pub point_size: Option<Expr>,
    pub output: Expr,
    pub(super) builtins: Vec<&'static str>,
    pub attributes: Vec<String>,
    explicit: [Option<usize>; MAX_ATTRIBUTES],
    pub active: [bool; MAX_ATTRIBUTES],
    columns: [usize; MAX_ATTRIBUTES],
    pub integer: [Option<bool>; MAX_ATTRIBUTES],
    inputs: Vec<(usize, String, usize, Kind)>,
    invariants: std::collections::HashSet<String>,
    varying_types: HashMap<String, (VaryingType, Interpolation)>,
    output_layouts: HashMap<String, OutputLayout>,

    lookups: Vec<Lookup>,
    ordered_samplers: Vec<(usize, usize)>,
    sample_neighbors: bool,
    discard: Vec<Input>,
    depth: Option<Input>,
    pub color_types: [Kind; 4],
    pub fragment_names: [Option<String>; 4],
    pub colors: [Option<Expr>; 4],
    pub attribute_types: [i32; MAX_ATTRIBUTES],
    pub varying_out: Vec<(usize, Kind, Expr)>,
    pub flat: u32,
    pub outputs: Vec<(String, usize, Option<Expr>)>,
    pub uniforms: Vec<Uniform>,
    uniform_records: HashMap<String, UniformRecord>,
}
#[derive(Clone)]
pub struct Program {
    pub blocks: Vec<Block>,
    pub locations: [usize; MAX_ATTRIBUTES],
    pub feedback: Vec<FeedbackVarying>,
    pub separate: bool,
    pub vertex: Shader,
    pub fragment: Shader,
    pub uniforms: Vec<Uniform>,
}
impl Shader {
    pub fn feedback_varying(&self, name: &str) -> Option<FeedbackVarying> {
        let (gl_type, count, rows, kind, columns) = match name {
            "gl_Position" => (0x8b52, 1, 4, Kind::Float, vec![Some(self.output.clone())]),
            "gl_PointSize" => (
                0x1406,
                1,
                1,
                Kind::Float,
                vec![Some(self.point_size.clone()?)],
            ),
            _ => {
                let layout = self.output_layouts.get(name)?;
                let entries =
                    &self.outputs[layout.first..layout.first + layout.columns * layout.count];
                (
                    layout.gl_type,
                    layout.count,
                    layout.rows,
                    layout.kind,
                    entries.iter().map(|v| v.2.clone()).collect(),
                )
            }
        };
        Some(FeedbackVarying {
            name: name.to_owned(),
            gl_type,
            count,
            rows,
            kind,
            columns,
        })
    }
}
impl<'a> Inputs<'a> {
    pub(super) fn sample(
        self,
        stage: &Shader,
        neighbors: Option<[Interpolants<'a>; 2]>,
        samples: &'a mut [Fragment; MAX_LOOKUPS],
        sample: &'a TextureLookup<'a>,
    ) -> Self {
        for (i, l) in stage.lookups.iter().enumerate() {
            let u = &self.uniform[l.slot];
            let (previous, next) = samples.split_at_mut(i);
            let inputs = Inputs {
                samples: previous,
                ..self
            };
            let coord = std::array::from_fn(|j| inputs.read(&l.coord.0[j]));
            let op = if let LookupOp::Implicit(_, offset) = l.op {
                if let Some(gradients) = &l.gradients {
                    LookupOp::Implicit(
                        gradients
                            .each_ref()
                            .map(|g| std::array::from_fn(|j| coord[j] + inputs.read(&g.0[j]))),
                        offset,
                    )
                } else if let Some(varyings) = neighbors {
                    LookupOp::Implicit(
                        varyings.map(|varying| {
                            let helper = Inputs { varying, ..inputs };
                            std::array::from_fn(|j| helper.read(&l.coord.0[j]))
                        }),
                        offset,
                    )
                } else {
                    // Vertex texture instructions have no implicit derivatives.
                    LookupOp::Sample(offset)
                }
            } else {
                l.op
            };
            next[0] = sample(
                u.data[l.element] as usize,
                op,
                coord,
                inputs.read(&l.lod),
                u.gl_type,
            );
        }
        Self {
            texture: Some(sample),
            samples: &samples[..stage.lookups.len()],
            ..self
        }
    }
}
pub(super) fn sample_buffer() -> [Fragment; MAX_LOOKUPS] {
    [Fragment::Normalized([0.; 4]); MAX_LOOKUPS]
}
impl Program {
    // ES 3.0 §2.12.6 enumerates a block array's members once, with
    // UNIFORM_BLOCK_INDEX pointing to the first independently bound instance.
    pub(super) fn reflected_uniforms(&self) -> impl Iterator<Item = &Uniform> {
        self.uniforms.iter().filter(|u| u.count != 0)
    }

    pub(super) fn reflected_uniform(&self, index: usize) -> Option<&Uniform> {
        self.reflected_uniforms().nth(index)
    }

    pub(super) fn block_members(&self) -> impl Iterator<Item = (usize, &Member)> {
        self.blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block.instance_index == 0)
            .flat_map(|(index, block)| block.members.iter().map(move |m| (index, m)))
    }

    // Only accept outputs whose value is independent of all fragment inputs.
    // In particular, texelFetch can leave the image even for a 1x1 texture.
    pub(super) fn constant_color(
        &self,
        slot: usize,
        blocks: &[Color],
        sample: impl Fn(usize) -> Option<Color>,
    ) -> Option<Color> {
        let stage = &self.fragment;
        if !stage.discard.is_empty()
            || stage.depth.is_some()
            || stage.color_types[slot] != Kind::Float
        {
            return None;
        }
        let output = self.fragment_expr(slot)?;
        let mut color = [0.; 4];
        for (c, input) in color.iter_mut().zip(&output.0) {
            *c = match *input {
                Input::Number(n) => n as f32,
                Input::Uniform(i, k) => self.uniforms[i].data[k] as f32,
                Input::Block(i, k, Kind::Float) => blocks[i][k],
                Input::Texel(i, k, _) => {
                    let lookup = &stage.lookups[i];
                    let u = &self.uniforms[lookup.slot];
                    if u.gl_type != 0x8b5e
                        || !matches!(lookup.op, LookupOp::Implicit(..) | LookupOp::Sample(_))
                    {
                        return None;
                    }
                    sample(u.data[lookup.element] as usize)?[k]
                }
                _ => return None,
            }
        }
        Some(color)
    }

    pub fn shade(
        &self,
        slot: usize,
        varyings: [Interpolants<'_>; 3],
        frag_coord: Color,
        blocks: &[Color],
        samples: &mut [Fragment; MAX_LOOKUPS],
        sample: impl Fn(usize, LookupOp, Color, f32, i32) -> Fragment,
    ) -> Option<(Fragment, f32)> {
        let mut horizontal;
        let mut vertical;
        let mut base = Inputs {
            texture: None,
            attrs: &[[0.; 4]; MAX_ATTRIBUTES],
            instance: 0,
            vertex: 0,
            uniform: &self.uniforms,
            blocks,
            varying: varyings[0],
            neighbors: Some([varyings[1], varyings[2]]),
            neighbor_samples: [&[]; 2],
            frag_coord,
            samples: &[],
        };
        // Derivatives of texture results require sampling at both helper
        // locations. Reuse each helper's values across all output channels.
        if self.fragment.sample_neighbors {
            horizontal = sample_buffer();
            vertical = sample_buffer();
            let mut neighbors = [&[][..]; 2];
            for (k, buf) in [&mut horizontal, &mut vertical].into_iter().enumerate() {
                let mut helper = Inputs {
                    varying: varyings[k + 1],
                    neighbors: None,
                    ..base
                };
                helper.frag_coord[k] += 1.;
                let count = self.fragment.lookups.len();
                helper.sample(&self.fragment, base.neighbors, buf, &sample);
                neighbors[k] = &buf[..count];
            }
            base.neighbor_samples = neighbors;
        }
        let inputs = base.sample(
            &self.fragment,
            Some([varyings[1], varyings[2]]),
            samples,
            &sample,
        );
        if self.fragment.discard.iter().any(|v| inputs.read(v) != 0.) {
            return None;
        }
        let depth = self
            .fragment
            .depth
            .as_ref()
            .map_or(frag_coord[2], |v| inputs.read(v).clamp(0., 1.));
        let expr = self.fragment_expr(slot).unwrap_or(&self.fragment.output);
        let kind = self.fragment.color_types[slot];
        let result = inputs.eval(expr, kind);
        let color = if matches!(kind, Kind::Int | Kind::Uint) {
            Fragment::Integer(result.map(f32::to_bits))
        } else {
            Fragment::Normalized(result)
        };
        Some((color, depth))
    }

    // ValidateProgram and draw calls must agree about incompatible
    // active sampler types sharing a texture image unit.
    pub fn sampler_types(&self) -> Result<[Option<i32>; COMBINED_UNITS]> {
        let mut types = [None; COMBINED_UNITS];
        for (slot, element) in self
            .vertex
            .sampled_units()
            .chain(self.fragment.sampled_units())
        {
            let u = &self.uniforms[slot];
            let unit = u.data[element] as usize;
            let ty = types.get_mut(unit).ok_or("Sampler unit out of range")?;
            if ty.is_some_and(|old| old != u.gl_type) {
                return Err("Active samplers of different types use the same texture unit");
            }
            *ty = Some(u.gl_type);
        }
        Ok(types)
    }

    pub fn fragment_expr(&self, slot: usize) -> Option<&Expr> {
        if self.fragment.es3 {
            self.fragment.colors[slot].as_ref()
        } else {
            (slot == 0).then_some(&self.fragment.output)
        }
    }
    pub fn link(
        mut vertex: Shader,
        mut fragment: Shader,
        bindings: &HashMap<String, usize>,
    ) -> Result<Self> {
        for stage in [&vertex, &fragment] {
            if stage
                .sampled_units()
                .collect::<std::collections::HashSet<_>>()
                .len()
                > STAGE_UNITS
            {
                return Err("Too many active samplers in shader stage");
            }
        }
        // GLSL ES 3.00 §§4.3.9–10 distinguish declaration agreement
        // from the requirement that statically used inputs have producers.
        for (name, declaration) in &fragment.varying_types {
            if let Some(output) = vertex.varying_types.get(name) {
                if fragment.es3 && declaration != output {
                    return Err("Varying types or interpolation qualifiers differ");
                }
                if matches!((&declaration.0, &output.0),
                    (VaryingType::Basic(_, Some(a)), VaryingType::Basic(_, Some(b))) if a != b)
                {
                    return Err("Varying array lengths differ");
                }
            }
        }
        // ES 1.00 requires matching invariance on user varyings. The
        // built-in input restriction only applies in the input-to-output
        // direction. ES 3.00 invariance is an output property.
        if !fragment.es3 {
            for (input, output) in [
                ("gl_FragCoord", "gl_Position"),
                ("gl_PointCoord", "gl_PointSize"),
            ] {
                if fragment.invariants.contains(input) && !vertex.invariants.contains(output) {
                    return Err("Built-in invariance mismatch");
                }
            }
        }
        for &(slot, ref input, width, kind) in &fragment.inputs {
            let base = input.split(['[', ':', '.']).next().unwrap();
            let (_, qualifiers) = fragment
                .varying_types
                .get(base)
                .ok_or("Unknown fragment input")?;
            if !fragment.es3
                && fragment.invariants.contains(base) != vertex.invariants.contains(base)
            {
                return Err("Varying invariance mismatch");
            }
            let (_, _, expr) = vertex
                .outputs
                .iter()
                .find(|(name, w, _)| name == input && *w == width)
                .ok_or("Fragment varying has no matching vertex output")?;
            if let Some(value) = expr {
                vertex.varying_out.push((slot, kind, value.clone()))
            }
            if qualifiers.flat {
                vertex.flat |= 1 << slot;
            }
        }
        if vertex.es3 != fragment.es3 {
            return Err("Shader versions differ");
        }
        // Reserve explicit locations and pre-link bindings before allocating implicit inputs.
        let mut locations = std::array::from_fn(|i| i);
        let mut used = [false; MAX_ATTRIBUTES];
        for fixed in [true, false] {
            for (i, name) in vertex.attributes.iter().enumerate() {
                if name.is_empty() {
                    continue;
                }
                let requested = vertex.explicit[i].or_else(|| bindings.get(name).copied());
                if !vertex.active[i] && (!vertex.es3 || requested.is_none()) {
                    continue;
                }
                if requested.is_some() != fixed {
                    continue;
                }
                let n = vertex.columns[i];
                let index = requested
                    .or_else(|| used.windows(n).position(|group| !group.contains(&true)))
                    .ok_or("No available attribute location")?;
                if index > MAX_ATTRIBUTES - n || used[index..index + n].contains(&true) {
                    return Err("Conflicting attribute locations");
                }
                used[index..index + n].fill(true);
                for k in 0..n {
                    locations[i + k] = index + k;
                }
            }
        }
        // ESSL 3.00 prohibits aliased declarations even for inactive inputs.
        // Exclude inactive attributes from reflection and draw validation only
        // after checking explicit and pre-link attribute bindings.
        for (i, name) in vertex.attributes.iter_mut().enumerate() {
            if !vertex.active[i] {
                name.clear()
            }
        }
        let mut blocks = vertex.blocks.clone();
        for b in &fragment.blocks {
            if b.instance_index == 0
                && vertex.blocks.iter().any(|old| {
                    old.declaration_name() == b.declaration_name() && old.array_len != b.array_len
                })
            {
                return Err("Uniform block array declarations differ");
            }
            if let Some(old) = blocks.iter().find(|v| v.name == b.name) {
                if old.row_major != b.row_major || old.members != b.members {
                    return Err("Uniform block declarations differ");
                }
            } else {
                blocks.push(b.clone())
            }
        }
        // Check the original declarations before flattening merges leaves.
        // Field order and precision are part of the structure's identity.
        for (a, b) in [(&vertex, &fragment), (&fragment, &vertex)] {
            for (key, definition) in &a.uniform_records {
                if b.uniform_records
                    .get(key)
                    .is_some_and(|other| other != definition)
                    || b.uniforms.iter().any(|u| u.name == *key)
                {
                    return Err("Uniform structure declarations differ");
                }
            }
        }
        let mut uniforms = std::mem::take(&mut vertex.uniforms);
        let mut indices = Vec::new();
        for uniform in std::mem::take(&mut fragment.uniforms) {
            if let Some(i) = uniforms.iter().position(|u| u.name == uniform.name) {
                let old = &uniforms[i];
                if old.precision != uniform.precision
                    || old.gl_type != uniform.gl_type
                    || old.array != uniform.array
                    || old.count != uniform.count
                {
                    return Err("Incompatible uniform declarations");
                }
                indices.push(i);
            } else {
                indices.push(uniforms.len());
                uniforms.push(uniform)
            }
        }
        for input in &mut fragment.output.0 {
            input.remap(&indices)
        }
        for expr in fragment.colors.iter_mut().flatten() {
            for input in &mut expr.0 {
                input.remap(&indices)
            }
        }
        for v in fragment.discard.iter_mut().chain(fragment.depth.iter_mut()) {
            v.remap(&indices)
        }
        for (slot, _) in &mut fragment.ordered_samplers {
            *slot = indices[*slot];
        }
        for l in &mut fragment.lookups {
            l.slot = indices[l.slot];
            l.lod.remap(&indices);
            for gradient in l.gradients.iter_mut().flatten() {
                for input in &mut gradient.0 {
                    input.remap(&indices)
                }
            }
            for input in &mut l.coord.0 {
                input.remap(&indices)
            }
        }
        // Keep storage and the compiled register mappings intact, including
        // copies of entire records passed by value. Reflect only the prefix
        // through the highest sampler element read by either linked stage.
        for uniform in &mut uniforms {
            if uniform.kind == Kind::Sampler {
                uniform.count = 0;
            }
        }
        for (slot, element) in vertex.sampled_units().chain(fragment.sampled_units()) {
            uniforms[slot].count = uniforms[slot].count.max(element + 1);
        }
        Ok(Self {
            locations,
            feedback: Vec::new(),
            separate: false,
            blocks,
            vertex,
            fragment,
            uniforms,
        })
    }
}

// Flatten std140 records to the leaf names exposed by getUniformIndices.
// Record alignment and array stride are rounded up to a vec4.
#[derive(Clone, PartialEq)]
struct UniformRecord {
    name: String,
    count: Option<usize>,
    members: Vec<Member>,
}
#[derive(Default)]
struct Layout {
    size: usize,
    members: Vec<Member>,
    records: Vec<(String, String)>,
}

const DEPTH_FIELDS: [&str; 3] = ["near", "far", "diff"];
const DEPTH_TYPE: &str = "gl_DepthRangeParameters";

// ESSL 3.00 §7.3. The built-in is a nominal structure, including when
// used as a function argument, a local copy or a field of another record.
fn depth_layout(row_major: bool) -> Layout {
    Layout {
        size: 16,
        records: Vec::new(),
        members: DEPTH_FIELDS
            .into_iter()
            .enumerate()
            .map(|(i, field)| Member {
                enclosing: Vec::new(),
                name: field.into(),
                precision: 3,
                offset: i * 4,
                width: 1,
                cols: 1,
                kind: Kind::Float,
                gl_type: 0x1406,
                count: 1,
                array_stride: 0,
                matrix_stride: 0,
                row_major,
            })
            .collect(),
    }
}

impl Lookups {
    fn register_fields(&mut self, name: &str, record: &Layout) {
        if record.members.iter().all(|m| m.cols == 1) {
            let mut fields = Vec::new();
            for m in &record.members {
                if let Some(base) = m.name.strip_suffix("[0]") {
                    for i in 0..m.count {
                        fields.push((format!("{base}[{i}]"), m.width))
                    }
                } else {
                    fields.push((m.name.clone(), m.width))
                }
            }
            self.fields.insert(name.into(), fields);
        }
    }
}

fn identifier(name: &str) -> bool {
    valid_token(name)
        && !matches!(
            name,
            "attribute"
                | "const"
                | "uniform"
                | "varying"
                | "break"
                | "continue"
                | "do"
                | "for"
                | "while"
                | "if"
                | "else"
                | "in"
                | "out"
                | "inout"
                | "float"
                | "int"
                | "void"
                | "bool"
                | "true"
                | "false"
                | "lowp"
                | "mediump"
                | "highp"
                | "precision"
                | "invariant"
                | "discard"
                | "return"
                | "mat2"
                | "mat3"
                | "mat4"
                | "vec2"
                | "vec3"
                | "vec4"
                | "ivec2"
                | "ivec3"
                | "ivec4"
                | "bvec2"
                | "bvec3"
                | "bvec4"
                | "sampler2D"
                | "samplerCube"
                | "struct"
                | "asm"
                | "class"
                | "union"
                | "enum"
                | "typedef"
                | "template"
                | "this"
                | "packed"
                | "goto"
                | "switch"
                | "default"
                | "inline"
                | "noinline"
                | "volatile"
                | "public"
                | "static"
                | "extern"
                | "external"
                | "interface"
                | "flat"
                | "long"
                | "short"
                | "double"
                | "half"
                | "fixed"
                | "unsigned"
                | "superp"
                | "input"
                | "output"
                | "hvec2"
                | "hvec3"
                | "hvec4"
                | "dvec2"
                | "dvec3"
                | "dvec4"
                | "fvec2"
                | "fvec3"
                | "fvec4"
                | "sampler1D"
                | "sampler3D"
                | "sampler1DShadow"
                | "sampler2DShadow"
                | "sampler2DRect"
                | "sampler3DRect"
                | "sampler2DRectShadow"
                | "sizeof"
                | "cast"
                | "namespace"
                | "using"
        )
}

fn valid_token(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1024
        && !name.starts_with("gl_")
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

// A WebGL 2 context can compile either language version. Only the
// source version reserves the additional ES 3.00 types and qualifiers.
fn language_identifier(name: &str, es3: bool) -> bool {
    identifier(name)
        && !(es3
            && (matches!(
                name,
                "uint"
                    | "uvec2"
                    | "uvec3"
                    | "uvec4"
                    | "layout"
                    | "smooth"
                    | "centroid"
                    | "case"
                    | "noperspective"
                    | "patch"
                    | "sample"
                    | "subroutine"
                    | "common"
                    | "partition"
                    | "active"
                    | "resource"
                    | "atomic_uint"
                    | "filter"
                    | "image1D"
                    | "image2D"
                    | "image3D"
                    | "imageCube"
                    | "iimage1D"
                    | "iimage2D"
                    | "iimage3D"
                    | "iimageCube"
                    | "uimage1D"
                    | "uimage2D"
                    | "uimage3D"
                    | "uimageCube"
                    | "image1DArray"
                    | "image2DArray"
                    | "iimage1DArray"
                    | "iimage2DArray"
                    | "uimage1DArray"
                    | "uimage2DArray"
                    | "image1DShadow"
                    | "image2DShadow"
                    | "image1DArrayShadow"
                    | "image2DArrayShadow"
                    | "imageBuffer"
                    | "iimageBuffer"
                    | "uimageBuffer"
                    | "sampler1DArray"
                    | "sampler1DArrayShadow"
                    | "isampler1D"
                    | "isampler1DArray"
                    | "usampler1D"
                    | "usampler1DArray"
                    | "isampler2DRect"
                    | "usampler2DRect"
                    | "samplerBuffer"
                    | "isamplerBuffer"
                    | "usamplerBuffer"
                    | "sampler2DMS"
                    | "isampler2DMS"
                    | "usampler2DMS"
                    | "sampler2DMSArray"
                    | "isampler2DMSArray"
                    | "usampler2DMSArray"
                    | "coherent"
                    | "restrict"
                    | "readonly"
                    | "writeonly"
                    | "row_major"
                    | "mat2x2"
                    | "mat2x3"
                    | "mat2x4"
                    | "mat3x2"
                    | "mat3x3"
                    | "mat3x4"
                    | "mat4x2"
                    | "mat4x3"
                    | "mat4x4"
            ) || sampler_type(name, true).is_some()))
}

fn precision_level(token: &str) -> Option<u8> {
    match token {
        "lowp" => Some(1),
        "mediump" => Some(2),
        "highp" => Some(3),
        _ => None,
    }
}

enum LayoutKind {
    Structure,
    UniformBlock,
}

// The opening parenthesis was consumed by the caller. Each qualifier
// overrides only its own setting, in source order (GLSL ES 3.00 §4.3.8.3).
fn uniform_layout(t: &mut Tokens<'_>, mut row_major: bool, member: bool) -> Result<bool> {
    loop {
        match t.next()? {
            "row_major" => row_major = true,
            "column_major" => row_major = false,
            "std140" if !member => (),
            _ => return Err("Invalid uniform layout"),
        }
        match t.next()? {
            ")" => return Ok(row_major),
            "," => (),
            _ => return Err("Invalid layout separator"),
        }
    }
}

fn layout_location(t: &mut Tokens<'_>) -> Result<usize> {
    t.expect("location")?;
    t.expect("=")?;
    let literal = t.next()?;
    if !literal.starts_with("0x")
        && !literal.starts_with("0X")
        && !literal.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Expected integer location");
    }
    let n = numeric_literal(literal)?;
    t.expect(")")?;
    Ok(n as usize)
}

fn parse_layout(
    t: &mut Tokens<'_>,
    types: &HashMap<String, Layout>,
    row_types: &HashMap<String, Layout>,
    default_precision: [u8; 2],
    extent: impl Fn(&mut Tokens<'_>) -> Result<usize>,
    order: (LayoutKind, bool),
    es3: bool,
) -> Result<Layout> {
    let (kind, default_row_major) = order;
    let mut layout = Layout::default();
    let mut names = std::collections::HashSet::new();
    t.expect("{")?;
    while t.peek()? != "}" {
        let mut ty = t.next()?;
        let row_major = if matches!(kind, LayoutKind::UniformBlock) && ty == "layout" {
            t.expect("(")?;
            let row = uniform_layout(t, default_row_major, true)?;
            ty = t.next()?;
            row
        } else {
            default_row_major
        };
        if matches!(kind, LayoutKind::UniformBlock) && ty == "uniform" {
            ty = t.next()?;
        }
        let precision = precision_level(ty).unwrap_or(0);
        if precision != 0 {
            ty = t.next()?
        }
        // An array specifier on the type applies to every declarator.
        // An array specifier on the name applies only to that member.
        let type_count = if es3 && t.peek()? == "[" {
            Some(extent(t)?)
        } else {
            None
        };
        loop {
            let name = t.next()?;
            if !language_identifier(name, es3) || !names.insert(name) {
                return Err("Invalid block member");
            }
            let size = if t.peek()? == "[" {
                if type_count.is_some() {
                    return Err("Arrays of arrays are not allowed");
                }
                Some(extent(t)?)
            } else {
                type_count
            };
            let array = size.is_some();
            let count = size.unwrap_or(1);
            if let Some(record) = (if row_major { row_types } else { types }).get(ty) {
                layout.size = layout.size.next_multiple_of(16);
                if count == 0 || count > (BLOCK_BYTES - layout.size) / record.size {
                    return Err("Invalid record count");
                }
                let type_name = std::sync::Arc::<str>::from(ty);
                for i in 0..count {
                    let prefix = if array {
                        format!("{name}[{i}]")
                    } else {
                        name.to_owned()
                    };
                    layout.records.push((prefix.clone(), ty.to_owned()));
                    for field in &record.members {
                        let path = format!("{prefix}.{}", field.name);
                        if path.len() > 2048 {
                            return Err("Member name too long");
                        }
                        let mut member = field.clone();
                        member.name = path;
                        member.offset += layout.size;
                        member.enclosing.push(type_name.clone());
                        layout.members.push(member);
                    }
                    layout.size += record.size;
                }
            } else {
                let u = Uniform::new(name, ty, false, 1, true)?;
                if count == 0
                    || count > BLOCK_BYTES / 16
                    || u.kind == Kind::Sampler && sampler_type(ty, es3).is_none()
                {
                    return Err("Invalid uniform block member");
                }
                let matrix = u.cols > 1;
                let align = if array || matrix || u.rows >= 3 {
                    16
                } else {
                    u.rows * 4
                };
                layout.size = layout.size.next_multiple_of(align);
                let stride = if matrix || array {
                    16 * if matrix && row_major { u.rows } else { u.cols }
                } else {
                    u.rows * 4
                };
                layout.members.push(Member {
                    enclosing: Vec::new(),
                    name: if array {
                        format!("{name}[0]")
                    } else {
                        name.into()
                    },
                    offset: layout.size,
                    precision: if u.kind == Kind::Bool {
                        0
                    } else if precision == 0 {
                        default_precision[usize::from(u.kind != Kind::Float)]
                    } else {
                        precision
                    },
                    width: u.rows,
                    cols: u.cols,
                    kind: u.kind,
                    gl_type: u.gl_type,
                    count,
                    array_stride: if array { stride } else { 0 },
                    row_major,
                    matrix_stride: if matrix { 16 } else { 0 },
                });
                layout.size += stride * count;
            }
            if layout.size > BLOCK_BYTES {
                return Err("Uniform block too large");
            }
            if t.peek()? != "," {
                break;
            }
            t.next()?;
        }
        t.expect(";")?;
    }
    t.expect("}")?;
    if layout.size == 0 {
        return Err("Empty record");
    }
    layout.size = layout.size.next_multiple_of(16);
    Ok(layout)
}

fn channels(width: usize, fields: &str) -> Result<Vec<usize>> {
    if fields.is_empty() || fields.len() > 4 {
        return Err("Invalid swizzle");
    }
    let alphabet = ["xyzw", "rgba", "stpq"]
        .into_iter()
        .find(|set| fields.chars().all(|c| set.contains(c)))
        .ok_or("Invalid swizzle")?;
    fields
        .chars()
        .map(|c| {
            alphabet
                .find(c)
                .filter(|i| *i < width)
                .ok_or("Swizzle out of range")
        })
        .collect()
}
fn swizzle(src: &[Input], fields: &str) -> Result<Vec<Input>> {
    Ok(channels(src.len(), fields)?
        .into_iter()
        .map(|i| src[i].clone())
        .collect())
}
fn hex_prefix(s: &str) -> bool {
    s.starts_with("0x") || s.starts_with("0X")
}
fn strip_float_suffix(value: &str, es3: bool) -> &str {
    value
        .strip_suffix(['f', 'F'])
        .filter(|s| {
            es3 && !hex_prefix(s)
                && s.contains(['.', 'e', 'E'])
                && s.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        })
        .unwrap_or(value)
}
fn numeric_literal(token: &str) -> Result<f64> {
    if let Some(raw) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        return u32::from_str_radix(raw, 16)
            .map(f64::from)
            .map_err(|_| "Invalid hexadecimal literal");
    }
    let value =
        if token.len() > 1 && token.starts_with('0') && token.bytes().all(|b| b.is_ascii_digit()) {
            f64::from(u32::from_str_radix(token, 8).map_err(|_| "Invalid octal literal")?)
        } else {
            token
                .parse::<f64>()
                .map_err(|_| "Unknown GLSL expression")?
        };
    // Floating literals can overflow even the host parser's f64 range.
    // Preserve signed infinity, but never accept special values spelled
    // as identifiers or an overflowing integer literal.
    if !value.is_finite()
        && !(value.is_infinite()
            && token.contains(['.', 'e', 'E'])
            && token.bytes().any(|b| b.is_ascii_digit()))
    {
        return Err("Invalid literal");
    }
    Ok(value)
}

#[derive(Default)]
struct Tokens<'a>(&'a str);
impl<'a> Tokens<'a> {
    fn next(&mut self) -> Result<&'a str> {
        loop {
            let s = self.0.trim_start();
            if let Some(comment) = s.strip_prefix("//") {
                self.0 = comment.split_once('\n').map_or("", |(_, rest)| rest);
            } else if let Some(comment) = s.strip_prefix("/*") {
                self.0 = comment.split_once("*/").ok_or("Unclosed comment")?.1;
            } else {
                let n = s
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
                    .count();
                // A sign belongs to a decimal exponent, but never to an
                // identifier ending in e (e.g. scale-1.0).
                let n = if !hex_prefix(s)
                    && s[..n].ends_with(['e', 'E'])
                    && s[..n]
                        .trim_start_matches('.')
                        .starts_with(|c: char| c.is_ascii_digit())
                    && s[n..].starts_with(['+', '-'])
                {
                    n + 1
                        + s[n + 1..]
                            .bytes()
                            .take_while(u8::is_ascii_alphanumeric)
                            .count()
                } else if n == 0 && !s.is_empty() {
                    1
                } else {
                    n
                };
                self.0 = &s[n..];
                return Ok(&s[..n]);
            }
        }
    }
    fn expect(&mut self, token: &str) -> Result<()> {
        if self.next()? == token {
            Ok(())
        } else {
            Err("Unexpected GLSL token")
        }
    }
    fn peek(&self) -> Result<&'a str> {
        Tokens(self.0).next()
    }
    fn record_call(&mut self, function: &str) -> Result<String> {
        let mut arg = self.next()?.to_owned();
        if self.peek()? == "[" {
            self.next()?;
            let index = self
                .next()?
                .parse::<usize>()
                .map_err(|_| "Expected array index")?;
            self.expect("]")?;
            arg = format!("{arg}[{index}]");
        }
        self.expect(")")?;
        Ok(format!("{function}({arg})"))
    }
    fn expression(
        &mut self,
        vars: &HashMap<String, Vec<Input>>,
        es3: bool,
        min: u8,
        depth: u8,
        uniforms: &[Uniform],
        lookups: &mut Lookups,
    ) -> Result<Vec<Input>> {
        let v = self.operand(vars, es3, min, depth, uniforms, lookups)?;
        if matches!(v.as_slice(), [Input::Matrix(..)]) {
            return Err("Expected scalar or vector");
        }
        Ok(v)
    }
    fn operand(
        &mut self,
        vars: &HashMap<String, Vec<Input>>,
        es3: bool,
        min: u8,
        depth: u8,
        uniforms: &[Uniform],
        lookups: &mut Lookups,
    ) -> Result<Vec<Input>> {
        if depth > 24 {
            return Err("Expression too deep");
        }
        let token = self.next()?;
        let indexed;
        let mut uniform_value = None;
        let token = if es3 && self.peek()? == "[" && !vars.contains_key(token) {
            if let Some((slot, u)) = uniforms
                .iter()
                .enumerate()
                .find(|(_, u)| u.name == token && u.array && u.kind != Kind::Sampler)
            {
                self.next()?;
                let mut sub = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
                self.expect("]")?;
                if sub.len() != 1 {
                    return Err("Expected scalar uniform index");
                }
                let index = sub.remove(0);
                let element = if let Some(n) = index.constant() {
                    if !(0.0..u.count as f64).contains(&n) || n.fract() != 0. {
                        return Err("Invalid uniform subscript");
                    }
                    Some(n as usize)
                } else {
                    None
                };
                let component = |k| match element {
                    Some(i) => Input::Uniform(slot, i * u.width() + k),
                    None => Input::UniformElement(slot, k, Box::new(index.clone())),
                };
                uniform_value = Some(if u.cols > 1 {
                    arithmetic::matrix(u.cols, u.rows, |c, r| component(c * u.rows + r))
                } else {
                    (0..u.rows).map(component).collect()
                });
                token
            } else {
                // Uniform block arrays and their nested records use flat
                // names. Stop at a leaf so a remaining vector or matrix
                // subscript can still be evaluated at draw time.
                let mut path = token.to_owned();
                while self.peek()? == "[" && !vars.contains_key(&path) {
                    let index = self.index()?;
                    path.push_str(&format!("[{index}]"));
                    if self.peek()?.starts_with('.') {
                        path.push_str(self.next()?);
                    }
                    if path.len() > 4096 {
                        return Err("Block member path too long");
                    }
                }
                indexed = path;
                indexed.as_str()
            }
        } else {
            token
        };
        let mut math_kind = None;
        let mut result = if let Some(value) = uniform_value {
            value
        } else if es3 && matches!(token, "true" | "false") {
            vec![Input::Number(if token == "true" { 1. } else { 0. })]
        } else if es3 && lookups.records.contains_key(token) {
            lookups.read_element(vars, token, &lookups.records[token])?
        } else if es3 && lookups.arrays.contains_key(token) {
            let (ty, count) = &lookups.arrays[token];
            let mut elements = Vec::new();
            for i in 0..*count {
                elements.extend(lookups.read_element(vars, &format!("{token}[{i}]"), ty)?);
            }
            elements
        } else if es3 && textures::builtin(token) && self.peek()? == "(" {
            self.texture_call(token, vars, depth, uniforms, lookups)?
        } else if es3 && token == "+" {
            self.operand(vars, es3, 3, depth + 1, uniforms, lookups)?
        } else if es3 && token == "!" {
            let mut v = self.expression(vars, es3, 3, depth + 1, uniforms, lookups)?;
            compatible(lookups.kind, Some(Kind::Bool))?;
            if v.len() != 1 {
                return Err("Expected scalar boolean");
            }
            math_kind = Some(Kind::Bool);
            vec![Input::Binary(
                b'=',
                Box::new((v.remove(0), Input::Number(0.))),
            )]
        } else if es3 && (token == "-" || token == "~" && lookups.es3) {
            let operand = self.expression(vars, es3, 3, depth + 1, uniforms, lookups)?;
            let integer = matches!(lookups.kind, Some(Kind::Uint | Kind::Int));
            if token == "~" && !integer || lookups.kind == Some(Kind::Bool) {
                return Err("Invalid unary operand");
            }
            let unsigned = lookups.kind == Some(Kind::Uint);
            operand
                .into_iter()
                .map(|v| {
                    // Complement is -1 - x in two's-complement arithmetic.
                    let base = if token == "~" { -1. } else { 0. };
                    let value = match v {
                        Input::Number(x) => Input::Number(base - x),
                        _ => Input::Binary(b'-', Box::new((Input::Number(base), v))),
                    };
                    if integer && (unsigned || token == "~") {
                        Input::Integer(Box::new(value), unsigned)
                    } else {
                        value
                    }
                })
                .collect()
        } else if es3
            && token.starts_with("mat")
            && token.as_bytes().get(3).is_some_and(u8::is_ascii_digit)
            && self.peek()? == "("
        {
            let ty = Uniform::new("", token, false, 1, lookups.es3)?;
            if ty.cols < 2 {
                return Err("Invalid matrix type");
            }
            self.expect("(")?;
            let mut items = Vec::new();
            loop {
                if items.len() >= ty.width() {
                    return Err("Unused matrix argument");
                }
                let arg = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
                if let [Input::Matrix(cols, values)] = arg.as_slice() {
                    if !items.is_empty() || self.peek()? != ")" {
                        return Err("Matrix conversion takes one argument");
                    }
                    let rows = values.len() / cols;
                    for c in 0..ty.cols {
                        for r in 0..ty.rows {
                            items.push(if c < *cols && r < rows {
                                values[c * rows + r].clone()
                            } else {
                                Input::Number(if c == r { 1. } else { 0. })
                            });
                        }
                    }
                } else {
                    if arg.len() > 4 {
                        return Err("Invalid matrix argument");
                    }
                    items.extend(arg);
                }
                if self.peek()? != "," {
                    break;
                }
                self.next()?;
            }
            self.expect(")")?;
            if items.len() == 1 {
                arithmetic::matrix(ty.cols, ty.rows, |c, r| {
                    if c == r {
                        items[0].clone()
                    } else {
                        Input::Number(0.)
                    }
                })
            } else if items.len() >= ty.width() {
                items.truncate(ty.width());
                vec![Input::Matrix(ty.cols, items)]
            } else {
                return Err("Not enough matrix elements");
            }
        } else if lookups.es3
            && matches!(
                token,
                "dFdx"
                    | "dFdy"
                    | "fwidth"
                    | "floatBitsToInt"
                    | "floatBitsToUint"
                    | "intBitsToFloat"
                    | "uintBitsToFloat"
                    | "isnan"
                    | "isinf"
            )
        {
            use math::Op;
            let (op, from, to) = match token {
                "floatBitsToInt" => (Op::FloatBits(false), Kind::Float, Kind::Int),
                "floatBitsToUint" => (Op::FloatBits(true), Kind::Float, Kind::Uint),
                "intBitsToFloat" => (Op::BitsFloat(false), Kind::Int, Kind::Float),
                "uintBitsToFloat" => (Op::BitsFloat(true), Kind::Uint, Kind::Float),
                "isnan" => (Op::IsNan, Kind::Float, Kind::Bool),
                "isinf" => (Op::IsInf, Kind::Float, Kind::Bool),
                _ if lookups.vertex => return Err("Derivatives require a fragment shader"),
                _ => (
                    Op::Derivative(match token {
                        "dFdx" => 0,
                        "dFdy" => 1,
                        _ => 2,
                    }),
                    Kind::Float,
                    Kind::Float,
                ),
            };
            self.expect("(")?;
            let arg = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(")")?;
            compatible(lookups.kind, Some(from))?;
            math_kind = Some(to);
            arg.into_iter()
                .map(|x| Input::Math(op, Box::new([x])))
                .collect()
        } else if es3 && self.peek()? == "(" && math::Op::named(token, lookups.es3).is_some() {
            self.next()?;
            let mut args = Vec::new();
            loop {
                args.push(self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?);
                compatible(math_kind, lookups.kind)?;
                math_kind = math_kind.or(lookups.kind);
                if self.peek()? != "," {
                    break;
                }
                if args.len() == 3 {
                    return Err("Too many arguments");
                }
                self.next()?;
            }
            self.expect(")")?;
            math::Op::named(token, lookups.es3)
                .unwrap()
                .lower(args, math_kind, lookups.es3)?
        } else if lookups.es3 && matches!(token, "determinant" | "inverse" | "transpose") {
            self.expect("(")?;
            let a = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(")")?;
            math_kind = Some(Kind::Float);
            math::matrix_call(token, &a)?
        } else if lookups.es3 && token == "outerProduct" {
            self.expect("(")?;
            let a = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            compatible(lookups.kind, Some(Kind::Float))?;
            self.expect(",")?;
            let b = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            compatible(lookups.kind, Some(Kind::Float))?;
            self.expect(")")?;
            if !(2..=4).contains(&a.len()) || !(2..=4).contains(&b.len()) {
                return Err("Expected two vectors");
            }
            math_kind = Some(Kind::Float);
            arithmetic::matrix(b.len(), a.len(), |c, r| {
                Input::Binary(b'*', Box::new((a[r].clone(), b[c].clone())))
            })
        } else if es3 && self.peek()? == "(" && matches!(token, "all" | "any" | "not") {
            self.expect("(")?;
            let a = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(")")?;
            compatible(lookups.kind, Some(Kind::Bool))?;
            if !(2..=4).contains(&a.len()) {
                return Err("Expected boolean vector");
            }
            math_kind = Some(Kind::Bool);
            if token == "not" {
                a.into_iter()
                    .map(|x| Input::Binary(b'=', Box::new((x, Input::Number(0.)))))
                    .collect()
            } else {
                let op = if token == "all" { b'*' } else { b'+' };
                let sum = a
                    .into_iter()
                    .reduce(|a, b| Input::Binary(op, Box::new((a, b))))
                    .unwrap();
                vec![Input::Binary(b'!', Box::new((sum, Input::Number(0.))))]
            }
        } else if es3 && self.peek()? == "(" && token == "matrixCompMult" {
            self.expect("(")?;
            let a = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(",")?;
            let b = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(")")?;
            let ([Input::Matrix(c, x)], [Input::Matrix(d, y)]) = (a.as_slice(), b.as_slice())
            else {
                return Err("Expected matrices");
            };
            if c != d || x.len() != y.len() {
                return Err("Incompatible matrices");
            }
            math_kind = Some(Kind::Float);
            vec![Input::Matrix(
                *c,
                x.iter()
                    .cloned()
                    .zip(y.iter().cloned())
                    .map(|pair| Input::Binary(b'*', Box::new(pair)))
                    .collect(),
            )]
        } else if es3
            && self.peek()? == "("
            && !lookups.functions.contains_key(token)
            && matches!(
                token,
                "lessThan"
                    | "lessThanEqual"
                    | "greaterThan"
                    | "greaterThanEqual"
                    | "equal"
                    | "notEqual"
            )
        {
            self.expect("(")?;
            let a = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            let ty = lookups.kind;
            self.expect(",")?;
            let b = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(")")?;
            compatible(ty, lookups.kind)?;
            let op = match token {
                "lessThan" => b'<',
                "lessThanEqual" => b'l',
                "greaterThan" => b'>',
                "greaterThanEqual" => b'g',
                "equal" => b'=',
                _ => b'!',
            };
            if a.len() != b.len()
                || !(2..=4).contains(&a.len())
                || ty.or(lookups.kind) == Some(Kind::Bool) && !matches!(op, b'=' | b'!')
            {
                return Err("Invalid vector comparison");
            }
            math_kind = Some(Kind::Bool);
            arithmetic::binary(op, a, b)?
        } else if es3
            && self.peek()? == "("
            && matches!(
                token,
                "dot" | "cross" | "reflect" | "faceforward" | "refract"
            )
        {
            self.expect("(")?;
            let mut argument = |t: &mut Self| -> Result<Vec<Input>> {
                let v = t.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
                compatible(lookups.kind, Some(Kind::Float))?;
                Ok(v)
            };
            let a = argument(self)?;
            self.expect(",")?;
            let b = argument(self)?;
            let reference = if matches!(token, "faceforward" | "refract") {
                self.expect(",")?;
                Some(argument(self)?)
            } else {
                None
            };
            self.expect(")")?;
            math_kind = Some(Kind::Float);
            math::geometry(token, &a, &b, reference.as_deref())?
        } else if es3 && self.peek()? == "(" && matches!(token, "normalize" | "distance" | "length")
        {
            self.expect("(")?;
            let mut v = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            if v.len() > 4 {
                return Err("Expected scalar or vector");
            }
            if token == "distance" {
                self.expect(",")?;
                let rhs = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
                if v.len() != rhs.len() {
                    return Err("Invalid distance operands");
                }
                v = arithmetic::binary(b'-', v, rhs)?;
            }
            self.expect(")")?;
            let length_squared = v
                .iter()
                .map(|x| Input::Binary(b'*', Box::new((x.clone(), x.clone()))))
                .reduce(|a, b| Input::Binary(b'+', Box::new((a, b))))
                .ok_or("Expected vector")?;
            let length = Input::Binary(b'q', Box::new((length_squared, Input::Number(0.))));
            if token == "normalize" {
                v.into_iter()
                    .map(|x| Input::Binary(b'/', Box::new((x, length.clone()))))
                    .collect()
            } else {
                vec![length]
            }
        } else if es3 && self.peek()? == "(" && lookups.sampler_helpers.contains_key(token) {
            let helper = &lookups.sampler_helpers[token];
            math_kind = Some(helper.kind);
            helper.call(self, uniforms, &mut lookups.entries)?
        } else if es3 && self.peek()? == "(" && lookups.functions.contains_key(token) {
            self.next()?;
            let mut args = Vec::new();
            for (index, (kind, cols, rows)) in lookups.functions[token]
                .params
                .clone()
                .into_iter()
                .enumerate()
            {
                if index > 0 {
                    self.expect(",")?;
                }
                let mut arg = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
                compatible(Some(kind), lookups.kind)?;
                if arithmetic::shape(&arg) != (cols, rows) {
                    return Err("Incorrect argument shape");
                }
                if cols > 1 {
                    let Input::Matrix(_, entries) = arg.remove(0) else {
                        return Err("Expected matrix");
                    };
                    args.extend(entries);
                } else {
                    args.extend(arg);
                }
            }
            self.expect(")")?;
            lookups.functions[token].apply(&args)?
        } else if es3 && self.peek()? == "(" && vars.contains_key(&format!("{token}()")) {
            self.next()?;
            let key = self.record_call(token)?;
            vars.get(&key).ok_or("Incompatible argument")?.clone()
        } else if let Some(v) = vars.get(token) {
            if let Some(updates) = &mut lookups.updates {
                let previous = updates
                    .get(token)
                    .map_or_else(|| v.clone(), |x| vec![x.clone()]);
                let mut scan = Tokens(self.0);
                let op = scan.next()?;
                if matches!(op, "+" | "-")
                    && scan.peek()? == op
                    && self
                        .0
                        .trim_start()
                        .starts_with(if op == "+" { "++" } else { "--" })
                {
                    if previous.len() != 1
                        || !matches!(
                            lookups.local_kinds.get(token),
                            Some(Kind::Int | Kind::Float | Kind::Uint)
                        )
                    {
                        return Err("Invalid postfix operand");
                    }
                    self.next()?;
                    self.next()?;
                    let x = previous[0].clone();
                    if x.cost() > 256 {
                        return Err("Too many postfix operations");
                    }
                    updates.insert(
                        token.to_owned(),
                        Input::Binary(op.as_bytes()[0], Box::new((x, Input::Number(1.)))),
                    );
                }
                previous
            } else {
                v.clone()
            }
        } else if let Some((name, fields)) = token
            .rsplit_once('.')
            .filter(|(name, _)| vars.contains_key(*name))
        {
            let src = &vars[name];
            if arithmetic::shape(src).0 > 1 {
                return Err("Cannot swizzle a matrix");
            }
            swizzle(src, fields)?
        } else if token == "vec4"
            || es3
                && matches!(
                    token,
                    "vec2"
                        | "bvec2"
                        | "bvec3"
                        | "bvec4"
                        | "bool"
                        | "vec3"
                        | "float"
                        | "ivec2"
                        | "ivec3"
                        | "ivec4"
                        | "uvec2"
                        | "uvec3"
                        | "uvec4"
                )
        {
            let size = match token {
                "float" | "bool" => 1,
                "vec2" | "ivec2" | "uvec2" | "bvec2" => 2,
                "vec3" | "ivec3" | "uvec3" | "bvec3" => 3,
                _ => 4,
            };
            self.expect("(")?;
            let mut components = Vec::new();
            loop {
                if components.len() >= size {
                    return Err("Unused vector argument");
                }
                let mut arg = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
                if token.starts_with("ivec") || token.starts_with("uvec") {
                    arg = arg
                        .into_iter()
                        .map(|v| v.before_integer_cast(lookups.kind))
                        .collect();
                }
                if let [Input::Matrix(_, values)] = arg.as_mut_slice() {
                    components.append(values);
                } else {
                    if arg.len() > 4 {
                        return Err("Invalid vector argument");
                    }
                    components.extend(arg);
                }
                if self.peek()? != "," {
                    break;
                }
                self.next()?;
            }
            self.expect(")")?;
            if !es3 && components.len() > size {
                return Err("Too many components");
            }
            components.truncate(size);
            if components.len() == 1 {
                components.resize(size, components[0].clone())
            }
            if components.len() != size {
                return Err("Incorrect vector size");
            }
            if token.starts_with('b') {
                components
                    .into_iter()
                    .map(|v| Input::Binary(b'!', Box::new((v, Input::Number(0.)))))
                    .collect()
            } else if token.starts_with("ivec") || token.starts_with("uvec") {
                let unsigned = token.starts_with('u');
                components
                    .into_iter()
                    .map(|v| Input::Integer(Box::new(v), unsigned))
                    .collect()
            } else {
                components
            }
        } else if es3 && matches!(token, "int" | "uint") {
            self.expect("(")?;
            let mut operand = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect(")")?;
            // A scalar constructor takes the first component of a vector.
            if operand.is_empty() || operand.len() > 4 {
                return Err("Expected scalar or vector operand");
            }
            vec![Input::Integer(
                Box::new(operand.remove(0).before_integer_cast(lookups.kind)),
                token == "uint",
            )]
        } else if es3 && token == "(" {
            let mut v = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
            while !lookups.es3 && self.peek()? == "," {
                self.next()?;
                v = self.operand(vars, es3, 0, depth + 1, uniforms, lookups)?;
            }
            self.expect(")")?;
            v
        } else {
            let (sign, value) = if token == "-" {
                (-1., self.next()?)
            } else {
                (1., token)
            };
            let value = strip_float_suffix(value, lookups.es3);
            let number = numeric_literal(
                value
                    .strip_suffix('u')
                    .filter(|s| es3 && s.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or(value),
            )?;
            if !es3 && !(number as f32).is_finite() {
                return Err("Invalid literal");
            }
            vec![Input::Number(sign * number)]
        };
        if !es3 {
            return Ok(result);
        }
        for _ in 0..2 {
            if self.peek()? != "[" {
                break;
            }
            self.expect("[")?;
            let index = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            self.expect("]")?;
            let [i] = index.as_slice() else {
                return Err("Expected scalar index");
            };
            result = arithmetic::indexed(&result, i)?;
        }
        if arithmetic::shape(&result).0 > 1 && self.peek()?.starts_with('.') {
            return Err("Cannot swizzle a matrix");
        }
        if self.peek()?.starts_with('.') {
            result = swizzle(&result, &self.next()?[1..])?
        }
        let mut kind = match token {
            "(" | "-" | "+" | "~" => lookups.kind,
            name if lookups.functions.contains_key(name) => lookups.functions[name].output_kind,
            _ => math_kind.or_else(|| operand_kind(token)).or_else(|| {
                let base = token.split('.').next()?;
                lookups.local_kinds.get(base).copied().or_else(|| {
                    uniforms
                        .iter()
                        .find(|u| u.name == base && u.kind != Kind::Sampler)
                        .map(|u| u.kind)
                })
            }),
        };
        // Limit both nesting and the length of left-associative operator chains.
        for _ in 0..24 {
            let op = self.peek()?;
            let prec = match op {
                "+" | "-" => 1,
                "*" | "/" => 2,
                "%" if lookups.es3 => 2,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.next()?;
            let rhs = self.operand(vars, es3, prec + 1, depth + 1, uniforms, lookups)?;
            compatible(kind, lookups.kind)?;
            kind = kind.or(lookups.kind);
            if kind == Some(Kind::Bool) || op == "%" && kind == Some(Kind::Float) {
                return Err("Invalid arithmetic operand type");
            }
            result = arithmetic::binary(op.as_bytes()[0], result, rhs)?;
            // Retain the arithmetic type when a later constructor or
            // assignment reads the result as a float. Evaluating the tree
            // in f32 first would lose integer division and 32-bit wrapping.
            if lookups.es3 && matches!(kind, Some(Kind::Int | Kind::Uint)) {
                result = result
                    .into_iter()
                    .map(|v| Input::Integer(Box::new(v), kind == Some(Kind::Uint)))
                    .collect();
            }
            if arithmetic::cost(&result) > 4096 {
                return Err("Oversized arithmetic expression");
            }
        }
        if arithmetic::shape(&result).0 > 1 {
            if arithmetic::cost(&result) > 4096 {
                return Err("Oversized matrix expression");
            }
            lookups.kind = kind;
            return Ok(result);
        }
        if min == 0 && matches!(self.peek()?, "<" | ">") {
            let op = self.next()?;
            let inclusive = self.peek()? == "=";
            if inclusive {
                self.next()?;
            }
            let mut rhs = self.expression(vars, es3, 1, depth + 1, uniforms, lookups)?;
            compatible(kind, lookups.kind)?;
            kind = Some(Kind::Bool);
            if result.len() != 1 || rhs.len() != 1 {
                return Err("Expected scalar comparison");
            }
            result = vec![Input::Binary(
                if inclusive {
                    if op == "<" {
                        b'l'
                    } else {
                        b'g'
                    }
                } else {
                    op.as_bytes()[0]
                },
                Box::new((result.remove(0), rhs.remove(0))),
            )];
        }
        if min == 0 && matches!(self.peek()?, "=" | "!") {
            let op = self.next()?;
            self.expect("=")?;
            if let Some(ty) = lookups.records.get(token) {
                if lookups.records.get(self.peek()?) != Some(ty) {
                    return Err("Record comparison type mismatch");
                }
            }
            if let Some(ty) = lookups.arrays.get(token) {
                if lookups.arrays.get(self.peek()?) != Some(ty) {
                    return Err("Array comparison type mismatch");
                }
            }
            let rhs = self.expression(vars, es3, 1, depth + 1, uniforms, lookups)?;
            if rhs.len() != result.len() || rhs.is_empty() {
                return Err("Comparison width mismatch");
            }
            compatible(kind, lookups.kind)?;
            kind = Some(Kind::Bool);
            let eq = arithmetic::equal(&result, &rhs);
            result = vec![if op == "=" {
                eq
            } else {
                Input::Binary(b'!', Box::new((eq, Input::Number(1.))))
            }];
        }
        if min == 0 && matches!(self.peek()?, "&" | "|" | "^") {
            let op = self.next()?;
            self.expect(op)?;
            let rhs = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            if result.len() != 1 || rhs.len() != 1 {
                return Err("Expected scalar boolean");
            }
            compatible(kind, Some(Kind::Bool))?;
            compatible(lookups.kind, Some(Kind::Bool))?;
            kind = Some(Kind::Bool);
            if op == "^" {
                result = vec![Input::Binary(
                    b'!',
                    Box::new((result.remove(0), rhs[0].clone())),
                )];
            } else {
                result = vec![Input::Select(Box::new(if op == "&" {
                    (result.remove(0), rhs[0].clone(), Input::Number(0.))
                } else {
                    (result.remove(0), Input::Number(1.), rhs[0].clone())
                }))];
            }
        }
        if min == 0 && self.peek()? == "?" {
            self.next()?;
            if result.len() != 1 {
                return Err("Expected scalar condition");
            }
            compatible(kind, Some(Kind::Bool))?;
            let yes = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            kind = lookups.kind;
            self.expect(":")?;
            let no = self.expression(vars, es3, 0, depth + 1, uniforms, lookups)?;
            compatible(kind, lookups.kind)?;
            kind = kind.or(lookups.kind);
            if yes.len() != no.len() || result[0].cost() * yes.len() > 4096 {
                return Err("Conditional width mismatch");
            }
            result = yes
                .into_iter()
                .zip(no)
                .map(|(y, n)| {
                    if matches!((&y, &n), (Input::Number(1.), Input::Number(0.)))
                        && matches!(
                            result[0],
                            Input::Binary(b'=' | b'!' | b'<' | b'>' | b'g' | b'l', _)
                        )
                    {
                        result[0].clone()
                    } else {
                        Input::Select(Box::new((result[0].clone(), y, n)))
                    }
                })
                .collect()
        }
        if result.iter().any(|x| matches!(x, Input::Matrix(..)))
            || result.iter().map(Input::cost).sum::<usize>() > 8192
        {
            return Err("Unsupported matrix use or oversized expression");
        }
        lookups.kind = kind;
        Ok(result)
    }
}

pub fn compile(source: &str, vertex: bool, second: bool) -> Result<Shader> {
    if (!second && !source.is_ascii()) || source.len() > if second { 1 << 20 } else { 64 * 1024 } {
        return Err("Invalid shader source or shader too large");
    }
    let (expanded, invariant_all) = if second {
        preprocess::preprocess(source, vertex)?
    } else {
        (std::borrow::Cow::Borrowed(source), false)
    };
    let source = expanded.as_ref();
    if !source.is_ascii() {
        return Err("Invalid shader character");
    }
    if second && source.contains("webgl_") {
        let mut scan = Tokens(source);
        loop {
            let token = scan.next()?;
            if token.is_empty() {
                break;
            }
            if token.starts_with("webgl_") || token.starts_with("_webgl_") {
                return Err("Reserved WebGL prefix");
            }
        }
    }
    let mut t = Tokens(source);
    let mut es3 = false;
    if t.peek()? == "#" {
        t.next()?;
        t.expect("version")?;
        match t.next()? {
            "300" if second && source.trim_start_matches([' ', '\t']).starts_with('#') => {
                t.expect("es")?;
                es3 = true
            }
            "100" => (),
            _ => return Err("Unsupported GLSL version"),
        }
        let line =
            t.0.split_once('\n')
                .ok_or("Expected newline after version")?;
        if !Tokens(line.0).next()?.is_empty() {
            return Err("Invalid version directive");
        }
        t = Tokens(line.1);
    }
    let mut types: HashMap<String, Layout> = HashMap::new();
    let mut row_types = HashMap::new();
    let mut records = Vec::new();
    let mut procedures = HashMap::new();
    let mut copy_out = HashMap::new();
    let mut blocks = Vec::new();
    let mut block_offset = 0;
    let mut color_widths = [4; 4];
    let mut color_types = [Kind::Float; 4];
    let mut implicit_fragment_output = false;
    let mut default_row_major = false;
    let mut fragment_names: [Option<String>; 4] = std::array::from_fn(|_| None);
    let mut colors: [Option<Expr>; 4] = std::array::from_fn(|_| None);
    let mut attributes = Vec::new();
    let mut explicit = [None; MAX_ATTRIBUTES];
    let mut integer = [None; MAX_ATTRIBUTES];
    let mut vars: HashMap<String, Vec<Input>> = HashMap::new();
    if second {
        for (name, value) in [
            ("gl_MaxVertexAttribs", MAX_ATTRIBUTES),
            ("gl_MaxVertexUniformVectors", UNIFORM_COMPONENTS / 4),
            ("gl_MaxFragmentUniformVectors", UNIFORM_COMPONENTS / 4),
            ("gl_MaxTextureImageUnits", STAGE_UNITS),
            ("gl_MaxVertexTextureImageUnits", STAGE_UNITS),
            ("gl_MaxCombinedTextureImageUnits", COMBINED_UNITS),
            ("gl_MaxDrawBuffers", 4),
        ] {
            vars.insert(name.into(), vec![Input::Number(value as f64)]);
        }
        if es3 {
            for (name, value) in [
                ("gl_MaxVertexOutputVectors", MAX_VARYINGS as f64),
                ("gl_MaxFragmentInputVectors", MAX_VARYINGS as f64),
                ("gl_MinProgramTexelOffset", -8.),
                ("gl_MaxProgramTexelOffset", 7.),
            ] {
                vars.insert(name.into(), vec![Input::Number(value)]);
            }
        } else {
            vars.insert(
                "gl_MaxVaryingVectors".into(),
                vec![Input::Number(MAX_VARYINGS as f64)],
            );
        }
        for (i, field) in DEPTH_FIELDS.iter().enumerate() {
            vars.insert(format!("gl_DepthRange.{field}"), vec![Input::DepthRange(i)]);
        }
    }
    if second && !vertex {
        vars.insert(
            "gl_PointCoord".into(),
            vec![Input::PointCoord(0), Input::PointCoord(1)],
        );
        vars.insert("gl_FrontFacing".into(), vec![Input::FrontFacing]);
        vars.insert(
            "gl_FragCoord".into(),
            (0..4).map(Input::FragCoord).collect(),
        );
    }
    let mut builtins = Vec::new();
    if es3 && vertex {
        let mut tokens = Tokens(source);
        loop {
            match tokens.next()? {
                "" => break,
                "gl_InstanceID" if !builtins.contains(&"gl_InstanceID") => {
                    builtins.push("gl_InstanceID")
                }
                "gl_VertexID" if !builtins.contains(&"gl_VertexID") => builtins.push("gl_VertexID"),
                _ => (),
            }
        }
        vars.insert("gl_InstanceID".to_owned(), vec![Input::Instance]);
        vars.insert("gl_VertexID".to_owned(), vec![Input::Vertex]);
    }
    let mut uniform_records = HashMap::new();
    let mut uniforms: Vec<Uniform> = Vec::new();
    let mut attribute_types = [0; MAX_ATTRIBUTES];
    let mut columns = [0; MAX_ATTRIBUTES];
    let mut output_layouts = HashMap::new();
    let mut matrix_outputs = HashMap::new();
    let mut invariants = std::collections::HashSet::new();
    if invariant_all {
        invariants.insert("gl_Position".to_owned());
        invariants.insert("gl_PointSize".to_owned());
    }
    let mut varying_types = HashMap::new();
    let mut varying_records = HashMap::new();
    let mut block_arrays = HashMap::new();
    let mut block_instances = std::collections::HashSet::new();
    let mut instance_arrays = HashMap::new();
    let mut varying_arrays = HashMap::new();
    let mut fragment_inputs = Vec::new();
    let mut inputs = Vec::new();
    let mut varying_kinds = HashMap::new();
    let mut outputs: Vec<(String, usize, Option<Expr>)> = Vec::new();

    let mut lookups = Lookups {
        kind: None,
        local_kinds: HashMap::new(),
        local_constants: Default::default(),
        updates: None,
        sampler_helpers: HashMap::new(),
        functions: HashMap::new(),
        fields: HashMap::new(),
        records: HashMap::new(),
        arrays: HashMap::new(),
        array_cost: 0,
        es3,
        vertex,
        entries: Vec::new(),
    };
    let mut precisions = HashMap::from([("sampler2D", 1), ("samplerCube", 1)]);
    let mut precision = vertex;
    let mut default_precision = if vertex { [3, 3] } else { [0, 2] };

    let mut flow_records = flow::Records::default();
    let mut extents = HashMap::new();
    let mut constant_kinds = HashMap::new();
    let mut readonly_aggregates = HashMap::new();
    let depth_record = second && source.contains("gl_DepthRange");
    if depth_record {
        let layout = depth_layout(false);
        lookups.register_fields(DEPTH_TYPE, &layout);
        flow_records.define(DEPTH_TYPE, &layout)?;
        types.insert(DEPTH_TYPE.into(), layout);
        row_types.insert(DEPTH_TYPE.into(), depth_layout(true));
        readonly_aggregates.insert("gl_DepthRange".into(), (DEPTH_TYPE.into(), None));
    }
    let mut ordered = false;
    let mut declarations = String::new();
    let ordered_source;
    loop {
        let mut suffix = t.0;
        let mut kind = t.next()?;
        if second && matches!(kind, "lowp" | "mediump" | "highp") {
            suffix = t.0;
            kind = t.next()?;
            if Uniform::new("", kind, false, 1, es3).is_err() {
                return Err("Invalid function precision");
            }
        }
        if second
            && (types.contains_key(kind)
                || kind == "void"
                || arrays::width(kind).is_some()
                || (kind.starts_with("mat") && Uniform::new("", kind, false, 1, es3).is_ok()))
        {
            // Bind interface variables before compiling global initializers
            // even when the declarations are interleaved in the source.
            let mut declarator = Tokens(t.0);
            if es3 {
                flow::skip_array_size(&mut declarator)?;
            }
            let mut global = Tokens(declarator.0);
            if identifier(global.next()?) && matches!(global.peek()?, ";" | "=" | "," | "[") {
                loop {
                    match global.next()? {
                        ";" => break,
                        "" | "{" | "}" => return Err("Invalid global declaration"),
                        _ => (),
                    }
                }
                if !types.is_empty()
                    || matches!(
                        global.peek()?,
                        "uniform"
                            | "attribute"
                            | "varying"
                            | "in"
                            | "out"
                            | "layout"
                            | "precision"
                            | "flat"
                            | "smooth"
                            | "centroid"
                            | "struct"
                    )
                {
                    declarations.push_str(&suffix[..suffix.len() - global.0.len()]);
                    declarations.push(' ');
                    t = global;
                    continue;
                }
            }
            if let Some(signature) = flow::take_prototype(suffix, &mut t)? {
                declarations.push_str(signature);
                declarations.push(' ');
                continue;
            }
            let sampler_records = types
                .values()
                .any(|r| r.members.iter().any(|m| m.kind == Kind::Sampler));
            // A helper definition may precede the uniform declaration. Parse
            // the interface before lowering the helper with its record type.
            if declarator.peek()? != "main" {
                let mut scan = declarator;
                scan.next()?;
                if scan.peek()? == "(" {
                    let mut braces = 0;
                    loop {
                        match scan.next()? {
                            "{" => braces += 1,
                            "}" if braces == 1 => break,
                            "}" if braces > 1 => braces -= 1,
                            "" | "}" => return Err("Invalid function body"),
                            _ => (),
                        }
                    }
                    if sampler_records || es3 || !types.is_empty() {
                        declarations.push_str(&suffix[..suffix.len() - scan.0.len()]);
                        declarations.push(' ');
                        t = scan;
                        continue;
                    }
                }
            }
            if depth_record
                || !declarations.is_empty()
                || sampler_records
                || if es3 {
                    !instance_arrays.is_empty()
                        || fragment_names
                            .iter()
                            .flatten()
                            .any(|name| name.contains('['))
                        || !varying_records.is_empty()
                        || !uniform_records.is_empty()
                        || suffix.contains("gl_FragDepth") && !vertex
                        // Matrix columns share writable storage. Keep component
                        // and indexed writes visible to subsequent shader reads.
                        || !matrix_outputs.is_empty()
                        || flow::needed(&vars, suffix, &types)?
                        || !block_arrays.is_empty() && flow::indexed_array(suffix, &block_arrays)?
                        || uniforms.iter().any(|u| u.kind == Kind::Sampler && u.array)
                        || !varying_arrays.is_empty()
                            && (suffix.contains("for")
                                || flow::indexed_array(suffix, &varying_arrays)?)
                } else {
                    !types.is_empty() || flow::legacy_control(suffix, &extents)?
                }
            {
                ordered = true;
                if declarations.is_empty() {
                    t = Tokens(suffix);
                } else {
                    ordered_source = declarations + suffix;
                    t = Tokens(&ordered_source);
                }
                break;
            }
        }
        let invariant = second && kind == "invariant";
        if invariant {
            if es3 && !vertex {
                return Err("Fragment input cannot be invariant");
            }
            kind = t.next()?;
            if !(if es3 {
                matches!(kind, "out" | "smooth" | "centroid" | "flat")
            } else {
                kind == "varying"
            }) {
                let allowed = if vertex {
                    matches!(kind, "gl_Position" | "gl_PointSize")
                        || output_layouts.contains_key(kind)
                } else {
                    matches!(
                        kind,
                        "gl_FragCoord" | "gl_PointCoord" | "gl_FragColor" | "gl_FragData"
                    ) || varying_types.contains_key(kind)
                };
                if !allowed {
                    return Err("Expected a declared varying");
                }
                t.expect(";")?;
                invariants.insert(kind.to_owned());
                continue;
            }
        }
        let flat = es3 && kind == "flat";
        let smooth = es3 && kind == "smooth";
        if flat || smooth {
            kind = t.next()?;
        }
        let centroid = es3 && kind == "centroid";
        if centroid {
            kind = t.next()?;
        }
        if (smooth || flat || centroid) && kind != if vertex { "out" } else { "in" } {
            return Err("Invalid interpolation qualifier");
        }
        let qualifiers = Interpolation {
            flat,
            smooth,
            centroid,
        };
        let mut location = None;
        let mut block_layout = false;
        let mut row_major = default_row_major;
        if es3 && kind == "layout" {
            t.expect("(")?;
            if t.peek()? == "location" {
                location = Some(layout_location(&mut t)?);
                kind = t.next()?;
                if kind != if vertex { "in" } else { "out" } {
                    return Err("Location requires a vertex input or fragment output");
                }
            } else {
                row_major = uniform_layout(&mut t, default_row_major, false)?;
                t.expect("uniform")?;
                if t.peek()? == ";" {
                    t.next()?;
                    default_row_major = row_major;
                    continue;
                }
                kind = "uniform";
                block_layout = true;
            }
        }
        let member_extent = |t: &mut Tokens<'_>| {
            if es3 {
                flow::interface_extent(t, &constant_kinds, &vars)
            } else {
                t.extent(&extents)
            }
        };
        let constant_struct = second && kind == "const" && t.peek()? == "struct";
        if constant_struct {
            kind = t.next()?;
        }
        if second && kind == "struct" {
            let name = t.next()?;
            if !language_identifier(name, es3) || types.len() >= 32 || types.contains_key(name) {
                return Err("Invalid structure");
            }
            // The interface pass collects helper bodies before lowering them.
            // A constructor in an earlier body cannot see a later record type.
            let mut prior = Tokens(&declarations);
            loop {
                let word = prior.next()?;
                if word.is_empty() {
                    break;
                }
                if word == name && prior.peek()? == "(" {
                    return Err("Structure used before declaration");
                }
            }
            // A structure inherits the matrix order of the containing block.
            // Non-square matrices can change the offsets of later members.
            let rows = parse_layout(
                &mut Tokens(t.0),
                &types,
                &row_types,
                default_precision,
                member_extent,
                (LayoutKind::Structure, true),
                es3,
            )?;
            let record = parse_layout(
                &mut t,
                &types,
                &row_types,
                default_precision,
                member_extent,
                (LayoutKind::Structure, false),
                es3,
            )?;
            if t.peek()? != ";" {
                // Register the type now so later uniforms can use it. Lower
                // the declarators with the other globals after interface binding.
                if constant_struct {
                    declarations.push_str("const ");
                }
                declarations.push_str(name);
                declarations.push(' ');
                if t.peek()? == "," {
                    t.next()?;
                }
                let start = t.0;
                while t.peek()? != ";" {
                    if matches!(t.next()?, "" | "{" | "}") {
                        return Err("Invalid structure declarator");
                    }
                }
                declarations.push_str(&start[..start.len() - t.0.len()]);
                declarations.push_str("; ");
            } else if constant_struct {
                return Err("Missing constant initializer");
            }
            row_types.insert(name.to_owned(), rows);
            t.expect(";")?;
            lookups.register_fields(name, &record);
            flow_records.define(name, &record)?;
            types.insert(name.to_owned(), record);
            continue;
        }
        let return_type = Uniform::new("", kind, false, 1, es3)
            .ok()
            .filter(|v| v.kind != Kind::Sampler);
        if second && (kind == "void" || return_type.is_some()) && t.peek()? != "main" {
            // Specialize a single-expression helper for each matching block record.
            let function = t.next()?;
            if !language_identifier(function, es3)
                || vars.len() > 4096
                || vars.contains_key(&format!("{function}()"))
            {
                return Err("Invalid function");
            }
            t.expect("(")?;
            let qualifier = if es3 && kind == "void" && matches!(t.peek()?, "out" | "inout") {
                Some(t.next()?)
            } else {
                None
            };
            if t.peek()? == "in" {
                t.next()?;
            }
            if matches!(t.peek()?, "lowp" | "mediump" | "highp") {
                t.next()?;
            }
            let ty = t.next()?;
            let param = t.next()?;
            if !language_identifier(param, es3) {
                return Err("Invalid parameter");
            }
            let mut parameters = vec![(ty, param)];
            let param_type = |ty: &str| {
                Uniform::new("", ty, false, 1, es3)
                    .ok()
                    .filter(|u| u.kind != Kind::Sampler)
            };
            if qualifier.is_none() && return_type.is_some() && param_type(ty).is_some() {
                while t.peek()? == "," {
                    t.next()?;
                    if t.peek()? == "in" {
                        t.next()?;
                    }
                    if matches!(t.peek()?, "lowp" | "mediump" | "highp") {
                        t.next()?;
                    }
                    let ty = t.next()?;
                    let param = t.next()?;
                    if parameters.len() >= 16
                        || param_type(ty).is_none()
                        || !language_identifier(param, es3)
                        || parameters.iter().any(|&(_, n)| n == param)
                    {
                        return Err("Invalid function parameters");
                    }
                    parameters.push((ty, param));
                }
            }
            t.expect(")")?;
            t.expect("{")?;
            if let Some(mode) = qualifier {
                let width = arrays::width(ty).ok_or("Invalid output parameter")?;
                if !matches!(ty, "float" | "vec2" | "vec3" | "vec4")
                    || copy_out.len() >= 32
                    || copy_out.contains_key(function)
                {
                    return Err("Invalid procedure definition");
                }
                let mut scope = vars.clone();
                if mode == "inout" {
                    scope.insert(param.into(), (0..width).map(Input::Parameter).collect());
                } else {
                    scope.remove(param);
                }
                let before = lookups.entries.len();
                let result = t.procedure_body(param, scope, &uniforms, &mut lookups)?;
                if before != lookups.entries.len() || arithmetic::shape(&result) != (1, width) {
                    return Err("Invalid parameter assignment");
                }
                copy_out.insert(
                    function,
                    functions::Function {
                        params: Vec::new(),
                        output_kind: operand_kind(kind),
                        width,
                        result,
                    },
                );
                continue;
            }
            if let (Some(gl_type), Some(output_width)) =
                (sampler_type(ty, es3), arrays::width(kind))
            {
                if lookups.sampler_helpers.len() >= 16
                    || lookups.sampler_helpers.contains_key(function)
                    || lookups.functions.contains_key(function)
                    || uniforms.iter().any(|u| u.name == param)
                {
                    return Err("Invalid sampler function");
                }
                let placeholder = uniforms.len();
                uniforms.push(Uniform::new(param, ty, false, 1, es3)?);
                let saved = std::mem::take(&mut lookups.entries);
                let mut scope = vars.clone();
                let result =
                    t.function_body((1, output_width), &mut scope, &uniforms, &mut lookups)?;
                let entries = std::mem::replace(&mut lookups.entries, saved);
                uniforms.pop();
                lookups.sampler_helpers.insert(
                    function.into(),
                    functions::SamplerHelper {
                        ty: gl_type,
                        kind: operand_kind(kind).ok_or("Invalid output type")?,
                        placeholder,
                        entries,
                        result,
                    },
                );
                continue;
            }
            if let (Some(_), Some(output)) = (param_type(ty), return_type) {
                if lookups.functions.len() >= 32 || lookups.functions.contains_key(function) {
                    return Err("Invalid function definition");
                }
                let mut scope = vars.clone();
                let mut width = 0;
                let mut params = Vec::new();
                for &(ty, param) in &parameters {
                    let desc = param_type(ty).ok_or("Invalid argument type")?;
                    let values = if desc.cols > 1 {
                        arithmetic::matrix(desc.cols, desc.rows, |c, r| {
                            Input::Parameter(width + c * desc.rows + r)
                        })
                    } else {
                        (width..width + desc.rows).map(Input::Parameter).collect()
                    };
                    scope.insert(param.into(), values);
                    lookups.local_kinds.insert(param.to_owned(), desc.kind);
                    params.push((desc.kind, desc.cols, desc.rows));
                    width += desc.width();
                }
                let before = lookups.entries.len();
                let result = t.function_body(
                    (output.cols, output.rows),
                    &mut scope,
                    &uniforms,
                    &mut lookups,
                )?;
                for (_, param) in parameters {
                    lookups.local_kinds.remove(param);
                }
                if before != lookups.entries.len() {
                    return Err("Texture lookup in helper");
                }
                lookups.functions.insert(
                    function.into(),
                    functions::Function {
                        params,
                        output_kind: operand_kind(kind),
                        width,
                        result,
                    },
                );
                continue;
            }
            if !es3 {
                return Err("Unsupported function");
            }
            let target = t.next()?;
            let width = match kind {
                "void" => {
                    t.expect("=")?;
                    procedures.insert(function, target);
                    4
                }
                _ if target != "return" => return Err("Missing return"),
                "float" => 1,
                "vec2" => 2,
                "vec3" => 3,
                _ => 4,
            };
            let body = t.0;
            let layout = types.get(ty).ok_or("Expected structure parameter")?;
            let mut matched = false;
            for (arg, record_ty) in &records {
                if record_ty != ty {
                    continue;
                }
                let mut args = HashMap::new();
                for field in &layout.members {
                    let value = vars
                        .get(&format!("{arg}.{}", field.name))
                        .ok_or("Unknown record field")?;
                    args.insert(format!("{param}.{}", field.name), value.clone());
                }
                t = Tokens(body);
                let value = t.expression(&args, true, 0, 0, &uniforms, &mut lookups)?;
                if value.len() != width || body.len() - t.0.len() > 1024 || vars.len() > 4096 {
                    return Err("Invalid function body");
                }
                vars.insert(format!("{function}({arg})"), value);
                matched = true;
            }
            if !matched {
                return Err("Missing structure argument");
            }
            vars.insert(format!("{function}()"), Vec::new());
            t.expect(";")?;
            t.expect("}")?;
            continue;
        }
        if kind == "void" {
            break;
        }
        if kind == "precision" {
            let level = precision_level(t.next()?).ok_or("Invalid precision")?;
            match t.next()? {
                "float" => {
                    precision = true;
                    default_precision[0] = level;
                }
                "int" if second => default_precision[1] = level,
                ty if second && sampler_type(ty, es3).is_some() => {
                    precisions.insert(ty, level);
                }
                _ => return Err("Invalid default precision type"),
            }
            t.expect(";")?;
            continue;
        }
        if es3 && matches!(kind, "attribute" | "varying") {
            return Err("Legacy declaration in GLSL ES 3.00");
        }
        let qualifier = if second {
            precision_level(t.peek()?)
        } else {
            None
        };
        let qualified = qualifier.is_some();
        if qualified {
            t.next()?;
        }
        let mut ty = t.next()?;
        if block_layout && t.peek()? != "{" {
            return Err("Expected uniform block");
        }
        let anonymous;
        if second
            && ty == "struct"
            && (kind == "uniform" || es3 && kind == if vertex { "out" } else { "in" })
        {
            if t.peek()? == "{" {
                anonymous = format!("$anonymous{}", types.len());
                ty = &anonymous;
            } else {
                ty = t.next()?;
                if !language_identifier(ty, es3) || types.contains_key(ty) {
                    return Err("Invalid structure name");
                }
            }
            if types.len() >= 32 {
                return Err("Too many structure types");
            }
            let rows = parse_layout(
                &mut Tokens(t.0),
                &types,
                &row_types,
                default_precision,
                member_extent,
                (LayoutKind::Structure, true),
                es3,
            )?;
            let layout = parse_layout(
                &mut t,
                &types,
                &row_types,
                default_precision,
                member_extent,
                (LayoutKind::Structure, false),
                es3,
            )?;
            lookups.register_fields(ty, &layout);
            flow_records.define(ty, &layout)?;
            row_types.insert(ty.to_owned(), rows);
            types.insert(ty.to_owned(), layout);
        }
        if second
            && !precision
            && !qualified
            && (matches!(ty, "float" | "vec2" | "vec3" | "vec4") || ty.starts_with("mat"))
        {
            return Err("Missing float precision");
        }
        if second && kind == "const" && !es3 {
            // A comma outside a constructor separates constant declarations.
            let mut probe = Tokens(t.0);
            let mut depth = 0usize;
            loop {
                match probe.next()? {
                    "" | ";" => break,
                    "(" => depth += 1,
                    ")" => depth = depth.saturating_sub(1),
                    "," if depth == 0 => {
                        ordered = true;
                        break;
                    }
                    _ => (),
                }
            }
            if ordered {
                ordered_source = declarations + suffix;
                t = Tokens(&ordered_source);
                break;
            }
        }
        if second && kind == "const" {
            let name = t.next()?;
            if es3 && t.peek()? == "[" {
                t.declare_array(ty, name, &mut vars, &uniforms, &mut lookups, true)?;
                let (element, count) = lookups.arrays[name].clone();
                readonly_aggregates.insert(name.to_owned(), (element, Some(count)));
            } else {
                if !language_identifier(name, es3) || vars.contains_key(name) {
                    return Err("Invalid constant");
                }
                t.expect("=")?;
                let v = t.operand(&vars, true, 0, 0, &uniforms, &mut lookups)?;
                let desc = Uniform::new("", ty, false, 1, es3)?;
                if arithmetic::shape(&v) != (desc.cols, desc.rows) || desc.kind == Kind::Sampler {
                    return Err("Incorrect constant shape");
                }
                compatible(Some(desc.kind), lookups.kind)?;
                lookups.array_cost += arithmetic::cost(&v);
                if lookups.array_cost > 8192 {
                    return Err("Constants too large");
                }
                if ty == "int" {
                    if let [Input::Number(n)] = v.as_slice() {
                        if *n > 0. && *n <= i32::MAX as f64 {
                            extents.insert(name.to_owned(), *n as usize);
                        }
                    }
                }
                constant_kinds.insert(name.to_owned(), desc.kind);
                vars.insert(name.to_owned(), v);
                t.expect(";")?;
            }
            continue;
        }
        if es3 && kind == "uniform" && t.peek()? == "{" {
            if !language_identifier(ty, es3) {
                return Err("Invalid block name");
            }
            let Layout {
                size,
                members,
                records: fields,
            } = parse_layout(
                &mut t,
                &types,
                &row_types,
                default_precision,
                member_extent,
                (LayoutKind::UniformBlock, row_major),
                es3,
            )?;
            if members.is_empty()
                || members.iter().any(|m| m.kind == Kind::Sampler)
                || blocks.len() >= STAGE_BLOCKS
                || ty == "main"
                || !flow_records.block_names.insert(ty.to_owned())
            {
                return Err("Invalid uniform block");
            }
            let instance = if t.peek()? == ";" {
                None
            } else {
                Some(t.next()?)
            };
            if instance.is_some_and(|name| {
                name.len() > 1024
                    || !language_identifier(name, es3)
                    || vars.contains_key(name)
                    || varying_types.contains_key(name)
                    || !block_instances.insert(name)
            }) {
                return Err("Invalid instance name");
            }
            let array = t.peek()? == "[";
            let count = if array {
                let n = flow::interface_extent(&mut t, &constant_kinds, &vars)?;
                let name = instance.ok_or("Missing uniform block array instance")?;
                if n == 0 || n > STAGE_BLOCKS - blocks.len() {
                    return Err("Invalid uniform block array size");
                }
                instance_arrays.insert(name.to_owned(), n);
                n
            } else {
                1
            };
            t.expect(";")?;
            for index in 0..count {
                let suffix = if array {
                    format!("[{index}]")
                } else {
                    String::new()
                };
                for (name, record) in &fields {
                    let key = instance
                        .map_or_else(|| name.clone(), |prefix| format!("{prefix}{suffix}.{name}"));
                    if let Some((base, index)) =
                        key.strip_suffix(']').and_then(|s| s.rsplit_once('['))
                    {
                        let n = index.parse::<usize>().map_err(|_| "Invalid record index")? + 1;
                        readonly_aggregates.insert(base.to_owned(), (record.clone(), Some(n)));
                    } else {
                        readonly_aggregates.insert(key.clone(), (record.clone(), None));
                    }
                    records.push((key, record.clone()));
                }
                let mut fields = members.clone();
                for member in &mut fields {
                    let key = if let Some(name) = instance {
                        let key = format!("{name}{suffix}.{}", member.name);
                        member.name = format!("{ty}.{}", member.name);
                        key
                    } else {
                        member.name.clone()
                    };
                    if let Some(base) = key.strip_suffix("[0]") {
                        block_arrays.insert(base.to_owned(), member.count);
                    }
                    for index in 0..member.count {
                        let offset = member.offset + index * member.array_stride;
                        let base = block_offset + offset / 16;
                        let inputs = if member.cols > 1 {
                            arithmetic::matrix(member.cols, member.width, |col, row| {
                                if member.row_major {
                                    Input::Block(base + row, col, Kind::Float)
                                } else {
                                    Input::Block(base + col, row, Kind::Float)
                                }
                            })
                        } else {
                            (0..member.width)
                                .map(|i| Input::Block(base, offset % 16 / 4 + i, member.kind))
                                .collect()
                        };
                        let key = if member.array_stride != 0 {
                            format!("{}[{index}]", key.strip_suffix("[0]").unwrap())
                        } else {
                            key.clone()
                        };
                        if block_instances.contains(key.as_str())
                            || vars.insert(key, inputs).is_some()
                        {
                            return Err("Duplicate uniform");
                        }
                    }
                }
                block_offset += size / 16;
                blocks.push(Block {
                    row_major,
                    array_len: array.then_some(count),
                    instance_index: index,
                    size,
                    name: format!("{ty}{suffix}"),
                    members: fields,
                    binding: 0,
                });
            }
            continue;
        }
        let type_count = if es3 && t.peek()? == "[" {
            if !(kind == "uniform" || kind == "out" || kind == "in" && !vertex)
                || kind != "uniform" && types.contains_key(ty)
            {
                return Err("Invalid interface array type");
            }
            Some(flow::interface_extent(&mut t, &constant_kinds, &vars)?)
        } else {
            None
        };
        let interface_count = |t: &mut Tokens<'_>, vars: &HashMap<String, Vec<Input>>| {
            if second && t.peek()? == "[" {
                if type_count.is_some() {
                    return Err("Arrays of arrays are not allowed");
                }
                if es3 {
                    flow::interface_extent(t, &constant_kinds, vars).map(Some)
                } else {
                    t.extent(&extents).map(Some)
                }
            } else {
                Ok(type_count)
            }
        };
        let name = t.next()?;
        if !language_identifier(name, es3)
            || block_instances.contains(name)
            || name.len() > if second { 1024 } else { 256 }
            || vars.contains_key(name)
            || varying_types.contains_key(name)
            || matrix_outputs.contains_key(name)
            || outputs.iter().any(|v| v.0 == name)
        {
            return Err("Invalid or duplicate identifier");
        }
        match kind {
            "out" if es3 && !vertex => {
                let desc = Uniform::new("", ty, false, 1, true)?;
                if desc.cols != 1 || !matches!(desc.kind, Kind::Float | Kind::Uint | Kind::Int) {
                    return Err("Invalid fragment output type");
                }
                if implicit_fragment_output
                    || location.is_none() && fragment_names.iter().any(Option::is_some)
                {
                    return Err("Multiple fragment outputs require explicit locations");
                }
                implicit_fragment_output = location.is_none();
                let first = location.unwrap_or(0);
                let size = interface_count(&mut t, &vars)?;
                let array = size.is_some();
                let count = size.unwrap_or(1);
                if first >= 4
                    || count == 0
                    || count > 4 - first
                    || fragment_names
                        .iter()
                        .flatten()
                        .any(|v| v.split('[').next() == Some(name))
                {
                    return Err("Invalid fragment output location");
                }
                for k in 0..count {
                    color_types[first + k] = desc.kind;
                    color_widths[first + k] = desc.rows;
                    let slot = &mut fragment_names[first + k];
                    if slot.is_some() {
                        return Err("Overlapping fragment outputs");
                    }
                    *slot = Some(if array {
                        format!("{name}[{k}]")
                    } else {
                        name.to_owned()
                    });
                }
            }
            "attribute" | "in" if vertex && (kind == "attribute" || es3) => {
                let attr = Uniform::new("", ty, false, 1, es3)?;
                if matches!(attr.kind, Kind::Bool | Kind::Sampler)
                    || !es3 && attr.kind != Kind::Float
                    || !second && (attr.cols != 1 || attr.rows < 2)
                {
                    return Err("Invalid attribute type");
                }
                let n = attr.cols;
                // Store inputs densely in declaration order. Only the linker knows
                // all layout qualifiers and bindAttribLocation requests.
                let index = attributes.len();
                let limit = if second { MAX_ATTRIBUTES } else { 8 };
                if index > limit - n || location.is_some_and(|slot| slot > limit - n) {
                    return Err("Attribute location out of range");
                }
                attributes.resize(index + n, String::new());
                columns[index..index + n].fill(n);
                integer[index] = match attr.kind {
                    Kind::Int => Some(false),
                    Kind::Uint => Some(true),
                    _ => None,
                };
                let value = if n > 1 {
                    arithmetic::matrix(n, attr.rows, |col, row| Input::Attribute(index + col, row))
                } else {
                    (0..attr.rows).map(|i| Input::Attribute(index, i)).collect()
                };
                vars.insert(name.to_owned(), value);
                attribute_types[index] = attr.gl_type;
                explicit[index] = location;
                attributes[index] = name.to_owned();
            }
            "out" | "in" if es3 && (kind == "out") == vertex && types.contains_key(ty) => {
                let record = &types[ty];
                if !record.records.is_empty() || varying_records.contains_key(name) {
                    return Err("Invalid varying structure");
                }
                let mut members = record.members.clone();
                let mut slot = if vertex {
                    outputs.len()
                } else {
                    fragment_inputs.len()
                };
                varying_records.insert(name.to_owned(), (ty.to_owned(), slot));
                for m in &mut members {
                    // Precision may differ between the two shader stages.
                    m.precision = 0;
                    if m.array_stride != 0
                        || slot + m.cols > MAX_VARYINGS
                        || !(m.kind == Kind::Float
                            || flat && matches!(m.kind, Kind::Int | Kind::Uint))
                    {
                        return Err("Invalid varying field");
                    }
                    let path = format!("{name}.{}", m.name);
                    if vertex {
                        output_layouts.insert(
                            path.clone(),
                            OutputLayout {
                                first: slot,
                                columns: m.cols,
                                rows: m.width,
                                count: 1,
                                gl_type: m.gl_type,
                                kind: m.kind,
                            },
                        );
                    }
                    for col in 0..m.cols {
                        let key = if m.cols == 1 {
                            path.clone()
                        } else {
                            format!("{path}:{}:{col}", m.cols)
                        };
                        varying_kinds.insert(key.clone(), m.kind);
                        if vertex {
                            outputs.push((key, m.width, None));
                        } else {
                            fragment_inputs.push((name, key, m.width));
                        }
                        slot += 1;
                    }
                }
                varying_types.insert(
                    name.to_owned(),
                    (
                        VaryingType::Record(UniformRecord {
                            name: ty.to_owned(),
                            count: None,
                            members,
                        }),
                        qualifiers,
                    ),
                );
            }
            "varying" | "out" | "in" if kind == "varying" || es3 && (kind == "out") == vertex => {
                let decl = Uniform::new("", ty, false, 1, es3)?;
                if invariant_all || invariant {
                    invariants.insert(name.to_owned());
                }
                let (base, n, width) = (decl.kind, decl.cols, decl.rows);
                let first = if vertex {
                    outputs.len()
                } else {
                    fragment_inputs.len()
                };
                let limit = if second { MAX_VARYINGS } else { 1 };
                let size = interface_count(&mut t, &vars)?;
                let array = size.is_some();
                let count = size.unwrap_or(1);
                if count == 0
                    || count > (limit - first) / n
                    || !second && ty != "vec4"
                    || !(base == Kind::Float || flat && matches!(base, Kind::Int | Kind::Uint))
                {
                    return Err("Unsupported varying");
                }
                let layout = OutputLayout {
                    first,
                    columns: n,
                    rows: width,
                    count,
                    gl_type: decl.gl_type,
                    kind: base,
                };
                if vertex {
                    output_layouts.insert(name.to_owned(), layout);
                }
                varying_types.insert(
                    name.to_owned(),
                    (
                        VaryingType::Basic(decl.gl_type, array.then_some(count)),
                        qualifiers,
                    ),
                );
                if array {
                    varying_arrays.insert(name.to_string(), layout);
                    if !vertex {
                        lookups.arrays.insert(name.into(), (ty.into(), count));
                    }
                }
                for element in 0..count {
                    let path = if array {
                        format!("{name}[{element}]")
                    } else {
                        name.to_string()
                    };
                    let start = first + element * n;
                    if vertex && array {
                        output_layouts.insert(
                            path.clone(),
                            OutputLayout {
                                first: start,
                                count: 1,
                                ..layout
                            },
                        );
                    }
                    if vertex && n > 1 {
                        matrix_outputs.insert(path.clone(), (start, n, width));
                    }
                    for c in 0..n {
                        let key = if n == 1 {
                            path.clone()
                        } else {
                            format!("{path}:{n}:{c}")
                        };
                        varying_kinds.insert(key.clone(), base);
                        if vertex {
                            outputs.push((key, width, None))
                        } else {
                            fragment_inputs.push((name, key, width))
                        }
                    }
                    if !vertex {
                        let component =
                            |col: usize, row: usize| Input::Varying((start + col) * 4 + row, base);
                        let value = if n > 1 {
                            arithmetic::matrix(n, width, component)
                        } else {
                            (0..width).map(|i| component(0, i)).collect()
                        };
                        vars.insert(path, value);
                    }
                }
            }
            "uniform" if second && types.contains_key(ty) => {
                let record = &types[ty];
                let size = interface_count(&mut t, &vars)?;
                let indexed = size.is_some();
                let n = size.unwrap_or(1);
                if n == 0 || n > 256 || record.members.len() * n + uniforms.len() > 256 {
                    return Err("Invalid structure uniform extent");
                }
                let count = indexed.then_some(n);
                let info = UniformRecord {
                    name: ty.to_owned(),
                    count,
                    members: record.members.clone(),
                };
                if uniform_records.insert(name.to_owned(), info).is_some() {
                    return Err("Duplicate uniform");
                }
                flow_records.bind(ty, count, uniforms.len(), record.members.len() * n)?;
                for i in 0..n {
                    let path = if indexed {
                        format!("{name}[{i}]")
                    } else {
                        name.to_owned()
                    };
                    for m in &record.members {
                        let field = m.name.strip_suffix("[0]").unwrap_or(&m.name);
                        let uniform = Uniform {
                            precision: m.precision,
                            name: format!("{path}.{field}"),
                            kind: m.kind,
                            gl_type: m.gl_type,
                            cols: m.cols,
                            rows: m.width,
                            array: m.array_stride != 0,
                            count: m.count,
                            data: vec![0.; m.width * m.cols * m.count],
                        };
                        uniform.register(&mut uniforms, &mut vars)?;
                    }
                }
            }
            "uniform" if second || !vertex && ty == "vec4" && uniforms.is_empty() => {
                let mut name = name;
                loop {
                    let size = interface_count(&mut t, &vars)?;
                    let array = size.is_some();
                    let count = size.unwrap_or(1);
                    let mut u = Uniform::new(name, ty, array, count, es3)?;
                    u.precision = match u.kind {
                        Kind::Bool => 0,
                        Kind::Sampler => qualifier
                            .or_else(|| precisions.get(ty).copied())
                            .ok_or("Missing sampler precision")?,
                        Kind::Float => qualifier.unwrap_or(default_precision[0]),
                        Kind::Int | Kind::Uint => qualifier.unwrap_or(default_precision[1]),
                    };
                    if u.kind != Kind::Sampler && es3 && array {
                        lookups.arrays.insert(name.into(), (ty.into(), count));
                    }
                    u.register(&mut uniforms, &mut vars)?;
                    if !second || t.peek()? != "," {
                        break;
                    }
                    t.next()?;
                    name = t.next()?;
                    if !language_identifier(name, es3)
                        || vars.contains_key(name)
                        || varying_types.contains_key(name)
                        || outputs.iter().any(|v| v.0 == name)
                    {
                        return Err("Invalid uniform name");
                    }
                }
            }
            _ => return Err("Unsupported GLSL ES declaration"),
        }
        t.expect(";")?;
    }
    // Block names are reserved across the entire global scope, independent
    // of declaration order. An instance keeps its fields in a separate scope.
    if !flow_records.block_names.is_empty() {
        let reserved = |path: &str| {
            flow_records
                .block_names
                .contains(path.split(['.', '[']).next().unwrap())
        };
        if vars.keys().any(|name| reserved(name))
            || types.keys().any(|name| reserved(name))
            || varying_types.keys().any(|name| reserved(name))
            || outputs.iter().any(|(name, ..)| reserved(name))
            || fragment_names.iter().flatten().any(|name| reserved(name))
            || block_instances.iter().any(|name| reserved(name))
        {
            return Err("Uniform block name conflicts with a global declaration");
        }
    }
    if !precision && !second {
        return Err("Missing default precision for float");
    }
    if !ordered {
        t.expect("main")?;
        t.expect("(")?;
        match t.next()? {
            "void" => t.expect(")")?,
            ")" => (),
            _ => return Err("Invalid main signature"),
        }
        t.expect("{")?;
    }
    let expanded_body;
    if !ordered && second && t.0.contains("for") {
        expanded_body = preprocess::unroll(t.0, 0, &mut 65536)?;
        t = Tokens(&expanded_body);
    }
    let mut active = [!second; MAX_ATTRIBUTES];
    if vertex && second && !ordered {
        let mut scan = Tokens(t.0);
        loop {
            let token = scan.next()?;
            if token.is_empty() {
                break;
            }
            let name = token.split('.').next().unwrap();
            if let Some(i) = attributes.iter().position(|s| !s.is_empty() && s == name) {
                active[i..i + columns[i]].fill(true)
            }
        }
    }
    if !fragment_inputs.is_empty() {
        let mut scan = Tokens(t.0);
        loop {
            let token = scan.next()?;
            if token.is_empty() {
                break;
            }
            let base = token.split('.').next().unwrap();
            for (slot, (name, key, width)) in fragment_inputs.iter().enumerate() {
                if *name == base && !inputs.iter().any(|(id, _, _, _)| *id == slot) {
                    inputs.push((slot, key.clone(), *width, varying_kinds[key]));
                }
            }
        }
    }
    let mut output: Option<Expr> = None;
    let mut frag_data = None;
    let mut condition: Option<Input> = None;
    let mut discard = Vec::new();
    let mut point_size = None;
    let mut depth = None;

    if vertex && second && !ordered {
        for (name, width, _) in &outputs {
            vars.insert(name.clone(), vec![Input::Number(0.); *width]);
        }
    }
    let mut ordered_samplers = Vec::new();
    if ordered {
        let mut destinations = Vec::new();
        if vertex {
            destinations.push(("gl_Position", Kind::Float, 4));
            if t.0.contains("gl_PointSize") {
                destinations.push(("gl_PointSize", Kind::Float, 1));
            }
            for (name, width, _) in &outputs {
                destinations.push((name, varying_kinds[name], *width));
            }
        } else if !es3 {
            destinations.push(("gl_FragColor", Kind::Float, 4));
        } else {
            if t.0.contains("gl_FragDepth") {
                destinations.push(("gl_FragDepth", Kind::Float, 1));
            }
            for (i, name) in fragment_names.iter().enumerate() {
                if let Some(name) = name {
                    destinations.push((name, color_types[i], color_widths[i]));
                }
            }
        }
        let compiled = flow::compile(
            t.0,
            es3,
            flow::Interface {
                records: flow_records,
                extents,
                constant_kinds,
                readonly_aggregates,
                varying_records,
                matrix_outputs: matrix_outputs.clone(),
                block_arrays,
                instance_arrays,
                varying_arrays,
            },
            &vars,
            &uniforms,
            &integer,
            &destinations,
        )?;
        if vertex && second {
            for (i, name) in attributes.iter().enumerate() {
                if compiled.vertex_reads.contains(name.as_str()) {
                    active[i..i + columns[i]].fill(true);
                }
            }
            builtins.retain(|name| compiled.vertex_reads.contains(*name));
        }
        let mut values = compiled.values;
        ordered_samplers = compiled.samplers;
        if !vertex {
            if let Some(expr) = values.remove("discard") {
                discard.push(expr.0[0].clone());
            }
        }
        depth = values.remove("gl_FragDepth").map(|expr| expr.0[0].clone());
        point_size = values.remove("gl_PointSize");
        output = values.remove(if vertex {
            "gl_Position"
        } else {
            "gl_FragColor"
        });
        for (name, _, value) in &mut outputs {
            *value = values.remove(name);
        }
        for (i, name) in fragment_names.iter().enumerate() {
            if let Some(name) = name {
                colors[i] = values.remove(name);
            }
        }
        t = Tokens("");
    }
    let mut locals = HashMap::new();
    let mut remaining: Option<Input> = None;
    let mut local_cost = 0usize;
    let mut assignment_work = 0usize;
    // A selection body can be a compound statement or one simple statement.
    let mut single = false;
    let mut close_single = false;
    loop {
        if ordered {
            break;
        }
        let target = if close_single { "}" } else { t.next()? };
        let constant = second && target == "const";
        let target = if constant { t.next()? } else { target };
        let target = if second && matches!(target, "lowp" | "mediump" | "highp") {
            let ty = t.next()?;
            let numeric = Uniform::new("", ty, false, 1, es3)?;
            if matches!(numeric.kind, Kind::Bool | Kind::Sampler) {
                return Err("Invalid local precision qualifier");
            }
            ty
        } else {
            target
        };
        if constant
            && !types.contains_key(target)
            && Uniform::new("", target, false, 1, es3).is_err()
        {
            return Err("Invalid local constant type");
        }
        close_single = std::mem::take(&mut single);
        if target == "}" {
            if close_single {
                return Err("Missing branch statement");
            }
            if condition.take().is_some() {
                if t.peek()? == "else" {
                    t.next()?;
                    if t.peek()? != "if" {
                        single = t.peek()? != "{";
                        if !single {
                            t.next()?;
                        }
                        condition = Some(remaining.take().ok_or("Unexpected else")?);
                    }
                } else {
                    remaining = None
                }
                continue;
            }
            break;
        }
        if second && target == "if" && condition.is_none() {
            t.expect("(")?;
            let mut lhs = t.expression(&vars, second, 0, 0, &uniforms, &mut lookups)?;
            if lhs.len() != 1 || es3 && lookups.kind != Some(Kind::Bool) {
                return Err("Expected boolean condition");
            }
            let test = lhs.remove(0);
            t.expect(")")?;
            single = t.peek()? != "{";
            if !single {
                t.next()?;
            }
            let inverse = Input::Binary(b'=', Box::new((test.clone(), Input::Number(0.))));
            if let Some(guard) = remaining.take() {
                if guard.cost() + test.cost() > 1024 {
                    return Err("Conditional expression too large");
                }
                remaining = Some(Input::Binary(b'*', Box::new((guard.clone(), inverse))));
                condition = Some(Input::Binary(b'*', Box::new((guard, test))));
            } else {
                remaining = Some(inverse);
                condition = Some(test)
            }
            continue;
        }
        if second && textures::builtin(target) && t.peek()? == "(" {
            t.texture_call(target, &vars, 0, &uniforms, &mut lookups)?;
            t.expect(";")?;
            continue;
        }
        if second && !vertex && target == "discard" {
            t.expect(";")?;
            if discard.len() >= 16 {
                return Err("Too many discard statements");
            }
            discard.push(condition.clone().unwrap_or(Input::Number(1.)));
            continue;
        }
        if es3 && !vertex && target == "gl_FragDepth" {
            t.expect("=")?;
            let mut value = t.expression(&vars, second, 0, 0, &uniforms, &mut lookups)?;
            t.expect(";")?;
            if value.len() != 1 {
                return Err("Expected scalar depth");
            }
            let mut result = value.remove(0);
            if let Some(test) = &condition {
                result = Input::Select(Box::new((
                    test.clone(),
                    result,
                    depth.take().unwrap_or(Input::FragCoord(2)),
                )));
                if result.cost() > 4096 {
                    return Err("Depth expression too large");
                }
            }
            depth = Some(result);
            continue;
        }
        // Bind initialized locals to expression trees. Cap total expansion as
        // well as each expression to bound repeated use of previous locals.
        if second && target == "return" && condition.is_none() {
            t.expect(";")?;
            if t.peek()? != "}" {
                return Err("Unsupported early return");
            }
            continue;
        }
        let matrix = target.starts_with("mat") && Uniform::new("", target, false, 1, es3).is_ok();
        if second
            && (types.contains_key(target)
                || matrix
                || arrays::width(target).is_some() && (es3 || !target.starts_with('u')))
        {
            if condition.is_some() {
                return Err("Unsupported nested declaration");
            }
            let local = t.next()?;
            if !language_identifier(local, es3)
                || vars.contains_key(local)
                || lookups.arrays.contains_key(local)
                || lookups.records.contains_key(local)
            {
                return Err("Invalid local name");
            }
            if es3 && t.peek()? == "[" {
                t.declare_array(target, local, &mut vars, &uniforms, &mut lookups, false)?;
                locals.insert(local.to_owned(), target);
                continue;
            }
            if es3 && t.peek()? == ";" && types.contains_key(target) {
                let width = lookups.element_width(target)?;
                local_cost += width;
                if local_cost > 8192 {
                    return Err("Too many structure members");
                }
                lookups.store_element(&mut vars, local, target, vec![Input::Number(0.); width])?;
                lookups.records.insert(local.into(), target.into());
                locals.insert(local.to_owned(), target);
                t.next()?;
                continue;
            }
            t.expect("=")?;
            if let Some(record) = types.get(target) {
                let source = t.next()?;
                let constructor = source == target;
                if constructor {
                    t.expect("(")?;
                }
                for (index, member) in record.members.iter().enumerate() {
                    let value = if constructor {
                        if index != 0 {
                            t.expect(",")?;
                        }
                        let value = t.operand(&vars, second, 0, 0, &uniforms, &mut lookups)?;
                        compatible(Some(member.kind), lookups.kind)?;
                        value
                    } else {
                        vars.get(&format!("{source}.{}", member.name))
                            .ok_or("Unknown member")?
                            .clone()
                    };
                    if arithmetic::shape(&value) != (member.cols, member.width)
                        || constant && !value.iter().all(Input::is_constant)
                    {
                        return Err("Incompatible record");
                    }
                    local_cost += arithmetic::cost(&value);
                    if local_cost > 8192 {
                        return Err("Too many local expressions");
                    }
                    vars.insert(format!("{local}.{}", member.name), value);
                }
                if constructor {
                    t.expect(")")?;
                }
                lookups.records.insert(local.to_owned(), target.to_owned());
                if !constant {
                    locals.insert(local.to_owned(), target);
                }
            } else {
                let decl = Uniform::new("", target, false, 1, es3)?;
                let start = t.0;
                if !constant {
                    lookups.updates = Some(HashMap::new());
                }
                let value = t.operand(&vars, second, 0, 0, &uniforms, &mut lookups)?;
                if let Some(updates) = lookups.updates.take().filter(|u| !u.is_empty()) {
                    if start[..start.len() - t.0.len()].contains(['?', '&', '|']) {
                        return Err("Conditional postfix update");
                    }
                    for (name, updated) in updates {
                        if !locals.contains_key(&name) {
                            return Err("Expected writable local");
                        }
                        local_cost += updated.cost();
                        vars.insert(name, vec![updated]);
                    }
                }
                compatible(Some(decl.kind), lookups.kind)?;
                lookups.local_kinds.insert(local.to_string(), decl.kind);
                local_cost += arithmetic::cost(&value);
                if arithmetic::shape(&value) != (decl.cols, decl.rows) || local_cost > 8192 {
                    return Err("Invalid local expression");
                }
                if constant {
                    lookups.local_constants.insert(local.to_string());
                    if !value.iter().all(Input::is_constant) {
                        return Err("Expected constant initializer");
                    }
                    let mut scan = Tokens(&start[..start.len() - t.0.len()]);
                    loop {
                        let name = scan.next()?;
                        if name.is_empty() {
                            break;
                        }
                        if locals.contains_key(name.split('.').next().unwrap_or(name))
                            || lookups.functions.contains_key(name)
                        {
                            return Err("Non-constant initializer");
                        }
                    }
                } else {
                    locals.insert(local.to_owned(), target);
                }
                vars.insert(local.to_owned(), value);
            }
            t.expect(";")?;
            continue;
        }
        // Evaluate an indexed argument once and reuse the usual lvalue
        // handling for the parameter's copy-out assignment.
        let procedure = copy_out.get(target);
        let mut integral = None;
        let target = if es3 && (target == "modf" || procedure.is_some()) {
            t.expect("(")?;
            if target == "modf" {
                integral = Some(functions::integral(t.expression(
                    &vars,
                    second,
                    0,
                    0,
                    &uniforms,
                    &mut lookups,
                )?)?);
                t.expect(",")?;
            }
            let name = t.next()?;
            if !locals.contains_key(name) {
                return Err("Expected writable local argument");
            }
            name
        } else {
            target
        };
        let base = target
            .split_once('.')
            .filter(|(base, _)| locals.contains_key(*base))
            .map_or(target, |(base, _)| base);
        if let Some(&ty) = locals.get(base) {
            let fields = target
                .split_once('.')
                .filter(|_| !lookups.records.contains_key(base))
                .map(|(_, suffix)| suffix);
            let mut key = if fields.is_some() { base } else { target }.to_owned();
            if let Some((ty, count)) = lookups.arrays.get(target).cloned() {
                if t.peek()? == "=" {
                    if condition.is_some() {
                        return Err("Unsupported conditional array assignment");
                    }
                    t.expect("=")?;
                    let values = t.array_values(&ty, count, &vars, &uniforms, &mut lookups)?;
                    t.expect(";")?;
                    for (i, v) in values.into_iter().enumerate() {
                        lookups.store_element(&mut vars, &format!("{target}[{i}]"), &ty, v)?;
                    }
                    continue;
                }
                key = format!("{target}[{}]", t.index()?);
                if lookups.fields.contains_key(&ty) && t.peek()?.starts_with('.') {
                    key.push_str(t.next()?);
                }
            }
            if types.contains_key(ty) && t.peek()? == "[" {
                key.push_str(&format!("[{}]", t.index()?));
            }
            let old = vars.get(&key).ok_or("Index out of range")?;
            let mut path = Vec::new();
            let write_mask = if let Some(fields) = fields {
                if arithmetic::shape(old).0 != 1 {
                    return Err("Cannot swizzle a matrix");
                }
                let indices = channels(old.len(), fields)?;
                if indices
                    .iter()
                    .enumerate()
                    .any(|(k, i)| indices[..k].contains(i))
                {
                    return Err("Duplicate write channel");
                }
                Some(indices)
            } else {
                None
            };
            let mut lhs = if let Some(fields) = fields {
                swizzle(old, fields)?
            } else {
                old.clone()
            };
            while t.peek()? == "[" {
                t.expect("[")?;
                let mut subscript = t.expression(&vars, second, 0, 0, &uniforms, &mut lookups)?;
                t.expect("]")?;
                if arithmetic::shape(&subscript) != (1, 1) {
                    return Err("Expected scalar index");
                }
                let i = subscript.remove(0);
                let part = arithmetic::indexed(&lhs, &i)?;
                path.push((lhs, i));
                lhs = part;
            }
            if (procedure.is_some() || integral.is_some())
                && Uniform::new("", ty, false, 1, es3)?.kind != Kind::Float
            {
                return Err("Expected floating point output");
            }
            let value = if let Some(function) = procedure {
                t.expect(")")?;
                function.apply(&lhs)?
            } else if let Some(value) = integral {
                t.expect(")")?;
                value
            } else if matches!(t.peek()?, "+" | "-" | "*" | "/") {
                let op = t.next()?;
                let decl = Uniform::new("", ty, false, 1, es3)?;
                if decl.kind == Kind::Bool {
                    return Err("Boolean arithmetic");
                }
                let rhs = if matches!(op, "+" | "-") && t.peek()? == op {
                    t.next()?;
                    vec![Input::Number(1.)]
                } else {
                    t.expect("=")?;
                    let name = t.peek()?;
                    let kind = locals
                        .get(name)
                        .and_then(|ty| Uniform::new("", ty, false, 1, es3).ok())
                        .map(|u| u.kind)
                        .or_else(|| uniforms.iter().find(|u| u.name == name).map(|u| u.kind));
                    let rhs = t.operand(&vars, second, 0, 0, &uniforms, &mut lookups)?;
                    if kind.is_some_and(|k| k != decl.kind) {
                        return Err("Arithmetic type mismatch");
                    }
                    rhs
                };
                let mut result = arithmetic::binary(op.as_bytes()[0], lhs.clone(), rhs)?;
                if matches!(decl.kind, Kind::Int | Kind::Uint) {
                    for x in &mut result {
                        *x = Input::Integer(Box::new(x.clone()), decl.kind == Kind::Uint)
                    }
                }
                result
            } else {
                t.expect("=")?;
                t.operand(&vars, second, 0, 0, &uniforms, &mut lookups)?
            };
            if arithmetic::shape(&lhs) != arithmetic::shape(&value) {
                return Err("Invalid assignment shape");
            }
            t.expect(";")?;
            let mut value = value;
            if let Some(test) = &condition {
                let (new, old) = match (&mut value[..], &lhs[..]) {
                    ([Input::Matrix(_, new)], [Input::Matrix(_, old)]) => (&mut new[..], &old[..]),
                    (new, old) => (new, old),
                };
                if new.len() * test.cost() + arithmetic::cost(new) + arithmetic::cost(old) > 8192 {
                    return Err("Conditional expression too large");
                }
                for (new, old) in new.iter_mut().zip(old) {
                    *new = Input::Select(Box::new((test.clone(), new.clone(), old.clone())))
                }
            }
            for (container, index) in path.into_iter().rev() {
                value = arithmetic::write_index(&container, &index, &value)?;
            }
            if let Some(indices) = write_mask {
                let mut updated = old.clone();
                for (i, v) in indices.into_iter().zip(value) {
                    updated[i] = v;
                }
                value = updated;
            }
            // Charge the live expression once. Compound assignments
            // replace the previous tree, so charge cumulative cloning
            // separately to bound work even for repeated small updates.
            let cost = arithmetic::cost(&value);
            assignment_work += cost.max(768);
            if !lookups.arrays.contains_key(target) && !types.contains_key(ty) {
                local_cost = local_cost.saturating_sub(arithmetic::cost(old));
            }
            local_cost += cost;
            if local_cost > 8192 || assignment_work > 131072 {
                return Err("Too many local expressions");
            }
            vars.insert(key, value);
            continue;
        }
        let varying_element;
        let target = if vertex
            && matches!(
                varying_types.get(target),
                Some((VaryingType::Basic(_, Some(_)), _))
            ) {
            varying_element = format!("{target}[{}]", t.index()?);
            varying_element.as_str()
        } else {
            target
        };
        if let Some(&(first, n, width)) = matrix_outputs.get(target) {
            let column = if t.peek()? == "[" {
                let col = t.index()?;
                if col >= n {
                    return Err("Matrix output column out of range");
                }
                Some(col)
            } else {
                None
            };
            t.expect("=")?;
            let value = if column.is_some() {
                let v = t.expression(&vars, second, 0, 0, &uniforms, &mut lookups)?;
                compatible(lookups.kind, Some(Kind::Float))?;
                v
            } else {
                t.operand(&vars, second, 0, 0, &uniforms, &mut lookups)?
            };
            let count = if column.is_some() { 1 } else { n };
            if arithmetic::shape(&value) != (count, width) {
                return Err("Invalid matrix output shape");
            }
            t.expect(";")?;
            for k in 0..count {
                let mut entries = if column.is_some() {
                    value.clone()
                } else {
                    arithmetic::column(&value, k)?
                };
                entries.resize(4, Input::Number(0.));
                assign_output(
                    &mut outputs[first + column.unwrap_or(k)].2,
                    entries,
                    condition.as_ref(),
                )?;
            }
            // Subsequent reads must see merged columns, including those
            // untouched by a partial write.
            let matrix = arithmetic::matrix(n, width, |c, r| {
                outputs[first + c]
                    .2
                    .as_ref()
                    .map_or(Input::Number(0.), |v| v.0[r].clone())
            });
            vars.insert(target.into(), matrix);
            continue;
        }
        // ES 1.00 aliases the two names to the same color buffer but
        // forbids static writes to both, even in disjoint branches.
        if second && !es3 && !vertex && matches!(target, "gl_FragColor" | "gl_FragData") {
            let data = target == "gl_FragData";
            if frag_data.replace(data).is_some_and(|prior| prior != data) {
                return Err("Mixed gl_FragData and gl_FragColor writes");
            }
        }
        let target = if second && !es3 && !vertex && target == "gl_FragData" {
            t.expect("[")?;
            t.expect("0")?;
            t.expect("]")?;
            "gl_FragColor"
        } else {
            target
        };
        let indexed;
        let target = if es3 && !vertex && t.peek()? == "[" {
            t.next()?;
            let k = t
                .next()?
                .parse::<usize>()
                .map_err(|_| "Expected constant output index")?;
            t.expect("]")?;
            indexed = format!("{target}[{k}]");
            indexed.as_str()
        } else {
            target
        };
        let compound = if second && matches!(t.peek()?, "+" | "-" | "*" | "/") {
            Some(t.next()?.as_bytes()[0])
        } else {
            None
        };
        let call = procedures.get(target).copied();
        let (target, argument) = if let Some(output) = call {
            t.expect("(")?;
            let key = t.record_call(target)?;
            (
                output,
                Some(vars.get(&key).ok_or("Incompatible argument")?.clone()),
            )
        } else {
            t.expect("=")?;
            (target, None)
        };
        let (target, fields) = if second {
            target
                .split_once('.')
                .map_or((target, None), |(base, suffix)| (base, Some(suffix)))
        } else {
            (target, None)
        };
        let width = if es3 && !vertex {
            let slot = fragment_names
                .iter()
                .position(|n| n.as_deref() == Some(target))
                .ok_or("Missing fragment output")?;
            color_widths[slot]
        } else if second && vertex && target == "gl_PointSize" {
            1
        } else if let Some((_, width, _)) = outputs.iter().find(|v| v.0 == target) {
            *width
        } else {
            4
        };
        let mut inputs = match argument {
            Some(value) => value,
            None => t.expression(&vars, second, 0, 0, &uniforms, &mut lookups)?,
        };
        t.expect(";")?;
        let dest = if !vertex && es3 {
            let slot = fragment_names
                .iter()
                .position(|n| n.as_deref() == Some(target))
                .ok_or("Missing fragment output")?;
            &mut colors[slot]
        } else if second && vertex && target == "gl_PointSize" {
            compatible(lookups.kind, Some(Kind::Float))?;
            &mut point_size
        } else if vertex && target == "gl_Position" || !vertex && target == "gl_FragColor" {
            &mut output
        } else if let Some((_, _, dest)) = outputs.iter_mut().find(|v| v.0 == target) {
            dest
        } else {
            return Err("Unsupported assignment");
        };
        if let Some(op) = compound {
            let previous = dest
                .as_ref()
                .map_or_else(|| vec![Input::Number(0.); width], |v| v.0[..width].to_vec());
            let lhs = if let Some(fields) = fields {
                swizzle(&previous, fields)?
            } else {
                previous
            };
            inputs = arithmetic::binary(op, lhs, inputs)?;
        }
        if let Some(fields) = fields {
            let indices = channels(width, fields)?;
            if indices.len() != inputs.len() {
                return Err("Swizzle width mismatch");
            }
            let mut merged = dest
                .as_ref()
                .map_or_else(|| vec![Input::Number(0.); width], |v| v.0[..width].to_vec());
            for (k, val) in inputs.into_iter().enumerate() {
                let i = indices[k];
                if indices[..k].contains(&i) {
                    return Err("Duplicate write channel");
                }
                merged[i] = val;
            }
            inputs = merged;
        }
        if inputs.len() != width || arithmetic::cost(&inputs) > 8192 {
            return Err("Invalid output assignment");
        }
        inputs.resize(4, Input::Number(0.));
        assign_output(dest, inputs, condition.as_ref())?;
        if second && (vertex && target != "gl_Position" || !vertex && es3) {
            vars.insert(
                target.to_owned(),
                dest.as_ref().unwrap().0[..width].to_vec(),
            );
        }
    }
    t.expect("")?;
    if es3 && !vertex {
        output = colors.iter().flatten().next().cloned()
    }
    // The built-in depth range participates in active uniform reflection.
    // Evaluation reads context state directly and has no assignable location.
    if depth_record {
        let mut tokens = Tokens(source);
        let mut used = [false; 3];
        loop {
            match tokens.next()? {
                "" => break,
                "gl_DepthRange" => used.fill(true),
                "gl_DepthRange.near" => used[0] = true,
                "gl_DepthRange.far" => used[1] = true,
                "gl_DepthRange.diff" => used[2] = true,
                _ => (),
            }
        }
        for (active, field) in used.into_iter().zip(DEPTH_FIELDS) {
            if active {
                uniforms.push(Uniform::new(
                    &format!("gl_DepthRange.{field}"),
                    "float",
                    false,
                    1,
                    es3,
                )?);
            }
        }
    }
    Ok(Shader {
        es3,
        explicit,
        active,
        integer,

        sample_neighbors: !vertex
            && !lookups.entries.is_empty()
            && ["dFdx", "dFdy", "fwidth"]
                .iter()
                .any(|name| source.contains(name)),
        ordered_samplers,
        lookups: lookups.entries,
        discard,
        point_size,
        depth,
        blocks,
        output: if second && output.is_none() {
            Expr(std::array::from_fn(|_| Input::Number(0.)))
        } else {
            output.ok_or("Missing shader output")?
        },
        attributes,
        builtins,
        inputs,
        invariants,
        varying_types,
        output_layouts,
        varying_out: Vec::new(),
        flat: 0,
        outputs,
        uniforms,
        uniform_records,
        attribute_types,
        columns,
        color_types,
        fragment_names,
        colors,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn webgl2_signed_exponents_keep_their_sign() {
        let shader=compile("#version 300 es\nconst float scale=1.0E-5;void main(){gl_Position=vec4(scale-1e-5,1e+2,3E-1f,1.);}",true,true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(
            inputs.eval(&shader.output, Kind::Float),
            [0., 100., 0.3, 1.]
        );
    }

    #[test]
    fn webgl2_constructors_consume_partial_vectors_and_extend_matrices() {
        let src="#version 300 es\nvoid main(){mat2x3 m=mat2x3(vec4(1.,2.,3.,4.),vec3(5.,6.,7.));mat3 n=mat3(m);gl_Position=vec4(n[2][2],vec2(n),n[1]);}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 1., 2., 4.]);
        for expr in [
            "vec4(vec4(1.),1.)",
            "vec4(mat2(1.),1.)",
            "vec4(mat2(mat3(1.),1.))",
        ] {
            assert!(compile(
                &format!("#version 300 es\nvoid main(){{gl_Position={expr};}}"),
                true,
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl2_uniform_block_array_declarations_and_exponents() {
        let src = "#version 300 es
            const uint N=1u;
            layout(std140) uniform B {float scale;} values[N+1u];
            void main(){gl_Position=vec4(values[1].scale-.5e-1);}";
        let shader = compile(src, true, true).unwrap();
        let data = [[0.; 4], [0.8; 4]];
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &data, 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [0.75; 4]);
        for extent in ["0", "13", "2.", "gl_VertexID", "-2"] {
            assert!(compile(&src.replace("N+1u", extent), true, true).is_err());
        }
        for suffix in ["", "[1]", "[2]"] {
            let duplicate = format!("uniform B {{float scale;}} other{suffix}; void main");
            assert!(compile(&src.replace("void main", &duplicate), true, true).is_err());
        }
    }

    #[test]
    fn webgl2_uniform_block_instances_contain_nested_arrays() {
        let src="#version 300 es\nstruct S {mat2 m[2];}; layout(std140) uniform B { S items[2]; } blocks[2];void main(){gl_Position=vec4(blocks[1].items[1].m[0][1],blocks[0].items[1].m[1][0]);}";
        let shader = compile(src, true, true).unwrap();
        let mut data = [[0.; 4]; 16];
        data[13] = [1., 2., 0., 0.];
        data[6] = [3., 4., 0., 0.];
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &data, 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 2., 3., 4.]);
        assert!(compile(&src.replace("items[1].m", "items[2].m"), true, true).is_err());
    }

    #[test]
    fn webgl2_indexed_uniform_block_loads_preserve_layout_and_types() {
        let src = "#version 300 es
            layout(std140,row_major) uniform B {
                mat2x3 m[2]; uint u[2]; int s[2]; bool flags[2];
            } b[2];
            void main() {
                int i=gl_VertexID;
                gl_Position=vec4(b[1].m[i][1][2],float(b[1].u[i]&255u),
                    float(b[1].s[i]),float(b[1].flags[i]));
            }";
        let shader = compile(src, true, true).unwrap();
        let mut data = [[0.; 4]; 24];
        data[17][1] = 0.5;
        data[19][0] = f32::from_bits(0xf0000031);
        data[21][0] = f32::from_bits((-7i32) as u32);
        data[23][0] = f32::from_bits(4);
        for (index, expected) in [(1, [0.5, 49., -7., 1.]), (2, [0.; 4])] {
            let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &data, 0, index);
            assert_eq!(inputs.eval(&shader.output, Kind::Float), expected);
        }
        for bad in ["b[1].u[2]", "b[1].u[true]", "b[1].u[1.0]"] {
            assert!(compile(&src.replace("b[1].u[i]", bad), true, true).is_err());
        }
        assert!(compile(&src.replace("b[2];", "b[13];"), true, true).is_err());
    }

    #[test]
    fn webgl2_block_instance_indices_require_constant_integral_expressions() {
        let src = "#version 300 es
            const uint N=2u;
            layout(std140) uniform Params {vec4 v; vec4 w[2];} b[3];
            uniform int u;
            void main(){
                const int K=1;
                gl_Position=b[INDEX].v.yxzw+b[INDEX].w[gl_VertexID];
            }";
        let mut data = [[0.; 4]; 9];
        for i in 0..3 {
            data[i * 3][1] = (i + 1) as f32;
            data[i * 3 + 2][2] = (i + 4) as f32;
        }
        for (expr, i) in [
            ("0u", 0),
            ("N-2u", 0),
            ("K", 1),
            ("0x1", 1),
            ("max(0,1)", 1),
            ("N", 2),
            ("gl_MaxDrawBuffers-2", 2),
        ] {
            let stage = compile(&src.replace("INDEX", expr), true, true).unwrap();
            let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &stage.uniforms, &data, 0, 1);
            assert_eq!(
                inputs.eval(&stage.output, Kind::Float),
                [(i + 1) as f32, 0., (i + 4) as f32, 0.],
                "{expr}"
            );
        }
        for bad in [
            "-1",
            "3",
            "0xffffffffu",
            "N+1",
            "true",
            "1.0",
            "u",
            "gl_VertexID",
            "int(gl_VertexID)",
        ] {
            assert!(
                compile(&src.replace("INDEX", bad), true, true).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn webgl2_flow_reads_nested_uniform_block_instance_arrays() {
        let src = "#version 300 es
            struct S { mat2 m[2]; vec4 color; };
            layout(std140) uniform B { S items[2]; } blocks[2];
            vec2 readColumn(mat2 m) { return m[1]; }
            void main() {
                int i = gl_VertexID;
                gl_Position = vec4(readColumn(blocks[1].items[1].m[i]), blocks[0].items[1].color.yz);
            }";
        let shader = compile(src, true, true).unwrap();
        let mut data = [[0.; 4]; 20];
        data[18] = [1., 2., 0., 0.];
        data[9] = [0., 3., 4., 0.];
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &data, 0, 1);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 2., 3., 4.]);
        assert!(compile(&src.replace("blocks[1]", "blocks[i]"), true, true).is_err());
    }

    #[test]
    fn webgl2_constant_builtin_expressions() {
        let src="#version 300 es\nvoid main(){const mat2 a=matrixCompMult(mat2(2.),mat2(3.));const bvec2 b=greaterThan(vec2(1.,-1.),vec2(0.));const vec2 c=refract(vec2(0.,-1.),vec2(0.,1.),0.5);gl_Position=vec4(a[0].x,float(b.x),float(false ^^ b.y),c.y);}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [6., 1., 0., -1.]);
        for expr in [
            "float x=1.;const float c=x;",
            "const int i=gl_VertexID;",
            "const float x=1.;x=0.;",
        ] {
            assert!(compile(
                &format!("#version 300 es\nvoid main(){{{expr}gl_Position=vec4(0.);}}"),
                true,
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl2_unary_operators_and_constant_record_fields() {
        let src="#version 300 es\nstruct S {float x;float y;};void main(){const S s=S(2.,4.);uint u=1u;gl_Position=vec4(float(~3),float(!false),float(-u),s.y);}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(
            inputs.eval(&shader.output, Kind::Float),
            [-4., 1., u32::MAX as f32, 4.]
        );
        for expr in ["~1.0", "~true", "!3u", "-false"] {
            assert!(compile(
                &format!("#version 300 es\nvoid main(){{gl_Position=vec4({expr});}}"),
                true,
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl2_matrix_function_results_substitute_arguments() {
        let uniform=compile("#version 300 es\nprecision highp float; uniform vec4[2] palette; uniform float factor; out vec4 color; void main(){color=palette[1]*factor;}",false,true).unwrap();
        assert_eq!(uniform.uniforms[0].count, 2);
        let src="#version 300 es\nmat2x3 choose(mat2x3 a,mat2x3 b,bool yes){if(yes)return a;return b;}void main(){gl_Position=vec4(choose(mat2x3(2.),mat2x3(3.),false));}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [3., 0., 0., 0.]);
        assert!(compile(&src.replace("mat2x3 choose", "mat3 choose"), true, true).is_err());
    }

    #[test]
    fn webgl2_constructor_postfix_operations_are_left_to_right() {
        let src="#version 300 es\nvoid main(){int n=2;mat2 m=mat2(n++,vec3(n++));gl_Position=vec4(m[0],m[1][1],float(n));}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [2., 3., 3., 4.]);
    }

    #[test]
    fn webgl2_layouts_validate_the_interface_and_match_effective_order() {
        let vertex = |declarations: &str| {
            compile(
                &format!("#version 300 es\n{declarations} void main(){{gl_Position=vec4(1.);}}"),
                true,
                true,
            )
        };
        let fragment = |declarations: &str| {
            compile(
            &format!("#version 300 es\nprecision highp float;{declarations} out vec4 c;void main(){{c=vec4(1.);}}"),
            false,true)
        };
        for declaration in [
            "layout(std140) uniform float f;",
            "layout(row_major) uniform mat2 m;",
            "layout(location=0) uniform float f;",
            "layout(location=0) uniform B{float f;};",
            "layout(location=0) out vec4 v;",
            "layout(location=08) in vec4 a;",
            "layout(location=1.0) in vec4 a;",
            "layout(shared) uniform;",
            "layout(packed) uniform;",
            "uniform B{layout(std140) mat2 m;};",
        ] {
            assert!(vertex(declaration).is_err(), "{declaration}");
        }
        assert!(fragment("layout(location=0) in vec2 v;").is_err());
        assert!(fragment("layout(location=1) out vec4 other;").is_err());
        assert!(compile("#version 300 es\nout highp vec4 a;layout(location=1) out highp vec4 b;void main(){a=vec4(0.);b=a;}",false,true).is_err());
        for ty in ["float", "vec2", "mat2"] {
            let block = |order: &str| format!("uniform B{{layout({order}) {ty} value;}};");
            let vs = vertex(&block("column_major,row_major")).unwrap();
            let fs = fragment(&block("row_major,column_major")).unwrap();
            assert!(
                Program::link(vs.clone(), fs, &HashMap::new()).is_err(),
                "{ty}"
            );
            let fs = fragment(&block("row_major")).unwrap();
            assert!(Program::link(vs, fs, &HashMap::new()).is_ok(), "{ty}");
        }
    }

    #[test]
    fn webgl2_row_major_blocks_inherit_and_override_matrix_order() {
        for layout in [
            "shared",
            "packed",
            "shared,row_major",
            "column_major,shared",
        ] {
            let src=format!("#version 300 es\nlayout({layout}) uniform Values{{mat2 m;}};void main(){{gl_Position=vec4(m[0],m[1]);}}");
            assert!(compile(&src, true, true).is_err());
        }
        let src="#version 300 es\nstruct Item {mat2x3 a;};layout(std140,row_major) uniform U{Item data;layout(column_major) mat2x3 b;mat2x3 c[2];};mediump float add(highp float a,highp float b){return a+b;}void main(){gl_Position=vec4(add(data.a[1][2],b[1][2]),c[1][0]);}";
        let shader = compile(src, true, true).unwrap();
        let fields = &shader.blocks[0].members;
        assert_eq!(
            fields
                .iter()
                .map(|m| (m.offset, m.row_major, m.array_stride))
                .collect::<Vec<_>>(),
            [(0, true, 0), (48, false, 0), (80, true, 48)]
        );
        let mut data = [[0.; 4]; 11];
        data[2][1] = 3.;
        data[4][2] = 4.;
        data[8][0] = 5.;
        data[9][0] = 6.;
        data[10][0] = 7.;
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &data, 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [7., 5., 6., 7.]);
    }

    #[test]
    fn webgl2_integer_vertex_ids_keep_low_bits() {
        let vs = compile(
            "#version 300 es\nflat out int id;void main(){id=gl_VertexID;gl_Position=vec4(0.);}",
            true,
            true,
        )
        .unwrap();
        let fs = compile(
            "#version 300 es\nflat in int id;out highp int value;void main(){value=id;}",
            false,
            true,
        )
        .unwrap();
        let p = Program::link(vs, fs, &HashMap::new()).unwrap();
        let (_, kind, expr) = &p.vertex.varying_out[0];
        for i in [16777217, 2147483645, 2147483647] {
            let values = expr.eval(&[[0.; 4]; MAX_ATTRIBUTES], *kind, &[], &[], 0, i);
            assert_eq!(values[0].to_bits(), i as u32);
        }
    }

    #[test]
    fn webgl2_dynamic_block_matrix_indices_respect_row_major_stride() {
        let src = "#version 300 es\nlayout(std140,row_major) uniform U { mat2x3 m[2]; } u;
            void main(){int i=int(u.m[0][0][0]);gl_Position=vec4(u.m[i][1],1.);}";
        let shader = compile(src, true, true).unwrap();
        let mut data = [[0.; 4]; 6];
        data[0][0] = 1.;
        for (i, row) in data[3..].iter_mut().enumerate() {
            row[1] = 5. + i as f32;
        }
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &data, 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [5., 6., 7., 1.]);
    }

    #[test]
    fn webgl2_fragment_outputs_and_samplers_require_constant_indices() {
        let header = "#version 300 es\nprecision highp float;uniform int u;const uint N=2u;";
        for body in [
            "out vec4 c[2];void main(){c[I]=vec4(1.);}",
            "out vec4 c[2];void main(){c[0]=vec4(1.);c[1].xy=c[I].yx;}",
            "uniform sampler2D t[2];out vec4 c;void main(){c=texture(t[I],vec2(0.));}",
            "struct S{sampler2D t[2];};uniform S s;out vec4 c;void main(){c=texture(s.t[I],vec2(0.));}",
            "uniform sampler2D t[2];out vec4 c;vec4 f(sampler2D s){return texture(s,vec2(0.));}void main(){c=f(t[I]);}",
            "uniform sampler2D t[2];out vec4 c;vec4 f(sampler2D s[2]){return texture(s[I],vec2(0.));}void main(){c=f(t);}",
        ] {
            let test=|expr: &str|compile(&format!("{header}{}",body.replace("[I]",&format!("[{expr}]"))),false,true);
            for valid in ["0u","N-1u","0x1","max(0,1)"] {
                assert!(test(valid).is_ok(),"{body} {valid}");
            }
            for invalid in ["1+1","-1","u","gl_FragCoord.x","int(gl_FragCoord.x)","true","0xffffffffu"] {
                assert!(test(invalid).is_err(),"{body} {invalid}");
            }
        }
    }

    #[test]
    fn webgl2_only_sampled_arguments_are_active_across_calls() {
        let src = "#version 300 es\nprecision highp float;
            uniform sampler2D a[3];uniform sampler2D b;uniform sampler2D unused;
            out vec4 c;
            vec4 dead(){return texture(unused,vec2(0.));}
            vec4 sampleOne(sampler2D x, sampler2D y){return texture(y,vec2(.5));}
            vec4 nested(sampler2D z[3]){return sampleOne(z[0],z[1]);}
            void main(){c=nested(a);c+=sampleOne(unused,b);}";
        let stage = compile(src, false, true).unwrap();
        assert_eq!(stage.sampled_units().collect::<Vec<_>>(), [(0, 1), (1, 0)]);
        let vertex = compile(
            "#version 300 es\nvoid main(){gl_Position=vec4(0.);}",
            true,
            true,
        )
        .unwrap();
        let linked = Program::link(vertex, stage, &HashMap::new()).unwrap();
        assert_eq!(
            linked
                .reflected_uniforms()
                .map(|u| (u.active_name(), u.count))
                .collect::<Vec<_>>(),
            [("a[0]".to_owned(), 2), ("b".to_owned(), 1)]
        );
    }

    #[test]
    fn webgl2_sampler_arguments_retain_type_and_selected_uniform() {
        let src = "#version 300 es\nprecision highp float;uniform sampler2D t[3];out vec4 c;
            vec4 f(sampler2D s){return texture(s,vec2(.5));}
            void main(){c=f(t[1+1])+f(t[0u]);}";
        let stage = compile(src, false, true).unwrap();
        assert_eq!(stage.sampled_units().collect::<Vec<_>>(), [(0, 2), (0, 0)]);
        for bad in ["out sampler2D", "inout sampler2D", "samplerCube", "float"] {
            assert!(compile(
                &src.replace("sampler2D s", &format!("{bad} s")),
                false,
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl2_fragment_output_can_be_read_after_assignment() {
        let fs = "#version 300 es\nprecision highp float;out vec4 color;
            void main(){color=vec4(0.,1.,0.,1.);color=color.yxzw;}";
        let shader = compile(fs, false, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [1., 0., 0., 1.]
        );
    }

    #[test]
    fn webgl2_vector_integer_conversion_truncates_each_component() {
        let src="#version 300 es\nvoid main(){ivec2 pair=ivec2(vec2(-2.75,1.5));uvec2 other=uvec2(3.99,8.5);gl_Position=vec4(+pair,other);}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [-2., 1., 3., 8.]);
    }

    #[test]
    fn webgl2_local_swizzle_assignment_reads_before_writing() {
        let src = "void main(){vec4 v=vec4(1.,2.,3.,4.);v.xy=v.yx;v.zw+=vec2(1.);gl_Position=v;}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [2., 1., 4., 5.]);
        assert!(compile(&src.replace("v.xy=", "v.xx="), true, true).is_err());
    }

    #[test]
    fn webgl2_constant_matrices_and_float_suffixes() {
        let src="#version 300 es\nconst lowp mat2 m=mat2(1.0f,2.,3.,4.);void main(){lowp mat2 a=m+0.5F;gl_Position=vec4(+a[0],a[1]);}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(
            inputs.eval(&shader.output, Kind::Float),
            [1.5, 2.5, 3.5, 4.5]
        );
        assert!(compile("void main(){gl_Position=vec4(1.0f);}", true, true).is_err());
    }

    #[test]
    fn webgl2_precise_fragment_locals_accept_sampled_values() {
        let src="#version 300 es\nin highp vec2 uv;uniform highp sampler2D image;out highp vec4 c;void main(void){highp vec4 sum=vec4(0.);sum+=texture(image,uv);c=sum;}";
        assert!(compile(src, false, true).is_ok());
        assert!(compile(
            &src.replace("highp vec4 sum", "highp bvec4 sum"),
            false,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_conditional_macros_and_helper_locals() {
        let src="#ifdef GL_ES\n#ifndef GL_EXT_draw_buffers\nfloat f(float a){float x=abs(a);if(x>1.)return 1.;return x;}\n#else\n#error unexpected extension\n#endif\n#endif\nvoid main(){gl_Position=vec4(f(-2.));}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1.; 4]);
        assert!(compile(&src.replacen("#endif", "", 1), true, true).is_err());
    }

    #[test]
    fn webgl2_nested_arrays_are_forbidden_in_sequence_and_conditional_expressions() {
        for expr in ["(x,y)", "(true,x)", "(x,true)", "true ? x : y"] {
            let src=format!("#version 300 es\nstruct Inner{{bool a[3];}};struct Outer{{Inner inner;}};void main(){{Outer x;Outer y;{expr};gl_Position=vec4(0.);}}");
            assert!(compile(&src, true, true).is_err(), "{expr}");
            assert!(
                compile(&src.replace("a[3]", "a"), true, true).is_ok(),
                "{expr}"
            );
        }
    }

    #[test]
    fn webgl2_legacy_loop_bounds_accept_signed_constants_and_fractional_steps() {
        let src = "void main(){float x=0.;for(int i=-2;i<2;i++){x+=1.;}
            for(float f=-1.;f<1.;f+=0.5){x+=f;}gl_Position=vec4(x);}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [3.; 4]);
        assert!(compile(&src.replace("f+=0.5", "f-=0.5"), true, true).is_err());
        assert!(compile(&src.replace("-2;", "-2147483649;"), true, true).is_err());
    }

    #[test]
    fn webgl2_legacy_constant_lists_keep_earlier_globals_and_prototypes() {
        let src = "float scale(float x); struct S { float x; } data;
            uniform float u; const float a=2.,b=3.;
            void main(){data.x=scale(b);gl_Position=vec4(data.x+u);}
            float scale(float x){return a*x;}";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &shader.uniforms, &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [6.; 4]);
    }

    #[test]
    fn webgl2_anonymous_records_have_distinct_types_per_declaration() {
        let src = "#version 300 es\nvoid main(){
            struct {float x;} a,b;
            struct {float x;} c;
            a.x=1.; b=a; c.x=2.;
            gl_Position=vec4(a.x,b.x,c.x,1.);
        }";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 1., 2., 1.]);
        assert!(compile(&src.replace("b=a;", "b=c;"), true, true).is_err());
    }

    #[test]
    fn webgl2_inline_global_structures_can_precede_interface_declarations() {
        let src="#version 300 es\nstruct Scale { float factor; } globalScale;
            const struct Offset { vec2 xy; } bias=Offset(vec2(1.,2.));
            uniform Scale u;
            void main(){globalScale.factor=u.factor;gl_Position=vec4(bias.xy*globalScale.factor,0.,1.);}";
        let mut shader = compile(src, true, true).unwrap();
        shader.uniforms[0].data[0] = 3.;
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &shader.uniforms, &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [3., 6., 0., 1.]);
        assert!(compile(
            &src.replace("globalScale.factor=u.factor;", "bias.xy=vec2(0.);"),
            true,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_indexed_record_writes_use_field_offsets_and_check_each_dimension() {
        let src="#version 300 es\nstruct Item {float pad;vec2 xy[2];};struct Row {int n; Item items[2];};
        void main() {
            Row a[2];int i=1;int j=0;int k=1;
            a[i].n=3;
            a[i].items[j++].xy[k].yx=vec2(2.,1.);
            a[i].items[0].xy[k][0]+=1.;
            a[i].items[j-2].xy[k]=vec2(9.);
            a[i].items[0].xy[k-2]=vec2(9.);
            gl_Position=vec4(a[1].items[0].xy[1],float(a[1].n),float(j));
        }";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [2., 2., 3., 1.]);
    }

    #[test]
    fn webgl2_boolean_mix_selects_components_and_integer_bounds_preserve_bits() {
        let src = "#version 300 es\nvoid main(){
            float bad=uintBitsToFloat(0x7fc00000u);
            vec2 selected=mix(vec2(bad,2.),vec2(1.,bad),bvec2(true,false));
            uvec2 bounded=clamp(uvec2(4294967295u,1u),16777217u,4294967293u);
            gl_Position=vec4(selected,all(equal(bounded,uvec2(4294967293u,16777217u))),
                min(16777217,16777219)==16777217 && max(-16777217,-16777219)==-16777217);
        }";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 2., 1., 1.]);
        for invalid in ["true", "bvec3(true)", "ivec2(1)"] {
            assert!(compile(&src.replace("bvec2(true,false)", invalid), true, true).is_err());
        }
    }

    #[test]
    fn webgl2_integer_abs_and_float_classification_keep_input_precision() {
        let src = "#version 300 es\nvoid main(){
            bool inf;
            inf = isinf(uintBitsToFloat(0x7f800000u));
            bvec2 nan = isnan(vec2(0.,uintBitsToFloat(0x7fc00000u)));
            float whole;
            float frac = modf(-2.5, whole);
            gl_Position = vec4(abs(-205319572)==205319572, inf, nan.y && !nan.x, whole+frac);
        }";
        let shader = compile(src, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 1., 1., -2.5]);
    }

    #[test]
    fn webgl2_assignment_results_sequence_expressions_and_matrix_negation() {
        for (body, expected) in [
            (
                "float a=3.;float b=0.;b=a*=2.;gl_Position=vec4(a,b,a+b,1.);",
                [6., 6., 12., 1.],
            ),
            ("vec4 a=vec4(2.);gl_Position=(a,a+vec4(1.),a+a);", [4.; 4]),
            (
                "mat2 a=mat2(2.);mat2 b=-a;gl_Position=vec4(b[0],b[1]);",
                [-2., 0., 0., -2.],
            ),
        ] {
            let shader = compile(
                &format!("#version 300 es\nvoid main(){{{body}}}"),
                true,
                true,
            )
            .unwrap();
            let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
            assert_eq!(inputs.eval(&shader.output, Kind::Float), expected, "{body}");
        }
    }

    #[test]
    fn webgl2_sampler_index_folds_local_constants_and_signed_conversions() {
        let src = "#version 300 es\nprecision highp float;
            uniform sampler2D tex[2]; uniform int u; out vec4 color;
            void main() {
                const int last = int(0xffffffffu) + 2;
                color = texture(tex[last], vec2(0.));
            }";
        let shader = compile(src, false, true).unwrap();
        assert_eq!(shader.sampled_units().collect::<Vec<_>>(), [(0, 1)]);
        for index in ["u", "last + 1", "last - 2"] {
            assert!(compile(
                &src.replace("tex[last]", &format!("tex[{index}]")),
                false,
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl2_sampler_helper_preserves_each_array_binding() {
        let src="precision mediump float;uniform sampler2D tex[2];vec4 readTex(sampler2D s){vec4 v=texture2D(s,vec2(0.));return v;}void main(){gl_FragColor=readTex(tex[1])+readTex(tex[0]);}";
        let shader = compile(src, false, true).unwrap();
        assert_eq!(shader.sampled_units().collect::<Vec<_>>(), [(0, 1), (0, 0)]);
        assert!(compile(&src.replace("tex[1]", "tex[2]"), false, true).is_err());
        assert!(compile(
            &src.replace("sampler2D tex", "samplerCube tex"),
            false,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_matrix_function_argument_uses_column_major_order() {
        let shader=compile("float selectValue(mat2 m,vec2 v){return m[1][0]+v.y;}void main(){gl_Position=vec4(selectValue(mat2(1.,2.,3.,4.),vec2(5.,6.)));}",true,true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [9.; 4]);
    }

    #[test]
    fn webgl2_helper_parameters_have_distinct_components() {
        let shader=compile("vec4 join(vec2 xy, float z, float w){return vec4(xy,z,w>=0.?w:-w);}void main(){gl_Position=join(vec2(1.,2.),3.,-4.);}",true,true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 2., 3., 4.]);
    }

    #[test]
    fn webgl2_geometric_builtins() {
        let shader=compile("void main(){vec3 n=cross(vec3(1.,0.,0.),vec3(0.,1.,0.));vec3 i=vec3(1.,0.,-1.);gl_Position=vec4(reflect(i,n),dot(i,faceforward(n,i,n)));}",true,true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 0., 1., -1.]);
    }

    #[test]
    fn webgl2_math_overloads_and_constants() {
        let shader=compile("const float pi=3.14159265;void main(){vec2 v=sin(vec2(0.,pi*0.5));gl_Position=vec4(clamp(v,0.,1.),mod(-1.5,2.),smoothstep(0.,1.,0.5));}",true,true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [0., 1., 0.5, 0.5]);
        for expr in [
            "sin(1)",
            "max(vec3(1.),vec2(1.))",
            "pow(vec3(1.),1.)",
            "step(vec3(1.),1.)",
        ] {
            assert!(compile(
                &format!("void main(){{gl_Position=vec4({expr});}}"),
                true,
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl2_implicit_arithmetic_conversions_are_rejected() {
        for body in [
            "float a=-1;",
            "vec3 b=vec3(1.)*2;",
            "bool b=ivec2(1)==vec2(1.);",
            "int i=2;float a=i;",
            "float f=true?1.:2;",
        ] {
            let source = format!("void main(){{{body}}}");
            assert!(compile(&source, true, true).is_err(), "{source}");
        }
        assert!(compile(
            "void main(){int i=2;float a=float(i);gl_Position=vec4(a);}",
            true,
            true
        )
        .is_ok());
    }

    #[test]
    fn webgl2_dynamic_uniform_subscript_is_bounded() {
        let mut shader = compile(
            "uniform vec4 colors[1023];uniform int i;void main(){gl_Position=colors[i];}",
            true,
            true,
        )
        .unwrap();
        shader.uniforms[0].data[4091] = 7.;
        for (i, expected) in [(-1., 0.), (1022., 7.), (1023., 0.)] {
            shader.uniforms[1].data[0] = i;
            let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &shader.uniforms, &[], 0, 0);
            assert_eq!(inputs.eval(&shader.output, Kind::Float)[3], expected);
        }
    }

    #[test]
    fn webgl2_vertex_reads_follow_selected_overloads() {
        let fragment = compile(
            "#version 300 es\nprecision highp float;out vec4 c;void main(){c=vec4(1.);}",
            false,
            true,
        )
        .unwrap();
        for (arg, matrix) in [("1.", false), ("1", true)] {
            let source = format!(
                "#version 300 es\nlayout(location=0) in vec4 pos;
                layout(location=3) in mat2x4 extra;
                vec4 f(int k){{return extra[0]+vec4(gl_InstanceID);}}
                vec4 f(float k){{return pos;}}
                vec4 nested(){{return f({arg});}}
                void main(){{gl_Position=nested();}}"
            );
            let vertex = compile(&source, true, true).unwrap();
            assert_eq!(vertex.active[0], !matrix);
            assert_eq!(&vertex.active[1..3], &[matrix; 2]);
            let program = Program::link(vertex, fragment.clone(), &HashMap::new()).unwrap();
            let names = program
                .vertex
                .reflected_attributes()
                .map(|(name, _)| name)
                .collect::<Vec<_>>();
            if matrix {
                assert_eq!(&program.locations[1..3], &[3, 4]);
                assert_eq!(names, ["extra", "gl_InstanceID"]);
            } else {
                assert_eq!(names, ["pos"]);
            }
        }
    }

    #[test]
    fn webgl2_builtin_inputs_and_compound_output() {
        let shader=compile("#version 300 es\n// gl_InstanceID\nuniform mat2 m;void main(){gl_Position=vec4(gl_VertexID%2,0,0,1);gl_Position.x+=m[0][0];}",true,true).unwrap();
        assert_eq!(
            shader.reflected_attributes().collect::<Vec<_>>(),
            [("gl_VertexID", 0x1404)]
        );
        assert!(compile(
            "uniform mat4 matrix;void main(){gl_Position.x+=matrix[0][0];}",
            true,
            true
        )
        .is_ok());
    }

    #[test]
    fn webgl2_array_results_and_global_writes_follow_execution_order() {
        let vertex = compile(
            "#version 300 es\nuniform float padding; void main(){gl_Position=vec4(padding);}",
            true,
            true,
        )
        .unwrap();
        let fragment = compile(
            "#version 300 es\nprecision highp float;
            uniform bool enabled;
            out vec4 color;
            int calls=0;
            int[3] next(int x){calls++; return int[3](x,x+1,x+2);}
            bool check(int[3] v){return v[2]==7;}
            void main(){
                int a[3]=next(5);
                bool ok=enabled && check(next(5));
                int i=0;
                do { ++i; if(i>3){break;} } while(enabled && check(next(5)));
                float count=float(calls);
                int x=(a=next(1))[2];
                color=vec4(count,float(i),float(x),ok?1.:0.);
            }",
            false,
            true,
        )
        .unwrap();
        let mut program = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        for (enabled, expected) in [
            (1., [5., 4., 3., 1.]),
            (0., [1., 1., 3., 0.]),
            (1., [5., 4., 3., 1.]),
        ] {
            program.uniforms[1].data[0] = enabled;
            let Some((Fragment::Normalized(pixel), _)) = program.shade(
                0,
                [Interpolants::default(); 3],
                [0.; 4],
                &[],
                &mut sample_buffer(),
                |_, _, _, _, _| unreachable!(),
            ) else {
                panic!()
            };
            assert_eq!(pixel, expected);
        }
    }

    #[test]
    fn webgl2_derivatives_sample_neighboring_texels() {
        let vs = "#version 300 es\nvoid main(){gl_Position=vec4(1.);}";
        let fs = "#version 300 es\nprecision highp float;uniform sampler2D t;out vec4 c;
            void main(){vec4 x=texture(t,gl_FragCoord.xy);c=fwidth(x);}";
        let p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        let Some((Fragment::Normalized(color), _)) = p.shade(
            0,
            [Interpolants::default(); 3],
            [0.5; 4],
            &[],
            &mut sample_buffer(),
            |_, _, uv, _, _| Fragment::Normalized([uv[0], uv[1], uv[0] - uv[1], 1.]),
        ) else {
            panic!()
        };
        assert_eq!(color, [1., 1., 2., 0.]);
    }

    #[test]
    fn webgl2_uniform_structure_linking_checks_field_order_precision_and_type_name() {
        let vs="precision mediump float;uniform struct S{vec4 a;vec4 b;} u;void main(){gl_Position=u.a;}";
        let fs="precision mediump float;struct S{vec4 a;vec4 b;};uniform S u;void main(){gl_FragColor=u.b;}";
        let link = |fragment: &str| {
            Program::link(
                compile(vs, true, true).unwrap(),
                compile(fragment, false, true).unwrap(),
                &HashMap::new(),
            )
        };
        assert!(link(fs).is_ok());
        for bad in [
            fs.replace("vec4 a;vec4 b;", "vec4 b;vec4 a;"),
            fs.replace("mediump", "highp"),
            fs.replace(" S", " T"),
        ] {
            assert!(link(&bad).is_err());
        }
        let shader=compile("struct S{vec2 xy;};uniform struct{S items[2];} u;void main(){gl_Position=vec4(u.items[0].xy,u.items[1].xy);}",true,true).unwrap();
        assert_eq!(shader.uniforms[1].name, "u.items[1].xy");
    }

    #[test]
    fn webgl2_legacy_array_fields_are_addressable_but_not_assignable_as_records() {
        let src="struct A{float x[2];};void main(){A a;A b;b.x[0]=2.0;a.x[0]=b.x[0];gl_Position=vec4(a.x[0]);}";
        assert!(compile(src, true, true).is_ok());
        for expr in ["a=b", "bool c=a==b"] {
            assert!(compile(&src.replace("a.x[0]=b.x[0]", expr), true, true).is_err());
        }
    }

    #[test]
    fn webgl2_early_main_returns_keep_outputs_and_uniform_lists() {
        let src="uniform float a,b[2],c;void main(){if(a==0.){gl_Position=vec4(c);return;}gl_Position=vec4(1.);}";
        let mut shader = compile(src, true, true).unwrap();
        assert_eq!(shader.uniforms[1].count, 2);
        shader.uniforms[2].data[0] = 0.5;
        assert_eq!(
            shader.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &shader.uniforms,
                &[],
                0,
                0
            ),
            [0.5; 4]
        );
        assert!(compile(&src.replace("a,b[2],c", "a,b[2],a"), true, true).is_err());
    }

    #[test]
    fn webgl2_hexadecimal_and_large_float_literals_have_independent_types() {
        let src = "void main(){highp float huge=1E100; int i=0x1E+1;gl_Position=vec4(float(i));}";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [31.; 4]
        );
        assert!(compile(&src.replace("0x1E", "0x1Z"), true, true).is_err());
    }

    #[test]
    fn webgl2_structure_types_can_shadow_outer_declarations() {
        let src="struct S{bool u;};void main(){S S;{struct S{vec4 a;};S x;x.a=vec4(1.);gl_Position=x.a;}}";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [1.; 4]
        );
        for bad in [
            src.replace("S x;", "struct S{int b;};S x;"),
            src.replace("bool u", "bool return"),
            src.replace("S x;", "S __x;"),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_texture_sampling_in_ordered_branches_and_loops() {
        let vs = "#version 300 es\nuniform float k; void main(){gl_Position=vec4(k);}";
        let fs="#version 300 es\nprecision highp float;uniform sampler2D image[2];out vec4 color;
            void main(){int i=0;color=vec4(0.);while(i<2){if(i==1)color=texture(image[1],gl_FragCoord.xy*0.5);i++;}}";
        let mut p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(p.fragment.sampled_units().collect::<Vec<_>>(), [(1, 1)]);
        p.uniforms[1].data[1] = 3.;
        let value = p.shade(
            0,
            [Interpolants::default(); 3],
            [0.5, 1., 0., 1.],
            &[],
            &mut sample_buffer(),
            |unit, op, coord, lod, ty| {
                assert_eq!((unit, lod, ty), (3, 0., 0x8b5e));
                if coord == [0.25, 0.5, 0., 0.] {
                    let LookupOp::Implicit(helpers, _) = op else {
                        panic!()
                    };
                    assert_eq!(helpers, [[0.75, 0.5, 0., 0.], [0.25, 1., 0., 0.]]);
                }
                Fragment::Normalized([coord[0], coord[1], 0., 1.])
            },
        );
        assert!(matches!(
            value,
            Some((Fragment::Normalized([0.25, 0.5, 0., 1.]), _))
        ));
        for bad in [
            fs.replace("image[1]", "image[2]"),
            fs.replace("gl_FragCoord.xy", "gl_FragCoord.xyz"),
            fs.replace("texture(", "texture2D("),
        ] {
            assert!(compile(&bad, false, true).is_err());
        }
    }

    #[test]
    fn webgl2_ordered_vertex_fetch_preserves_unsigned_texels() {
        let src = "#version 300 es\nuniform highp usampler2D src;
            void main(){uvec4 c;do { c=texelFetch(src,ivec2(3,1),0); } while(false);
                gl_Position=vec4(float(c.x==4294967295u),vec3(c.yzw));}";
        let shader = compile(src, true, true).unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let mut samples = sample_buffer();
        let stage = Inputs::vertex(&attrs, &shader.uniforms, &[], 0, 0).sample(
            &shader,
            None,
            &mut samples,
            &|_, op, coord, lod, _| {
                assert!(matches!(op, LookupOp::Fetch(_)));
                assert_eq!(coord, [3., 1., 0., 0.]);
                assert_eq!(lod, 0.);
                Fragment::Integer([u32::MAX, 3, 2, 1])
            },
        );
        assert_eq!(stage.eval(&shader.output, Kind::Float), [1., 3., 2., 1.]);
    }

    #[test]
    fn webgl2_shader_character_set_applies_to_active_tokens() {
        let src = "// 文
#ifdef HIDDEN
文
#endif
void main(){/* 文 */gl_Position=vec4(1.);}";
        assert!(compile(src, true, true).is_ok());
        for bad in [
            src.replace("gl_Position", "文"),
            src.replace("HIDDEN", "GL_ES"),
            "attribute vec4 webgl_user;void main(){gl_Position=webgl_user;}".into(),
            "struct S{float _webgl_user;};void main(){}".into(),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_legacy_compound_assignments_preserve_the_target_shape() {
        for (lhs, rhs, op, ok) in [
            ("vec3", "mat3", "*=", true),
            ("vec3", "float", "+=", true),
            ("float", "vec3", "+=", false),
            ("ivec2", "float", "/=", false),
            ("mat2", "mat3", "*=", false),
        ] {
            let src=format!("uniform {lhs} l;uniform {rhs} r;void main(){{{lhs} x=l;x{op}r;gl_Position=vec4(1.);}}");
            assert_eq!(compile(&src, true, true).is_ok(), ok, "{src}");
        }
    }

    #[test]
    fn webgl2_overloaded_helpers_can_write_components_and_read_record_arrays() {
        let src = "struct Light{int index;vec2 color;};
        const int count=1;
        vec2 readColor(vec2 v){v.x=v.y=0.5;return v;}
        vec2 readColor(mat2 m){return m[0];}
        void main(){Light lights[count];lights[0].color=readColor(vec2(0.));
            vec2 color=vec2(0.);
            for(int i=0;i<count;i++){color+=lights[i].color;}
            gl_Position=vec4(color,readColor(mat2(1.)));
        }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [0.5, 0.5, 1., 0.]
        );
    }

    #[test]
    fn webgl2_default_uniform_arrays_keep_each_structure_index() {
        let src = "struct Entry {vec2 xy[2]; mat2 m;}; uniform Entry data[2];
            void main(){gl_Position=vec4(data[0].xy[1],data[1].m[0]);}";
        let mut shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .uniforms
                .iter()
                .map(Uniform::active_name)
                .collect::<Vec<_>>(),
            ["data[0].xy[0]", "data[0].m", "data[1].xy[0]", "data[1].m"]
        );
        shader.uniforms[0].data[2..].copy_from_slice(&[2., 3.]);
        shader.uniforms[3].data[..2].copy_from_slice(&[4., 5.]);
        assert_eq!(
            shader.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &shader.uniforms,
                &[],
                0,
                0
            ),
            [2., 3., 4., 5.]
        );
        assert!(compile(&src.replace("data[0].xy[1]", "data[0].xy[2]"), true, true).is_err());
    }

    #[test]
    fn webgl2_prototypes_before_uniforms_and_local_constant_extents() {
        let src = "float value(float);
            uniform vec4 data[2];
            void main(){
                const int n=2;
                vec4 data[n+n];
                data[3]=vec4(1.);
                for(float f=0.0;f!=3.0;++f){data[3]+=vec4(value(f));}
                gl_Position=data[3];
            }
            float value(float x){return x;}";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &shader.uniforms,
                &[],
                0,
                0
            ),
            [4.; 4]
        );
        for bad in [
            src.replace("f!=3.0", "f!=3.5"),
            src.replace("const int n", "int n"),
            src.replace("float value(float);", "vec2 value(float);"),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_large_local_matrix_arrays_are_bounded() {
        let src = "#version 300 es
            void main(){
                mat4 m[48]; int i=47;
                do {m[i]=mat4(2.);} while(false);
                gl_Position=m[i][3];
            }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [0., 0., 0., 2.]
        );
        assert!(compile(
            &src.replace("mat4 m[48];", "mat4 a[64]; mat4 b[64]; mat4 m[48];"),
            true,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_inline_structures_and_ordered_fragment_discard() {
        let src = "#version 300 es
            precision mediump float;out vec4 color;
            void main(){
                const struct A {vec2 v;} a=A(vec2(1.,2.));
                for(int i=0;i<2;++i){if(a.v[i]>1.)discard;}
                color=vec4(A(vec2(1.)).v,0.,1.);
            }";
        let shader = compile(src, false, true).unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let inputs = Inputs::vertex(&attrs, &[], &[], 0, 0);
        assert_eq!(inputs.read(&shader.discard[0]), 1.);
        let shader = compile(&src.replace(">1.", ">2."), false, true).unwrap();
        assert_eq!(inputs.read(&shader.discard[0]), 0.);
        assert_eq!(inputs.eval(&shader.output, Kind::Float), [1., 1., 0., 1.]);
    }

    #[test]
    fn webgl2_constant_loops_and_qualified_uniform_paths() {
        let src =
            "struct A{vec4 rgba;};struct B{A a;};uniform B u;void main(){gl_Position=u.a.rgba;}";
        assert!(compile(src, true, true).is_ok());
        let src="uniform vec4 values[128];void main(){vec4 c=vec4(0.);for(int i=0;i<128;++i){c+=values[i];}gl_Position=c;}";
        assert!(compile(src, true, true).is_ok());
    }

    #[test]
    fn webgl2_depth_record_is_nominal_and_read_only() {
        for version in ["", "#version 300 es\n"] {
            let vertex = |body: &str| {
                compile(
                    &format!("{version}void main(){{{body}gl_Position=vec4(1.);}}"),
                    true,
                    true,
                )
            };
            for body in [
                "gl_DepthRangeParameters a=gl_DepthRange; a.near=.5;",
                "gl_DepthRangeParameters a[2]; a[1]=gl_DepthRange;",
                "gl_DepthRangeParameters a=gl_DepthRangeParameters(.0,1.,1.);",
            ] {
                assert!(vertex(body).is_ok(), "{body}");
            }
            for body in [
                "gl_DepthRange.near=.5;",
                "gl_DepthRange=gl_DepthRangeParameters(.0,1.,1.);",
                "float f=gl_DepthRange;",
                "gl_DepthRangeParameters a=gl_DepthRangeParameters(.0,1.);",
                "gl_DepthRangeParameters a=gl_DepthRangeParameters(0,1,1);",
                "struct S{float near,far,diff;}; S a=gl_DepthRange;",
            ] {
                assert!(vertex(body).is_err(), "{body}");
            }
            let shader = vertex("float f=gl_DepthRange /* gap */ . /* gap */ diff;").unwrap();
            assert_eq!(shader.uniforms.len(), 1);
            assert_eq!(shader.uniforms[0].name, "gl_DepthRange.diff");
        }
    }

    #[test]
    fn webgl2_member_paths_preserve_numeric_token_boundaries() {
        let (source, _) =
            preprocess::preprocess("vec4 a=vec4(.5,1.,2.0,3.); a . xy = a. zw; 1. e3", true)
                .unwrap();
        assert_eq!(source, "vec4 a=vec4(.5,1.,2.0,3.); a.xy = a.zw; 1. e3");
        let source="#version 300 es\n#define GET(v,k) v . k\nvoid main(){vec4 a=vec4(1.); gl_Position=GET(a,xyzw);}";
        assert!(compile(source, true, true).is_ok());
    }

    #[test]
    fn webgl2_ordered_float_literals_match_attribute_precision() {
        let src="attribute vec4 a;void main(){bool matches;matches=a.x==0.2;gl_Position=vec4(float(matches));}";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader.output.eval(
                &[[0.2_f32 as f64; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &[],
                &[],
                0,
                0
            ),
            [1.; 4]
        );
        let shader=compile("void main(){gl_Position=vec4(gl_DepthRange.far,gl_DepthRange.near,gl_DepthRange.far,1.);}",true,true).unwrap();
        assert_eq!(
            shader
                .uniforms
                .iter()
                .map(|u| u.name.as_str())
                .collect::<Vec<_>>(),
            ["gl_DepthRange.near", "gl_DepthRange.far"]
        );
    }

    #[test]
    fn webgl2_ordered_vector_writes_evaluate_the_rhs_once() {
        let src = "#version 300 es
        void main(){
            vec4 a=vec4(1.,2.,3.,4.);
            vec4 b=vec4(0.);
            do {b.xy=a.wzyx.zw++;} while(false);
            if(all(equal(b.xy,vec2(2.,1.))) && any(not(lessThan(a.xy,b.xy)))){a.zw=b.yx;}
            gl_Position=a;
        }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [2., 3., 1., 2.]
        );
        assert!(compile(&src.replace("b.xy=", "b.xx="), true, true).is_err());
    }

    #[test]
    fn webgl2_preprocessor_conditionals_and_legacy_type_errors() {
        let src = "#version 100
        #extension all : warn
        #define A 1
        #define B (A + 2)
        #if defined(MISSING)
        invalid
        #elif (A==1)
        void main(){gl_Position=vec4(B);}
        #else
        invalid
        #endif";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [3.; 4]
        );
        for bad in [
            "#pragma debug(on)\n#version 100\nvoid main(){}",
            "#extension all : enable\nvoid main(){}",
            "#extension unknown : require\nvoid main(){}",
            "void main(){int a[2],b[2];bool c=a==b;}",
            "void main(){int i=08;}",
            "vec2 f(){vec2 v;return v;}void main(){const vec2 a=f();}",
        ] {
            assert!(compile(bad, true, true).is_err(), "{bad}");
        }
    }

    #[test]
    fn webgl2_legacy_loop_indices_are_constant_bounded_and_read_only() {
        let src = "const int size=2; uniform vec2 positions[size];
        void main(){
            vec2 p[size]; p[0]=positions[0];p[1]=positions[1];
            float x=0.;
            for(int i=1;i<=101;i+=2){
                if(i==3) continue;
                if(i==9) break;
                x+=float(i);
            }
            gl_Position=vec4(p[1],x,float(true^^false&&true));
        }";
        let shader = compile(src, true, true).unwrap();
        let mut uniforms = shader.uniforms.clone();
        uniforms[0].data.copy_from_slice(&[2., 3., 4., 5.]);
        assert_eq!(
            shader.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &uniforms,
                &[],
                0,
                0
            ),
            [4., 5., 13., 1.]
        );
        for bad in [
            src.replace("i+=2", "i+=0"),
            src.replace("i<=101", "i<=int(x)"),
            src.replace("x+=float(i);", "i++;"),
            src.replace("positions[1];", "(positions[1]=vec2(0.));"),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_ordered_geometric_functions_and_partial_last_argument() {
        let src = "#version 300 es
        void main(){
            vec3 a=normalize(vec3(2.,0.,0.));
            vec3 b=vec3(0.,1.,0.);
            vec3 n;
            do {n=cross(a,b);} while(false);
            vec3 v=vec3(+a.x,vec4(0.,-1.,3.,4.));
            gl_Position=vec4(dot(reflect(v,n),n),faceforward(n,v,n).z,refract(v,n,1.).z,dot(a,b));
        }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [1., 1., -1., 0.]
        );
        for bad in [
            src.replace("cross(a,b)", "cross(a.xy,b.xy)"),
            src.replace("dot(a,b)", "dot(a,b.xy)"),
            src.replace("vec3(+a.x,", "vec3(a,"),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_nested_record_copies_retain_field_types() {
        let src = "void main(){
            struct A {mat2 m; bool flag;};
            struct B {float x; A a;};
            B b=B(3.,A(mat2(2.),true));
            B c=b;
            c.a.m[1][1]=4.;
            gl_Position=vec4(b.a.m[1][1],c.a.m[1][1],c.x,float(c.a.flag));
        }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [2., 4., 3., 1.]
        );
        for bad in [
            src.replace("B c=b;", "struct C {float x; A a;}; C c=b;"),
            src.replace("c.x", "c.unknown"),
            src.replace("true", "1.0"),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_forward_helpers_overload_by_shape_and_copy_outputs() {
        let src = "float value(float x);
        float value(const in float x[2]);
        void set(out mat2 p, float x);
        void main(){
            float a[2]; a[0]=2.0; a[1]=4.0;
            mat2 m;
            set(m,value(a));
            gl_Position=vec4(m[0][1],value(a[1]),a[0],a[1]);
        }
        void set(out mat2 p,float x){p=mat2(1.0);p[0][1]=x;}
        float value(const in float x[2]){if(x[0]>0.0)return x[1]+x[0];else return 0.0;}
        float value(float x){x*=2.0;return x;}";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [6., 8., 2., 4.]
        );
        for bad in [
            src.replace("x*=2.0;", "x=value(x);"),
            src.replace("float value(float x);", "int value(float x);"),
            src.replace("x[1]+x[0]", "(x[0]=1.0)"),
            src.replace("value(a[1])", "value(vec2(1.0))"),
        ] {
            assert!(compile(&bad, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_boolean_vector_reductions() {
        let src="#version 300 es\nvoid main(){bvec2 a=bvec2(false,true);gl_Position=vec4(float(all(a)),float(any(a)),vec2(not(a)));}";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [0., 1., 1., 0.]
        );
        assert!(compile(&src.replace("any(a)", "any(vec2(0.))"), true, true).is_err());
        assert!(compile(&src.replace("not(a)", "not(true)"), true, true).is_err());
    }

    #[test]
    fn webgl2_legacy_conditional_helpers_copy_in_and_return_vectors() {
        let vs = "attribute vec4 pos; varying vec4 color;void main(){gl_Position=pos;color=pos;}";
        let fs = "precision mediump float;varying vec4 color;
            vec2 ceiling(vec2 x){
                if(x[0]!=floor(x[0])) x[0]=floor(x[0])+1.0;
                if(x[1]!=floor(x[1])) x[1]=floor(x[1])+1.0;
                return x;
            }
            void main(){vec2 v=color.xy;gl_FragColor=vec4(ceiling(v),v);}";
        let p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        let mut values = [[0.; 4]; MAX_VARYINGS];
        values[0] = [0.25, 0., 0., 1.];
        let v = Interpolants {
            vertices: [&values; 3],
            ..Default::default()
        };
        let Some((Fragment::Normalized(color), _)) = p.shade(
            0,
            [v; 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        ) else {
            panic!()
        };
        assert_eq!(color, [1., 0., 0.25, 0.]);
        assert!(compile(&fs.replace("floor(x[0])", "dFdx(x[0])"), false, true).is_err());
    }

    #[test]
    fn webgl2_uniform_control_flow_derivatives_and_switch_fallthrough() {
        let vs = "#version 300 es\nvoid main(){gl_Position=vec4(1.);}";
        let fs = "#version 300 es\nprecision highp float;uniform int n;out vec4 c;
            void main(){
                mediump float x=0.;
                for(int i=0;i<n;i++) x+=dFdx(gl_FragCoord.x*float(i));
                switch(n){case 0:x=-1.;break;case 3:x+=1.;default:x+=2.;}
                c=vec4(x);
            }";
        let mut p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        for (n, expected) in [(0., -1.), (2., 3.), (3., 6.)] {
            p.uniforms[0].data[0] = n;
            let Some((Fragment::Normalized(color), _)) = p.shade(
                0,
                [Interpolants::default(); 3],
                [0.5; 4],
                &[],
                &mut sample_buffer(),
                |_, _, _, _, _| unreachable!(),
            ) else {
                panic!()
            };
            assert_eq!(color, [expected; 4]);
        }
    }

    #[test]
    fn webgl2_derivatives_and_bit_casts_preserve_fragment_values() {
        let vs = "#version 300 es\nvoid main(){gl_Position=vec4(1.);}";
        let fs = "#version 300 es\nprecision highp float;out vec4 c;
            void main(){
                float n=uintBitsToFloat(floatBitsToUint(-1.25));
                c=vec4(dFdx(gl_FragCoord.x),dFdy(gl_FragCoord.x),fwidth(gl_FragCoord.y*2.),n);
            }";
        let p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        let Some((Fragment::Normalized(color), _)) = p.shade(
            0,
            [Interpolants::default(); 3],
            [0.5; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        ) else {
            panic!()
        };
        assert_eq!(color, [1., 0., 2., -1.25]);
        assert!(compile(&vs.replace("1.", "dFdx(1.)"), true, true).is_err());
        assert!(compile(
            &fs.replace("floatBitsToUint", "floatBitsToInt"),
            false,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_matrix_builtins_preserve_column_order() {
        let src = "#version 300 es\nvoid main(){
            mat2 m=mat2(1.,2.,3.,4.);
            mat2 inv=inverse(m);
            mat3x2 product=outerProduct(vec2(1.,2.),vec3(3.,4.,5.));
            mat2x3 t=transpose(product);
            gl_Position=vec4(determinant(m),inv[0][1],inv[1][0],t[1][2]);
        }";
        let ordered = src.replace("void main(){", "void main(){ if (gl_VertexID != 0) return;");
        let shader = compile(&ordered, true, true).unwrap();
        let inputs = Inputs::vertex(&[[0.; 4]; MAX_ATTRIBUTES], &[], &[], 0, 0);
        assert_eq!(
            inputs.eval(&shader.output, Kind::Float),
            [-2., 1., 1.5, 10.]
        );
        for invalid in [
            ordered.replace("inverse(m)", "inverse(mat2x3(1.))"),
            ordered.replace("determinant(m)", "determinant(product)"),
            ordered.replace("vec2(1.,2.)", "ivec2(1,2)"),
            ordered.replace("transpose(product)", "transpose(1.)"),
        ] {
            assert!(compile(&invalid, true, true).is_err());
        }
        let s = compile(src, true, true).unwrap();
        assert_eq!(
            s.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [-2., 1., 1.5, 10.]
        );
        assert!(compile(
            &src.replace("determinant(m)", "determinant(product)"),
            true,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_runtime_loop_math_uses_builtin_overloads() {
        let src = "#version 300 es\nvoid main(){
            vec4 x=vec4(-3.,-1.,2.,4.);
            int i=0;
            while(i<2){x=clamp(abs(x)-0.5,0.,2.); ++i;}
            gl_Position=mix(x,vec4(0.),0.5);
        }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [0.75, 0., 0.5, 0.75]
        );
        assert!(compile(&src.replace("abs(x)", "abs(x,x)"), true, true).is_err());
    }

    #[test]
    fn webgl2_matrix_products_in_runtime_loops() {
        let src = "#version 300 es\nuniform mat2 m;
            void main(){
                mat2x3 a=mat2x3(1.);
                a[1]=vec3(2.,3.,4.);
                int i=0;
                while(i<2){a*=m; ++i;}
                vec3 v=a*vec2(1.,2.);
                vec2 w=vec3(1.,0.,1.)*a;
                gl_Position=vec4(v,w[1]);
            }";
        let mut shader = compile(src, true, true).unwrap();
        shader.uniforms[0].data[..4].copy_from_slice(&[2., 0., 0., 1.]);
        assert_eq!(
            shader.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &shader.uniforms,
                &[],
                0,
                0
            ),
            [8., 6., 8., 6.]
        );
        assert!(compile(&src.replace("mat2 m", "mat3 m"), true, true).is_err());
    }

    #[test]
    fn webgl2_loop_declarations_follow_statement_scope() {
        let shader = |body: &str| {
            compile(
                &format!(
                    "#version 300 es\nvoid main(){{int i=0;{body}gl_Position=vec4(float(i));}}"
                ),
                true,
                true,
            )
        };
        let vs = shader(
            "do bool i=true; while(i>0);
             while(const bool enter=true){if(enter)i++;break;}
             for(;const bool enter=true;){if(enter)i+=2;break;}
             for(int j=0;bool go=j<2;j++){if(go)i++;}",
        )
        .unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let inputs = Inputs::vertex(&attrs, &[], &[], 0, 0);
        assert_eq!(inputs.eval(&vs.output, Kind::Float), [5.; 4]);
        for invalid in [
            "do bool done=false;while(done);",
            "while(const bool test=i<1)break;",
            "while(const bool test=true){test=false;}",
            "for(;bool go=true;){bool go=false;break;}",
            "for(;bool go=true;)break;if(go)i++;",
            "for(break;true;)break;",
            "for(continue;true;)break;",
            "for(return;true;)break;",
            "for(if(true)i++;true;)break;",
            "for({i++;}true;)break;",
            "for(while(false)i++;true;)break;",
        ] {
            assert!(shader(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn webgl2_loop_continue_targets_the_innermost_step_or_condition() {
        let shader = compile(
            "#version 300 es\n
            void main(){
                int sum=0;
                for(int i=0;i<5;++i){
                    if(i==2) continue;
                    int j=0;
                    do {
                        ++j;
                        if(j==1) continue;
                        sum+=i;
                    } while(j<2);
                    if(i==3) break;
                }
                int k=0;
                while(k<3){ ++k; if(k==2) continue; sum+=k; }
                gl_Position=vec4(float(sum),float(k),0.,1.);
            }",
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [8., 3., 0., 1.]
        );
        assert!(compile("#version 300 es\nvoid main(){continue;}", true, true).is_err());
    }

    #[test]
    fn webgl2_ordered_copy_out_evaluates_subscript_once() {
        let shader = compile(
            "#version 300 es\n
            int index=0;
            int advance(){return index++;}
            void bump(inout float v){v=v+2.;}
            void main(){
                vec3 a=vec3(1.,2.,3.);
                bump(a[advance()]);
                gl_Position=vec4(a,float(index));
            }",
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [3., 2., 3., 1.]
        );
        for statement in [
            "int a[2]=int[3](1,2,3);",
            "int a[2]=int[2](1,true);",
            "int a[2]; a[false]=1;",
            "int a[2]; a[0]=true;",
            "int a[2]; a[0]=unknown();",
            "int a[99999999];",
            "int a[2]; int b[2]=true?a:a;",
            "int a[2]; int b[2]=(true,a);",
            "break;",
        ] {
            let source = format!(
                "#version 300 es\nint counter=0;void main(){{{statement}gl_Position=vec4(1.);}}"
            );
            assert!(compile(&source, true, true).is_err(), "{statement}");
        }
    }

    #[test]
    fn webgl2_scalar_loop_side_effects() {
        let source="#version 300 es\n        int count(int start, int end) {
            int n=0;
            bool first=true;
            while(first || start++ < end) {
                first=false;
                if(n>8){break;}
                n++;
            }
            return n;
        }
        int advance(int n, int limit) {
            do {++n;} while(n<limit);
            return n;
        }
        void main(){gl_Position=vec4(float(count(1,4)),float(count(5,4)),float(advance(3,2)),float(advance(0,2)));}";
        let shader = compile(source, true, true).unwrap();
        let value = shader
            .output
            .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0);
        assert_eq!(value, [4., 1., 4., 2.]);
        assert!(compile(&source.replace("return n;", "break;return n;"), true, true).is_err());
    }
    #[test]
    fn webgl2_void_calls_are_not_sequence_or_ternary_values() {
        for body in ["true ? f() : f();", "(f(),f());"] {
            let source = format!("#version 300 es\nvoid f(){{}} void main(){{{body}}}");
            assert!(compile(&source, true, true).is_err());
        }
    }

    #[test]
    fn webgl2_indexed_copy_out() {
        let vertex = compile(
            "#version 300 es\nvoid main(){gl_Position=vec4(0.);}",
            true,
            true,
        )
        .unwrap();
        let fragment = compile(
            "#version 300 es\nprecision highp float;
            uniform int i;
            out vec4 color;
            void update(inout float a){ float b=a+1.25; modf(b,a); }
            void reset(out float a){a=0.5;}
            void main(){
                vec4 v=vec4(0.25);
                update(v[i+1]); reset(v[i+2]); modf(-1.9,v[i+3]);
                mat2x3 m=mat2x3(0.);
                m[i]=v.xyz;
                m[i+1][i+2]=-v.w;
                color=vec4(m[0],m[1][2]);
            }",
            false,
            true,
        )
        .unwrap();
        let program = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        let Some((Fragment::Normalized(pixel), _)) = program.shade(
            0,
            [Interpolants::default(); 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        ) else {
            panic!()
        };
        assert_eq!(pixel, [0.25, 1., 0.5, 1.]);
        for bad in [
            "f(1.);",
            "f(v);",
            "f(v[4]);",
            "int i=1; f(i);",
            "modf(1.,v);",
        ] {
            let source = format!(
                "#version 300 es\nprecision highp float;
                void f(out float a){{a=1.;}}
                out vec4 c;
                void main(){{vec4 v=vec4(0.); {bad} c=v;}}"
            );
            assert!(compile(&source, false, true).is_err(), "{bad}");
        }
    }

    #[test]
    fn webgl2_array_assignments_indices_and_bounded_loops() {
        let vertex = compile(
            "#version 300 es\nvoid main(){gl_Position=vec4(1.);}",
            true,
            true,
        )
        .unwrap();
        let fragment = compile(
            "#version 300 es\nprecision highp float;
        const vec2 values[2]=vec2[](vec2(0.25,0.5),vec2(0.75,0.));
        out vec4 color;
        void main(){
            vec2 copy[2];copy=values;
            copy[1][1]++;
            bool ok=true;
            for(int i=0;i<2;++i){if(copy[i].x!=values[i].x){ok=false;}}
            color=ok?vec4(copy[0],copy[1]):vec4(0.);
        }",
            false,
            true,
        )
        .unwrap();
        let program = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        let Some((Fragment::Normalized(pixel), _)) = program.shade(
            0,
            [Interpolants::default(); 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        ) else {
            panic!()
        };
        assert_eq!(pixel, [0.25, 0.5, 0.75, 1.]);
        for body in ["float a[2];a[2]++;", "for(int i=0;i<9999;++i){}"] {
            assert!(compile(&format!("#version 300 es\nprecision highp float;out vec4 c;void main(){{{body}c=vec4(1.);}}"),false,true).is_err());
        }
    }

    #[test]
    fn webgl2_uniform_name_limits_and_local_records() {
        for n in [256, 257, 1024, 1025] {
            let id = "a".repeat(n);
            let src = format!("attribute vec4 {id};void main(){{gl_Position={id};}}");
            assert_eq!(compile(&src, true, true).is_ok(), n <= 1024);
            assert_eq!(compile(&src, true, false).is_ok(), n <= 256);
        }
        let shader=compile("struct A { vec4 color; }; struct B { A inner; }; uniform B data; void main(){A a=data.inner; vec4 value=a.color; gl_Position=value;}",true,true).unwrap();
        assert_eq!(shader.uniforms[0].name, "data.inner.color");
    }

    #[test]
    fn webgl2_constant_records_and_flat_structure_outputs() {
        let vs = "#version 300 es\nflat out struct S { int id; vec2 uv; } v;
            const S items[2]=S[](S(0,vec2(0.)),S(3,vec2(2.,1.)));
            S copyItem(S arg){return arg;}
            void main(){int i=1;v=copyItem(items[i]);gl_Position=vec4(0.);}";
        let fs = "#version 300 es\nprecision highp float;flat in struct S { int id; vec2 uv; } v;
            out vec4 c;void main(){c=vec4(v.uv,float(v.id),1.);}";
        let link = |f: &str| {
            Program::link(
                compile(vs, true, true).unwrap(),
                compile(f, false, true).unwrap(),
                &HashMap::new(),
            )
        };
        assert!(link(&fs.replace("struct S", "struct T")).is_err());
        assert!(compile(&fs.replace("flat in", "in"), false, true).is_err());
        let p = link(fs).unwrap();
        let mut values = Varyings::default();
        for (i, kind, expr) in &p.vertex.varying_out {
            values[*i] = expr.eval(&[[0.; 4]; MAX_ATTRIBUTES], *kind, &[], &[], 0, 0);
        }
        let inputs = Interpolants {
            vertices: [&values; 3],
            ..Default::default()
        };
        let pixel = p.shade(
            0,
            [inputs; 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        );
        assert!(matches!(
            pixel,
            Some((Fragment::Normalized([2., 1., 3., 1.]), _))
        ));
    }

    #[test]
    fn webgl2_varying_arrays_keep_column_order_and_match_sizes() {
        let vs =
            "varying mat2 m[2]; void main(){m[0]=mat2(1.);m[1]=mat2(2.);gl_Position=vec4(1.);}";
        let fs="precision mediump float;varying mat2 m[2];void main(){gl_FragColor=vec4(m[0][0],m[1][1]);}";
        let link = |fragment: &str| {
            Program::link(
                compile(vs, true, true).unwrap(),
                compile(fragment, false, true).unwrap(),
                &HashMap::new(),
            )
        };
        let p = link(fs).unwrap();
        let mut values = Varyings::default();
        for (i, kind, expr) in &p.vertex.varying_out {
            values[*i] = expr.eval(&[[0.; 4]; MAX_ATTRIBUTES], *kind, &[], &[], 0, 0);
        }
        let inputs = Interpolants {
            vertices: [&values; 3],
            ..Default::default()
        };
        let pixel = p.shade(
            0,
            [inputs; 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        );
        assert!(matches!(
            pixel,
            Some((Fragment::Normalized([1., 0., 0., 2.]), _))
        ));
        assert!(link(&fs.replace("m[2]", "m[3]")).is_err());
        assert!(compile(&fs.replace("m[2]", "m[17]"), false, true).is_err());
    }

    #[test]
    fn webgl2_projected_gradients_remap_uniforms_and_reject_vertex_bias() {
        let vs = "#version 300 es\nuniform float s;void main(){gl_Position=vec4(s);}";
        let fs="#version 300 es\nprecision highp float;uniform sampler2D tex;uniform float dx;out vec4 c;
        void main(){c=textureProjGradOffset(tex,vec3(1.,2.,4.),vec2(dx,0.),vec2(0.,0.25),ivec2(-2,3));}";
        let mut program = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        program.uniforms[1].data[0] = 17.;
        program.uniforms[2].data[0] = 0.5;
        let pixel = program.shade(
            0,
            [Interpolants::default(); 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |unit, op, coord, lod, _| {
                assert_eq!(unit, 17);
                assert_eq!(lod, 0.);
                assert_eq!(coord, [0.25, 0.5, 0., 0.]);
                let LookupOp::Implicit(neighbors, offset) = op else {
                    panic!("missing gradients")
                };
                assert_eq!(neighbors, [[0.75, 0.5, 0., 0.], [0.25, 0.75, 0., 0.]]);
                assert_eq!(offset, [-2, 3, 0]);
                Fragment::Normalized([1.; 4])
            },
        );
        assert!(matches!(
            pixel,
            Some((Fragment::Normalized([1., 1., 1., 1.]), _))
        ));
        let vertex =
            "uniform sampler2D tex;void main(){gl_Position=texture2DProjLod(tex,vec3(1.),1.);}";
        assert!(compile(vertex, true, true).is_ok());
        assert!(compile(&vertex.replace("ProjLod", "Proj"), true, true).is_err());
        assert!(compile(&vertex.replace("gl_Position", "gl_FragColor"), false, true).is_err());
        assert!(compile(
            &fs.replace("textureProjGradOffset", "texture2DProjLod"),
            false,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_active_sampler_limits_are_per_stage() {
        let src = |count: usize| {
            let mut s = format!(
                "#version 300 es\nuniform sampler2D tex[{count}]; void main(){{gl_Position="
            );
            for i in 0..count {
                if i != 0 {
                    s.push('+')
                }
                s.push_str(&format!("textureLodOffset(tex[{i}],vec2(0.),1.,ivec2(0))"));
            }
            s.push_str(";}");
            s
        };
        let link = |source: &str| {
            Program::link(
                compile(source, true, true).unwrap(),
                compile(
                    "#version 300 es\nprecision highp float;out vec4 c;void main(){c=vec4(1.);}",
                    false,
                    true,
                )
                .unwrap(),
                &HashMap::new(),
            )
        };
        assert!(link(&src(STAGE_UNITS)).is_ok());
        assert!(link(&src(STAGE_UNITS + 1)).is_err());
        assert!(compile(&src(1).replace("tex[0]", "tex[1]"), true, true).is_err());
        assert!(compile(&src(1).replace("tex[0]", "tex[gl_VertexID]"), true, true).is_err());
        assert!(compile(&src(1), true, false).is_err());
    }

    #[test]
    fn webgl2_nested_predicates_and_conditional_returns() {
        let src = "uniform int mode;
        bool positive(float x){return x>0.0;}
        bool test(vec2 p){
            if(mode==1){return positive(p.x) && positive(p.y);}
            else if(mode==2){return positive(p.x) || positive(p.y);}
            return false;
        }
        void main(){gl_Position=test(vec2(-1.0,2.0))?vec4(1.):vec4(0.);}";
        let mut shader = compile(src, true, true).unwrap();
        for (mode, expected) in [(1., 0.), (2., 1.), (3., 0.)] {
            shader.uniforms[0].data[0] = mode;
            assert_eq!(
                shader.output.eval(
                    &[[0.; 4]; MAX_ATTRIBUTES],
                    Kind::Float,
                    &shader.uniforms,
                    &[],
                    0,
                    0
                ),
                [expected; 4]
            );
        }
        assert!(compile(&src.replace("x>0.0", "positive(x)"), true, true).is_err());
    }

    #[test]
    fn webgl2_structure_arrays_copy_and_compare_by_value() {
        let src = "#version 300 es\nstruct S{int x;vec2 y;};struct Flags{bool v[2];};
        void main(){
            S a[2];S b[2];
            a=S[](S(1,vec2(2.)),S(3,vec2(4.)));
            b=a;
            b[1].x=7;
            Flags f; Flags g;
            f.v[0]=true; f.v[1]=false;
            g.v[0]=true; g.v[1]=false;
            gl_Position=(a!=b && f==g)?vec4(a[1].x,b[1].x,b[1].y):vec4(0.);
        }";
        let shader = compile(src, true, true).unwrap();
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [3., 7., 4., 4.]
        );
        assert!(compile(&src.replace("b[1].x=7", "b[2].x=7"), true, true).is_err());
    }

    #[test]
    fn webgl2_uniform_matrix_array_equality_and_output_channels() {
        let src = "#version 300 es\nuniform mat2 a[2]; uniform mat2 b[2];
        void main(){
            gl_Position=vec4(1.,2.,3.,4.);
            if(a==b) gl_Position.yx=vec2(5.,6.);
        }";
        let mut shader = compile(src, true, true).unwrap();
        for (v, expected) in [(0., [6., 5., 3., 4.]), (1., [1., 2., 3., 4.])] {
            shader.uniforms[0].data[7] = v;
            assert_eq!(
                shader.output.eval(
                    &[[0.; 4]; MAX_ATTRIBUTES],
                    Kind::Float,
                    &shader.uniforms,
                    &[],
                    0,
                    0
                ),
                expected
            );
        }
        assert!(compile(&src.replace(".yx", ".xx"), true, true).is_err());
    }

    #[test]
    fn webgl2_dynamic_vector_write_and_matrix_read() {
        let src = "#version 300 es\nuniform int i;
        void main(){
            mat2 a=mat2(1.,2.,3.,4.);
            vec2 v=vec2(0.);
            v[i]=a[i][1];
            gl_Position=vec4(v,length(v),distance(v,vec2(0.)));
        }";
        let mut shader = compile(src, true, true).unwrap();
        for (i, expected) in [(0., [2., 0., 2., 2.]), (1., [0., 4., 4., 4.])] {
            shader.uniforms[0].data[0] = i;
            assert_eq!(
                shader.output.eval(
                    &[[0.; 4]; MAX_ATTRIBUTES],
                    Kind::Float,
                    &shader.uniforms,
                    &[],
                    0,
                    0
                ),
                expected
            );
        }
        assert!(compile(&src.replace("a[i]", "a[2]"), true, true).is_err());
    }

    #[test]
    fn webgl2_compound_matrix_shapes_and_values() {
        let src = "#version 300 es\nuniform mat2x3 m; uniform mat2 n;
        void main(){
            mat2x3 a=m;
            a*=n;
            a+=1.0;
            vec2 b=vec2(2.,3.);
            b*=n;
            gl_Position=vec4(a[0].x,a[1][2],b);
        }";
        let mut shader = compile(src, true, true).unwrap();
        shader.uniforms[0]
            .data
            .copy_from_slice(&[1., 2., 3., 4., 5., 6.]);
        shader.uniforms[1].data.copy_from_slice(&[1., 2., 3., 4.]);
        assert_eq!(
            shader.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &shader.uniforms,
                &[],
                0,
                0
            ),
            [10., 34., 8., 18.]
        );
        for invalid in ["a*=m", "a+=n", "b*=m", "b+=n", "a*=b", "b+=a[0]"] {
            assert!(
                compile(&src.replace("a*=n", invalid), true, true).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn webgl2_boolean_vectors_and_unbraced_selection() {
        let src = "#version 300 es\nuniform bool flag;
        void main(){
            ivec2 a=ivec2(bvec2(flag,true));
            if(a==ivec2(1)) gl_Position=vec4(1.);
            else if(a==ivec2(0,1)) gl_Position=vec4(2.);
            else gl_Position=vec4(3.);
        }";
        let mut shader = compile(src, true, true).unwrap();
        for (flag, expected) in [(0., 2.), (1., 1.)] {
            shader.uniforms[0].data[0] = flag;
            assert_eq!(
                shader.output.eval(
                    &[[0.; 4]; MAX_ATTRIBUTES],
                    Kind::Float,
                    &shader.uniforms,
                    &[],
                    0,
                    0
                ),
                [expected; 4]
            );
        }
    }

    #[test]
    fn webgl2_rectangular_matrix_and_uniform_remapping() {
        let vs="#version 300 es\nuniform mat2x3 m; uniform float s; void main(){gl_Position=vec4(m*vec2(2.0,1.0),s);}";
        let fs="#version 300 es\nprecision highp float; uniform float s; uniform vec4 colors[2]; out vec4 c;void main(){c=colors[1]*s;}";
        let vertex = compile(vs, true, true).unwrap();
        let fragment = compile(fs, false, true).unwrap();
        let mut p = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        assert_eq!(p.uniforms.len(), 3);
        p.uniforms[0]
            .data
            .copy_from_slice(&[1., 2., 3., 4., 5., 6.]);
        p.uniforms[1].data[0] = 0.5;
        p.uniforms[2].data[4..].copy_from_slice(&[2., 4., 6., 8.]);
        let eval = |s: &Shader| {
            s.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &p.uniforms,
                &[],
                0,
                0,
            )
        };
        assert_eq!(eval(&p.vertex), [6., 9., 12., 0.5]);
        assert_eq!(eval(&p.fragment), [1., 2., 3., 4.]);
        let column = compile(&vs.replace("m*vec2(2.0,1.0)", "vec3(m)"), true, true).unwrap();
        assert_eq!(eval(&column), [1., 2., 3., 0.5]);
    }

    use super::*;

    #[test]
    fn webgl2_record_array_layout_and_helper() {
        let src = "#version 300 es\nprecision highp float;out vec4 c;
            struct S { vec2 xy; float z; }; struct R { S s; };
            uniform Data { float a; R items[2]; };
            vec3 readValue(R r) { return vec3(r.s.xy, r.s.z); }
            void main(){ c=vec4(readValue(items[1]), a); }";
        let shader = compile(src, false, true).unwrap();
        assert_eq!(shader.blocks[0].size, 48);
        assert_eq!(shader.blocks[0].members[4].name, "items[1].s.z");
        assert_eq!(shader.blocks[0].members[4].offset, 40);
        let data = [[1.; 4], [0.; 4], [2., 3., 4., 0.]];
        assert_eq!(
            shader
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &data, 0, 0),
            [2., 3., 4., 1.]
        );
        assert!(compile(&src.replace("[2]", "[999999]"), false, true).is_err());
    }

    #[test]
    fn webgl2_version_link_and_uniform_layout() {
        let vs = "#version 300 es\nlayout(location=3) in vec4 p;void main(){gl_Position=p;}";
        assert!(compile(vs, true, false).is_err());
        assert!(compile(&format!("\n{vs}"), true, true).is_err());
        let vertex = compile(vs, true, true).unwrap();
        let legacy = compile(
            "precision highp float;void main(){gl_FragColor=vec4(1.0);}",
            false,
            true,
        )
        .unwrap();
        assert!(Program::link(vertex.clone(), legacy, &HashMap::new()).is_err());
        let fragment=compile("#version 300 es\nprecision highp float;layout(std140) uniform U{float x; vec2 y; vec4 z;} u;out vec4 c;void main(){c=vec4(u.x,u.y,1.0)*u.z;}",false,true).unwrap();
        let linked =
            Program::link(vertex, fragment, &HashMap::from([("p".to_owned(), 1)])).unwrap();
        assert_eq!(linked.locations[0], 3);
        let block = &linked.blocks[0];
        assert_eq!(block.size, 32);
        assert_eq!(
            block.members.iter().map(|m| m.offset).collect::<Vec<_>>(),
            [0, 8, 16]
        );
        let data = [[2., 0., 3., 4.], [1., 2., 3., 4.]];
        assert_eq!(
            linked
                .fragment
                .output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &data, 0, 0),
            [2., 6., 12., 4.]
        );
    }

    #[test]
    fn webgl2_double_underscores_preserve_stage_and_prefix_validation() {
        for name in ["__input", "input__value"] {
            compile(
                &format!("attribute vec4 {name};void main(){{gl_Position={name};}}"),
                true,
                true,
            )
            .unwrap();
            compile(
                &format!("#version 300 es\nin vec4 {name};void main(){{gl_Position={name};}}"),
                true,
                true,
            )
            .unwrap();
            assert!(compile(
                &format!("attribute vec4 {name};void main(){{gl_FragColor={name};}}"),
                false,
                true
            )
            .is_err());
        }
        assert!(compile(
            "attribute vec4 _webgl__attr;void main(){gl_Position=_webgl__attr;}",
            true,
            true
        )
        .is_err());
    }

    #[test]
    fn version_100_names_can_overlap_new_builtins() {
        compile(
            "attribute vec4 foo__bar; void main(){ gl_Position=foo__bar; }",
            true,
            true,
        )
        .unwrap();
        for name in [
            "texture", "uint", "uvec3", "mat3x4", "fwidth", "dot", "all", "length",
        ] {
            compile(
                &format!("attribute vec4 {name};void main(){{gl_Position={name};}}"),
                true,
                true,
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            compile(&format!("precision mediump float; vec4 {name}() {{return vec4(1.);}} void main(){{gl_FragColor={name}();}}"),false,true).unwrap_or_else(|e|panic!("{name}: {e}"));
        }
    }

    #[test]
    fn webgl2_identifier_rules_follow_shader_version() {
        for name in ["layout", "uint", "uvec3", "mat3x4", "sampler2DArray"] {
            let legacy = format!("attribute vec4 {name};void main(){{gl_Position=vec4(0.);}}");
            compile(&legacy, true, true).unwrap_or_else(|e| panic!("{name}: {e}"));
            let modern =
                format!("#version 300 es\nin vec4 {name}; void main(){{gl_Position=vec4(0.);}}");
            assert!(compile(&modern, true, true).is_err(), "{name}");
        }
    }
    #[test]
    fn webgl2_preprocessor_integer_conditions() {
        let check = |expression: &str| {
            compile(&format!("#version 300 es\n#define X 2\n#define DOUBLE(a) (2*(a))\n#if {expression}\nvoid main(){{gl_Position=vec4(0.);}}\n#else\n#error failed\n#endif"),true,true)
        };
        for expression in [
            "defined X && !defined(Y)",
            "DOUBLE(X+1)==6 && (8<<3-2)==16",
            "(1 || UNKNOWN) && !(0 && 1/0)",
            "(~0 & 0xff)==255 && (7%3)==1",
        ] {
            assert!(check(expression).is_ok(), "{expression}");
        }
        for expression in ["UNKNOWN || 1", "1/0", "1 || (2 + )", "++1", "defined(X"] {
            assert!(check(expression).is_err(), "{expression}");
        }
    }
    #[test]
    fn webgl2_uniform_qualifier_is_optional_only_for_block_members() {
        let vs="#version 300 es\nlayout(row_major) uniform U {uniform highp vec4 v;};void main(){gl_Position=v;}";
        let fs="#version 300 es\nlayout(column_major) uniform U {highp vec4 v;};out highp vec4 c;void main(){c=v;}";
        let vertex = compile(vs, true, true).unwrap();
        assert!(Program::link(
            vertex.clone(),
            compile(fs, false, true).unwrap(),
            &HashMap::new()
        )
        .is_err());
        Program::link(
            vertex,
            compile(&fs.replace("column_major", "row_major"), false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(compile(
            &vs.replace("layout(row_major) uniform U", "struct U"),
            true,
            true
        )
        .is_err());
    }
    #[test]
    fn webgl2_switch_labels_and_local_constants_use_constant_expressions() {
        let vs="#version 300 es\nuniform int u;void main(){const int k=2;const int a[max(1,1)]=int[](k);switch(u){case k+1:gl_Position=vec4(float(a[0]));break;default:gl_Position=vec4(0.);}}";
        compile(vs, true, true).unwrap();
        for invalid in [
            vs.replace("k=2", "k=u"),
            vs.replace("case k+1", "case u"),
            vs.replace("k=2", "k=2;int b=2;const int j=b"),
        ] {
            assert!(compile(&invalid, true, true).is_err(), "{invalid}");
        }
    }
    #[test]
    fn webgl2_matrix_helper_result_and_scoped_while_condition() {
        let src="#version 300 es\nin mat2 x; out mat2 y;
            mat2 twice(mat2 p){return p*2.;}
            void main(){int b=7; int i=0; while(bool b=i<1){i++;} y=twice(x); gl_Position=vec4(y[0],float(b),float(i));}";
        let v = compile(src, true, true).unwrap();
        let mut attrs = [[0.; 4]; MAX_ATTRIBUTES];
        attrs[0] = [2., 3., 0., 0.];
        assert_eq!(
            v.output.eval(&attrs, Kind::Float, &[], &[], 0, 0),
            [4., 6., 7., 1.]
        );
        assert!(compile(&src.replace("twice", "sin"), true, true).is_err());
    }
    #[test]
    fn webgl2_nested_block_struct_passed_to_helper() {
        let fs = "#version 300 es\nprecision highp float; out vec4 c;
        struct Color { vec4 rgba; }; struct Wrapper { Color color; };
        uniform Data { Wrapper value; };
        void show(Wrapper w){ c=w.color.rgba; } void main(){show(value);}";
        let v = compile(fs, false, true).unwrap();
        let data = [[1., 0., 0.5, 1.]];
        assert_eq!(
            v.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &data, 0, 0),
            data[0]
        );
    }
    #[test]
    fn webgl2_packed_float_bits_in_ordered_expressions() {
        let v=compile("#version 300 es\nprecision highp float;precision highp int;out uvec4 c;void main(){vec2 v=unpackHalf2x16(0x3c00bc00u); c=uvec4(floatBitsToUint(v),floatBitsToUint(intBitsToFloat(floatBitsToInt(v))));}",false,true).unwrap();
        assert_eq!(
            v.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Uint, &[], &[], 0, 0)
                .map(f32::to_bits),
            [0xbf800000, 0x3f800000, 0xbf800000, 0x3f800000]
        );
    }
    #[test]
    fn webgl2_packed_pairs_keep_both_words() {
        for (ty, word, expected) in [
            ("Snorm", 0x7fff8001u32, [-1., 1.]),
            ("Unorm", 0xffff0000, [0., 1.]),
            ("Half", 0x3c00bc00, [-1., 1.]),
        ] {
            let fs=format!("#version 300 es\nprecision highp float;precision highp int;out uvec4 c;void main(){{uint w=pack{ty}2x16(vec2(-1.,1.));vec2 v=unpack{ty}2x16(w);c=uvec4(w, uint(v.x+1.),uint(v.y),0u);}}");
            let v = compile(&fs, false, true).unwrap();
            assert_eq!(
                v.output
                    .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Uint, &[], &[], 0, 0)
                    .map(f32::to_bits),
                [word, (expected[0] + 1.) as u32, 1, 0]
            );
        }
    }
    #[test]
    fn webgl2_line_directives_and_comments_inside_macro_bodies() {
        let vs="#version 300 es\n#define N 5\n#define X /* ignored\n */ 2.0\n#define X 2.0\nvoid main(){\n#line (N + 3) 6\ngl_Position=vec4(float(__LINE__),float(__FILE__),X,1.);}";
        let v = compile(vs, true, true).unwrap();
        assert_eq!(
            v.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [8., 6., 2., 1.]
        );
        assert!(compile(&vs.replace("3) 6", "3) 6 0"), true, true).is_err());
    }
    #[test]
    fn webgl2_grouped_structure_fields_and_array_lengths() {
        let vs="#version 300 es\nstruct P { float x,y,z; }; void main(){P p=P(1.,2.,3.); float[] a=float[](p.x,p.y);float[a.length()+1] b; gl_Position=vec4(p.x,p.y,p.z,float(b.length()));}";
        let v = compile(vs, true, true).unwrap();
        assert_eq!(
            v.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [1., 2., 3., 3.]
        );
        assert!(compile(&vs.replace("x,y,z", "x,y,x"), true, true).is_err());
    }
    #[test]
    fn webgl2_array_signatures_and_constructors_use_constant_expressions() {
        let header = "#version 300 es\nconst uint N=2u;";
        let prototype = "float[max(1,2)] rev(float[N]);";
        let helper = "float[N] rev(float v[1+1]){return float[N](v[1],v[0]);}";
        let main =
            "void main(){float[] v=rev(float[0x2](0.25,0.75));gl_Position=vec4(v[0],v[1],0.,1.);}";
        for src in [
            format!("{header}{prototype}uniform float u;{main}{helper}"),
            format!("{header}float[N] x;uniform float u;{helper}{main}"),
            format!("{header}{helper}uniform float u;{main}"),
        ] {
            let shader = compile(&src, true, true).unwrap();
            assert_eq!(
                shader
                    .output
                    .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
                [0.75, 0.25, 0., 1.]
            );
        }
        for bad in ["0", "-1", "N+1", "true", "gl_VertexID", "3", "2][1"] {
            for invalid in [
                helper.replace("[N] rev", &format!("[{bad}] rev")),
                helper.replace("[1+1]", &format!("[{bad}]")),
                helper.replace("[N](", &format!("[{bad}](")),
            ] {
                assert!(
                    compile(&format!("{header}{invalid}{main}"), true, true).is_err(),
                    "{invalid}"
                );
            }
        }
    }

    #[test]
    fn webgl2_inferred_arrays_and_unnamed_array_prototypes() {
        let src="#version 300 es\nfloat[2] rev(float[2]); void main(){float[] x=float[](2.,3.);float[] y=rev(x); gl_Position=vec4(y[0],y[1],0.,1.);} float[2] rev(float[2] a){return float[2](a[1],a[0]);}";
        let v = compile(src, true, true).unwrap();
        assert_eq!(
            v.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [3., 2., 0., 1.]
        );
        assert!(compile(
            &src.replace("float[](2.,3.)", "float[3](2.,3.)"),
            true,
            true
        )
        .is_err());
    }
    #[test]
    fn webgl2_conditional_record_arrays_and_fragment_output_arrays() {
        for body in [
            "struct R { int i; }; out vec4 c; void main(){R a[2]; R b[2]; for(int i=0;i<2;++i){b[i].i=i;} a=b; bool fail=false; for(int i=0;i<2;++i){if(a[i].i!=i){fail=true;}} c=vec4(fail?0.:1.);}",
            "out vec4 c[2]; uniform float x; void main(){c[0]=vec4(0.); c[1]=vec4(1.); if(x<0.) discard;}",
        ] {compile(&format!("#version 300 es\nprecision highp float; {body}"),false,true).unwrap();}
    }
    #[test]
    fn webgl2_helper_and_conditional_fragment_depth() {
        for src in [
            "void main(){if(gl_FragCoord.x>0.) gl_FragDepth=0.5f;else gl_FragDepth=0.2F;}",
            "void setDepth(highp vec2 pos){gl_FragDepth=pos.x;} void main(){setDepth(vec2(.5));}",
        ] {
            let shader = compile(
                &format!("#version 300 es\nprecision highp float; {src}"),
                false,
                true,
            )
            .unwrap();
            assert!(shader.depth.is_some());
        }
    }
    #[test]
    fn webgl2_switch_scope_is_shared_by_labels_and_ends_at_the_closing_brace() {
        let shader = |body: &str| {
            compile(
                &format!("#version 300 es\nvoid main(){{{body}}}"),
                true,
                true,
            )
        };
        let vs = shader(
            "int x=2; gl_Position=vec4(0.);
            switch(x){
                case 2: int x=3; gl_Position.x=float(x);
                default: gl_Position.y=float(x); break;
            }
            gl_Position.z=float(x);",
        )
        .unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let inputs = Inputs::vertex(&attrs, &[], &[], 0, 0);
        assert_eq!(inputs.eval(&vs.output, Kind::Float), [3., 3., 2., 0.]);
        shader(
            "switch(0){case 0: struct S {int a;};}
                struct S {float b;}; S v=S(1.); gl_Position=vec4(v.b);",
        )
        .unwrap();
        for invalid in [
            "switch(0){case 0: struct S {int a;};} S v;",
            "switch(0){case 0: int x; default: int x;}",
            "int x[1]; switch(x){default:break;}",
        ] {
            assert!(
                shader(&format!("gl_Position=vec4(0.);{invalid}")).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn webgl2_early_main_return_skips_later_writes() {
        let vs = compile(
            "#version 300 es\nvoid main(){
            gl_Position=vec4(1.); return; gl_Position=vec4(2.);
        }",
            true,
            true,
        )
        .unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let inputs = Inputs::vertex(&attrs, &[], &[], 0, 0);
        assert_eq!(inputs.eval(&vs.output, Kind::Float), [1.; 4]);
    }

    #[test]
    fn webgl2_invalid_switch_labels_and_conflicting_macro_definitions() {
        let shader = |defs: &str, body: &str| {
            compile(&format!("#version 300 es\n{defs}\nvoid main(){{gl_Position=vec4(0.);switch(0){{{body}}}}}"),true,true)
        };
        for body in ["break;case 1:break;", "case 0:", "case 1:break;default:"] {
            assert!(shader("", body).is_err(), "{body}");
        }
        for defs in [
            "#undef 5",
            "#undef X Y",
            "#define X 1\n#define X 2",
            "#define F(x) x\n#define F(y) y",
            "#undef __VERSION__",
        ] {
            assert!(shader(defs, "").is_err(), "{defs}");
        }
        shader("#\n#define X 1\n#define X 1\n#undef X", "case 1:case 2:;").unwrap();
    }
    #[test]
    fn webgl2_block_structure_names_survive_layout_flattening() {
        let stage = |vertex: bool, item: &str, nested: bool, instance: &str| {
            let wrapper = if nested {
                format!("struct Wrapper{{{item} values[2];}};")
            } else {
                String::new()
            };
            let ty = if nested { "Wrapper" } else { item };
            let body = if vertex {
                "void main(){gl_Position=vec4(0.);}"
            } else {
                "out vec4 c;void main(){c=vec4(1.);}"
            };
            compile(&format!("#version 300 es\nprecision highp float;struct {item}{{vec4 x;}};{wrapper}uniform Params{{{ty} entry;}} {instance};{body}"),vertex,true).unwrap()
        };
        for nested in [false, true] {
            for (a, b) in [("", ""), ("first", "second"), ("first[2]", "second[2]")] {
                let vs = stage(true, "Item", nested, a);
                let different = stage(false, "Other", nested, b);
                assert!(Program::link(vs.clone(), different, &HashMap::new()).is_err());
                let matching = stage(false, "Item", nested, b);
                assert!(Program::link(vs, matching, &HashMap::new()).is_ok());
            }
        }
    }

    #[test]
    fn webgl2_block_names_and_conditional_types_are_checked() {
        let shader = |decl: &str, body: &str| {
            compile(
                &format!("#version 300 es\n{decl} void main(){{gl_Position=vec4(0.);{body}}}"),
                true,
                true,
            )
        };
        for decl in [
            "uniform B {float x;} B;",
            "uniform B {float B;};",
            "uniform float B; uniform B {float x;};",
            "uniform B {float x;}; uniform float B;",
            "struct B {vec4 x;}; uniform B {float x;};",
            "uniform B {float x;}; struct B {vec4 x;};",
            "uniform B {float x;}; in vec4 B;",
            "in vec4 B; uniform B {float x;};",
            "uniform B {float x;}; float B(){return 1.;}",
            "uniform B {float x;}; float B;",
            "uniform A { float x; } b; uniform B { float y; } b;",
            "uniform float b; uniform A { float x; } b;",
            "uniform A { float x; } b; uniform float b;",
            "uniform A { float b; }; uniform B { float y; } b;",
            "uniform float image2D;",
            "uniform float sampler2DMS;",
            "uniform sampler2DArrayShadow s; vec4 bad(){return vec4(textureOffset(s,vec4(0.),ivec2(0)));}",
        ] { assert!(shader(decl,"").is_err(),"{decl}"); }
        shader(
            "uniform B {float B;} instance;",
            "gl_Position.x=instance.B;",
        )
        .unwrap();
        shader(
            "uniform B {float x;}; float f(){float B=1.;return B;}",
            "gl_Position.x=f();",
        )
        .unwrap();
        for condition in ["1", "0.", "ivec2(1)"] {
            assert!(shader("", &format!("if({condition}) gl_Position.x=1.;")).is_err());
        }
        shader("in float x;", "if(x>0.) gl_Position.x=1.,gl_Position.y=2.;").unwrap();
    }
    #[test]
    fn webgl2_integer_arithmetic_precedes_float_conversion() {
        for stmt in ["", "if (gl_VertexID != 0) { a = 0; }"] {
            let src = format!(
                "#version 300 es
                in vec4 data;
                void main() {{
                    highp int a = int(data.x);
                    highp int b = int(data.y);
                    {stmt}
                    highp int sum = a + b;
                    highp uvec2 pair = uvec2(data.zw);
                    gl_Position = vec4(float(sum), float(b / 700000000), vec2(pair * 2u));
                }}"
            );
            let shader = compile(&src, true, true).unwrap();
            let mut attrs = [[0.; 4]; MAX_ATTRIBUTES];
            attrs[0] = [2000000000., 1500000000., 3000000000., 4000000000.];
            let inputs = Inputs::vertex(&attrs, &[], &[], 0, 0);
            assert_eq!(
                inputs.eval(&shader.output, Kind::Float),
                [
                    2000000000i32.wrapping_add(1500000000) as f32,
                    2.,
                    3000000000u32.wrapping_mul(2) as f32,
                    4000000000u32.wrapping_mul(2) as f32,
                ]
            );
        }
    }

    #[test]
    fn webgl2_float_to_integer_attachment_endpoints() {
        for (ty, kind, scale, expected) in [
            ("ivec4", Kind::Int, "2147483648.", i32::MAX as u32),
            ("uvec4", Kind::Uint, "4294967296.", u32::MAX),
        ] {
            for body in ["c=TYPE(x*s);", "for(int i=0;i<1;i++){c=TYPE(x*s);}"] {
                let src=format!("#version 300 es\nprecision highp float; precision highp int; out {ty} c; uniform vec4 x; void main(){{float s={scale}; {} }}", body.replace("TYPE",ty));
                let mut shader = compile(&src, false, true).unwrap();
                shader.uniforms[0].data.fill(1.);
                let attrs = [[0.; 4]; MAX_ATTRIBUTES];
                let input = Inputs::vertex(&attrs, &shader.uniforms, &[], 0, 0);
                assert_eq!(
                    input.eval(&shader.output, kind).map(f32::to_bits),
                    [expected; 4],
                    "{src}"
                );
            }
        }
    }
    #[test]
    fn webgl2_integer_output_converts_after_float_arithmetic() {
        let shader = compile(
            "#version 300 es\nprecision highp float;
            out ivec4 result; void main(){
                vec2 weight = vec2(0.25, 0.75);
                result = ivec4(vec2(-9.)+vec2(18.)*weight, int(7.0*0.5), trunc(-3.75));
            }",
            false,
            true,
        )
        .unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let input = Inputs::vertex(&attrs, &shader.uniforms, &[], 0, 0);
        assert_eq!(
            input
                .eval(&shader.output, Kind::Int)
                .map(|v| v.to_bits() as i32),
            [-4, 4, 3, -3]
        );
    }
    #[test]
    fn webgl2_link_matches_effective_uniform_precision() {
        for ty in ["float", "int", "uint", "ivec3", "mat2"] {
            let v = compile(
                &format!("#version 300 es\nuniform {ty} u;void main(){{gl_Position=vec4(1.);}}"),
                true,
                true,
            )
            .unwrap();
            for level in ["mediump", "highp"] {
                let f=compile(&format!("#version 300 es\nprecision {level} float;precision {level} int;uniform {ty} u;out vec4 c;void main(){{c=vec4(1.);}}"),false,true).unwrap();
                assert_eq!(
                    Program::link(v.clone(), f, &HashMap::new()).is_ok(),
                    level == "highp",
                    "{ty} {level}"
                );
            }
        }
    }
    #[test]
    fn webgl2_sequence_side_effects_survive_declarations_and_conditionals() {
        let v = compile("void main(){gl_Position=vec4(0.);}", true, true).unwrap();
        let f = compile(
            "precision highp float; bool ok=true; uniform float zero;
 float bad(){ok=false;return 0.;}
 void main(){float a,b; float c=(a=zero+0.25,b=a);a=0.5,b=0.75;
 float d=(a++,a>1.?1.:bad());gl_FragColor=vec4(c,b,d,float(ok));}",
            false,
            true,
        )
        .unwrap();
        let p = Program::link(v, f, &HashMap::new()).unwrap();
        let Some((Fragment::Normalized(pixel), _)) = p.shade(
            0,
            [Interpolants::default(); 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, _, _, _, _| unreachable!(),
        ) else {
            panic!()
        };
        assert_eq!(pixel, [0.25, 0.75, 1., 1.]);
    }
    #[test]
    fn webgl2_ordered_projected_gradients_and_texel_offsets() {
        let vs = compile(
            "#version 300 es\nvoid main(){gl_Position=vec4(0.);}",
            true,
            true,
        )
        .unwrap();
        let src="#version 300 es\nprecision highp float;uniform sampler2D tex;out vec4 color;
        void main(){int i=0;while(i<1){color=textureProjGradOffset(tex,vec3(2.,1.,4.),vec2(0.25,0.),vec2(0.,0.5),ivec2(-2,3));i++;}}";
        let fs = compile(src, false, true).unwrap();
        let p = Program::link(vs, fs, &HashMap::new()).unwrap();
        let pixel = p.shade(
            0,
            [Interpolants::default(); 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |_, op, coord, _, _| {
                let LookupOp::Implicit(neighbors, offset) = op else {
                    panic!()
                };
                assert_eq!(offset, [-2, 3, 0]);
                assert_eq!(coord, [0.5, 0.25, 0., 0.]);
                assert_eq!(neighbors, [[0.75, 0.25, 0., 0.], [0.5, 0.75, 0., 0.]]);
                Fragment::Normalized([1.; 4])
            },
        );
        assert!(matches!(
            pixel,
            Some((Fragment::Normalized([1., 1., 1., 1.]), _))
        ));
        for bad in ["ivec2(-9,0)", "ivec2(i,1)", "vec2(1.)"] {
            assert!(compile(&src.replace("ivec2(-2,3)", bad), false, true).is_err());
        }
    }
    #[test]
    fn webgl2_integer_operators_preserve_precedence_and_signedness() {
        let src = "#version 300 es\nprecision highp int; out uvec4 c;void main(){
            uvec2 x=uvec2(0xffffffffu,9u);x<<=ivec2(1,2);x.y%=7u;
            c=uvec4(x,1u | 2u ^ 3u & 1u << 1 + 1,uint((-8 >> 2u) ^ ~0));}";
        let f = compile(src, false, true).unwrap();
        let attrs = [[0.; 4]; MAX_ATTRIBUTES];
        let input = Inputs::vertex(&attrs, &f.uniforms, &[], 0, 0);
        assert_eq!(
            input.eval(&f.output, Kind::Uint).map(f32::to_bits),
            [u32::MAX - 1, 1, 3, 1]
        );
        for expr in ["1u & 1", "1u << uvec2(2u)", "1.0 % 2.0", "~true"] {
            assert!(
                compile(
                    &format!(
                        "#version 300 es\nvoid main(){{uint x={expr};gl_Position=vec4(float(x));}}"
                    ),
                    true,
                    true
                )
                .is_err(),
                "{expr}"
            );
        }
    }
    #[test]
    fn webgl2_texture_offset_requires_a_constant_integer_expression() {
        let src="#version 300 es\nprecision highp float;uniform sampler2D t;uniform vec2 level;out vec4 c;
        void main(){const ivec2 delta=ivec2(-1,1); c=texelFetchOffset(t,ivec2(0),int(level),delta);}";
        compile(src, false, true).unwrap();
        assert!(compile(&src.replace("const ", ""), false, true).is_err());
        assert!(compile(&src.replace("ivec2(-1,1)", "ivec2(8,1)"), false, true).is_err());
        let sample="#version 300 es\nprecision highp float;uniform sampler2D t[2];void main(){texture(t[0],vec2(0.));}";
        compile(sample, false, true).unwrap();
        assert!(compile(
            &sample.replace("texture(t[0]", "for(int k=0;k<2;k++) texture(t[k]"),
            false,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_array_length_and_index_updates_evaluate_operands_once() {
        let source = "#version 300 es\nint calls=0;int index(){calls++;return 1;}
            void main(){vec2[2] a;a[0]=vec2(0.);a[1]=vec2(1.);
            vec2 b[2];int n=(b=a).length();int k=0;b[index()][k]++;
            gl_Position=vec4(b[1],float(n),float(calls));}";
        let vs = compile(source, true, true).unwrap();
        assert_eq!(
            vs.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [2., 1., 2., 1.]
        );
    }

    #[test]
    fn webgl2_float_exponents_overflow_to_infinity() {
        let src =
            "#version 300 es\nvoid main(){gl_Position=vec4(1.0e2048,-1.0e2147483649,1.0e-999,1.);}";
        let vs = compile(src, true, true).unwrap();
        assert_eq!(
            vs.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [f32::INFINITY, f32::NEG_INFINITY, 0., 1.]
        );
        assert!(compile(&src.replace("1.0e2048", "inf"), true, true).is_err());
    }

    #[test]
    fn webgl2_local_struct_member_extents_resolve_in_scope() {
        for (field, valid) in [
            ("float v[N];", true),
            ("float[M+1] v,w;", true),
            ("float v[u];", false),
            ("float v[N+1];", false),
            ("float[M] v[2];", false),
        ] {
            let src=format!("#version 300 es\nconst uint N=2u;uniform int u;void main(){{const int M=1;struct S{{{field}}};S s;s.v[1]=1.;gl_Position=vec4(s.v[1]);}}");
            assert_eq!(compile(&src, true, true).is_ok(), valid, "{field}");
        }
    }

    #[test]
    fn webgl2_block_member_extents_use_typed_constant_expressions() {
        let stage = |members: &str| {
            compile(
                &format!("#version 300 es\nconst uint N=2u;struct Item{{vec4 v;}};uniform B{{{members}}};void main(){{gl_Position=vec4(0.);}}"),
                true, true,
            )
        };
        let shader =
            stage("vec4[N] a,b; float c[N<<1u],d[gl_MaxDrawBuffers-1]; Item[0x2] items;").unwrap();
        let block = &shader.blocks[0];
        let counts: Vec<_> = block.members.iter().map(|m| (m.count, m.offset)).collect();
        assert_eq!(
            counts,
            [(2, 0), (2, 32), (4, 64), (3, 128), (1, 176), (1, 192)]
        );
        assert_eq!(block.size, 208);
        for size in [
            "0",
            "-1",
            "1.5",
            "true",
            "N+1",
            "gl_VertexID",
            "1u<<31u",
            "1025",
        ] {
            for ty in ["vec4", "Item"] {
                assert!(stage(&format!("{ty} v[{size}];")).is_err(), "{ty}[{size}]");
            }
        }
        for members in [
            "float[2] a[2];",
            "Item[2] a[2];",
            "float a[];",
            "vec4[N] a,b[1];",
        ] {
            assert!(stage(members).is_err(), "{members}");
        }
    }

    #[test]
    fn webgl2_interface_array_types_and_constant_extents() {
        let vs = "#version 300 es\nconst int N=2;
            out vec4[N] v; uniform vec4[1+1] source;
            void main(){v[0]=source[0]; v[1]=source[1]; gl_Position=vec4(1.);}";
        let fs = "#version 300 es\nprecision highp float;
            in vec4 v[2u]; layout(location=1) out vec4[max(1,2)] c;
            void main(){c[0]=v[1]; c[1]=v[0];}";
        let program = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(program.vertex.varying_out.len(), 2);
        assert_eq!(program.uniforms[0].count, 2);
        assert_eq!(program.fragment.fragment_names[2].as_deref(), Some("c[1]"));
        for declaration in [
            "out vec4[2] v[1];",
            "in vec4[2] v;",
            "out float v[true];",
            "out float v[1.0];",
            "out float v[1-1];",
            "uniform int n; out float v[n];",
        ] {
            let shader =
                format!("#version 300 es\n{declaration} void main(){{gl_Position=vec4(1.);}}");
            assert!(compile(&shader, true, true).is_err(), "{declaration}");
        }
    }

    #[test]
    fn webgl2_inactive_varyings_still_require_matching_declarations() {
        let link = |output: &str, input: &str| {
            let vs = format!("#version 300 es\n{output} void main(){{gl_Position=vec4(1.);}}");
            let fs = format!("#version 300 es\nprecision highp float; {input} out vec4 c; void main(){{c=vec4(1.);}}");
            Program::link(
                compile(&vs, true, true).unwrap(),
                compile(&fs, false, true).unwrap(),
                &HashMap::new(),
            )
        };
        for (output, input) in [
            ("out vec4 v;", "in vec3 v;"),
            ("out float v;", "flat in float v;"),
            ("out mat2 v;", "in vec2 v[2];"),
            ("out float v;", "in float v[1];"),
            ("out float v[2];", "in float v[3];"),
            (
                "struct S { vec2 x; }; out S v;",
                "struct S { float x; }; in S v;",
            ),
        ] {
            assert!(link(output, input).is_err(), "{output} / {input}");
        }
        for output in ["", "out lowp vec4 v;"] {
            let linked = link(output, "in highp vec4 v;").unwrap();
            assert!(linked.vertex.varying_out.is_empty());
        }
    }

    #[test]
    fn webgl2_interpolation_qualifiers_match_across_stages() {
        let vertex =
            "#version 300 es\nQ out lowp vec4 color;void main(){color=vec4(1.);gl_Position=color;}";
        let fragment =
            "#version 300 es\nQ in lowp vec4 color;out highp vec4 c;void main(){c=color;}";
        for q in [
            "smooth",
            "centroid",
            "smooth centroid",
            "flat centroid",
            "flat",
        ] {
            let vs = compile(&vertex.replace("Q", q), true, true).unwrap();
            let fs = compile(&fragment.replace("Q", q), false, true).unwrap();
            let p = Program::link(vs.clone(), fs, &HashMap::new()).unwrap();
            assert_eq!(p.vertex.flat != 0, q.starts_with("flat"));
            let plain = compile(&fragment.replace("Q", ""), false, true).unwrap();
            assert!(Program::link(vs, plain, &HashMap::new()).is_err());
        }
        for q in ["centroid smooth", "smooth flat", "centroid centroid"] {
            assert!(compile(&vertex.replace("Q", q), true, true).is_err());
        }
        assert!(compile(&vertex.replace("Q out", "smooth in"), true, true).is_err());
        assert!(compile(&fragment.replace("Q in", "centroid out"), false, true).is_err());
    }

    #[test]
    fn webgl2_conditional_matrices_preserve_columns_and_later_reads() {
        let source = "#version 300 es\nin float flag;out mat2x3 m;
        void main(){
            mat2x3 local=mat2x3(vec3(1.),vec3(2.));
            if(flag>0.) local=mat2x3(vec3(3.),vec3(4.));
            m=local;
            if(flag>0.) m[1]=vec3(5.); else m=mat2x3(vec3(6.),vec3(7.));
            gl_Position=vec4(m[0].x,m[1].y,local[0].z,1.);
        }";
        let shader = compile(source, true, true).unwrap();
        let feedback = shader.feedback_varying("m").unwrap();
        for (flag, expected) in [(1., [3., 5., 3., 1.]), (-1., [6., 7., 1., 1.])] {
            let mut attrs = [[0.; 4]; MAX_ATTRIBUTES];
            attrs[0][0] = flag;
            let eval = |expr: &Expr| expr.eval(&attrs, Kind::Float, &[], &[], 0, 0);
            assert_eq!(eval(&shader.output), expected);
            for (k, col) in feedback.columns.iter().enumerate() {
                assert_eq!(eval(col.as_ref().unwrap())[..3], [expected[k]; 3]);
            }
        }
        assert!(compile(
            &source.replace("m[1]=vec3(5.)", "m[1]=vec2(5.)"),
            true,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_feedback_matrix_array_keeps_column_order() {
        let src = "#version 300 es\nflat out mat2x3 m[2];void main(){gl_Position=vec4(1.);
        m[0][0]=vec3(1.);m[0][1]=vec3(2.);m[1][0]=vec3(3.);m[1][1]=vec3(4.);}";
        let shader = compile(src, true, true).unwrap();
        let all = shader.feedback_varying("m").unwrap();
        assert_eq!((all.gl_type, all.count, all.components()), (0x8b65, 2, 12));
        let second = shader.feedback_varying("m[1]").unwrap();
        assert_eq!((second.count, second.components()), (1, 6));
        for (i, column) in all.columns.iter().enumerate() {
            let value = column.as_ref().unwrap().eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &[],
                &[],
                0,
                0,
            );
            assert_eq!(value[..3], [i as f32 + 1.; 3]);
        }
        assert!(compile(&src.replace("m[0][1]", "m[0][2]"), true, true).is_err());
        assert!(shader.feedback_varying("m:2:0").is_none());
    }
    #[test]
    fn webgl2_branch_scope_and_global_initializer_side_effects() {
        let src="precision mediump float;void main(){int k=3;if(true)int g=k=4;else int g=2;if(true)int g=1;else int k=5;gl_FragColor=vec4(float(k));}";
        compile(src, false, true).unwrap();
        assert!(compile(&src.replace("float(k)", "float(g)"), false, true).is_err());
        assert!(compile(
            "void main(){for(int i=0;i<3;i++){int i=0;}gl_Position=vec4(1.);}",
            true,
            true
        )
        .is_err());
        for init in ["a.x", "v++", "(v=2.)"] {
            let shader = format!(
                "attribute vec4 a;float v=0.;float x={init};void main(){{gl_Position=vec4(x);}}"
            );
            assert!(compile(&shader, true, true).is_err(), "{init}");
        }
    }

    #[test]
    fn webgl2_function_macros_rescan_arguments_and_bound_expansion() {
        let src="#version 300 es\n#define SUM(a,b) ((a)+(b))\n#define VALUE() 0.5\nvoid main(){gl_Position=SUM(SUM(vec4(0.25),vec4(VALUE())),\nvec4(0.25));}";
        let v = compile(src, true, true).unwrap();
        assert_eq!(
            v.output
                .eval(&[[0.; 4]; MAX_ATTRIBUTES], Kind::Float, &[], &[], 0, 0),
            [1.; 4]
        );
        for bad in [
            "#define F(x,x) x\nF(a,b)",
            "#define F(x) x\nF(a,b)",
            "#define F(x) x\nF(",
        ] {
            assert!(preprocess::preprocess(bad, true).is_err());
        }
    }
    #[test]
    fn webgl2_invariance_is_local_to_each_shader_and_version() {
        let vs = "varying vec4 v;void main(){gl_Position=v;}";
        let fs = "precision mediump float;invariant varying vec4 v;void main(){gl_FragColor=v;}";
        let f = compile(fs, false, true).unwrap();
        for (prefix, ok) in [
            ("invariant ", true),
            ("", false),
            ("#pragma STDGL invariant(all)\n", true),
        ] {
            let v = compile(&format!("{prefix}{vs}"), true, true).unwrap();
            assert_eq!(Program::link(v, f.clone(), &HashMap::new()).is_ok(), ok);
        }
        assert!(compile(
            "invariant gl_FrontFacing;void main(){gl_FragColor=vec4(1.);}",
            false,
            true
        )
        .is_err());
        assert!(compile(
            "#version 300 es\n#pragma STDGL invariant(all)\nvoid main(){}",
            false,
            true
        )
        .is_err());
    }

    #[test]
    fn webgl2_uniform_vectors_fit_with_loop_temporaries() {
        let src="uniform vec4 bank[1024];void main(){vec4 v=vec4(0.);for(int i=0;i<1024;++i){v=v+bank[i];}gl_Position=v;}";
        let mut v = compile(src, true, true).unwrap();
        v.uniforms[0].data[4095] = 0.75;
        assert_eq!(
            v.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &v.uniforms,
                &[],
                0,
                0
            ),
            [0., 0., 0., 0.75]
        );
        assert!(compile(&src.replace("1024", "1025"), true, true).is_err());
        let mut sum = String::new();
        let mut terms = Vec::new();
        for i in 0..127 {
            sum.push_str(&format!("uniform vec3 u{i};"));
            terms.push(format!("u{i}"));
        }
        sum.push_str(&format!(
            "void main(){{vec3 total={};gl_Position=vec4(total,1.);}}",
            terms.join("+")
        ));
        compile(&sum, true, true).unwrap();
    }
    #[test]
    fn webgl2_late_layout_reserves_matrix_columns_before_implicit_inputs() {
        let vs = "#version 300 es\nin vec4 p; layout(location=0) in mat4 m; void main(){gl_Position=m*p;}";
        let fs = "#version 300 es\nprecision highp float; out vec4 c; void main(){c=vec4(1.);}";
        let vertex = compile(vs, true, true).unwrap();
        let fragment = compile(fs, false, true).unwrap();
        let linked = Program::link(vertex.clone(), fragment.clone(), &HashMap::new()).unwrap();
        assert_eq!(&linked.locations[..5], &[4, 0, 1, 2, 3]);
        assert!(Program::link(vertex, fragment, &HashMap::from([("p".into(), 3)])).is_err());
    }
    #[test]
    fn webgl2_matrix_output_subscripts_check_constant_expressions() {
        let stage = |body: &str| {
            let source = format!(
                "#version 300 es\nout mat2x3 m;void main(){{gl_Position=vec4(0.);m=mat2x3(1.);{body}}}"
            );
            compile(&source, true, true)
        };
        for body in [
            "m[1].z=1.;",
            "m[0].xy=m[1].yx;",
            "m[gl_VertexID]=vec3(1.);",
            "m[1].xy+=m[0].yx;",
            "const int n=1;m[n-1][1+1]=1.;",
        ] {
            assert!(stage(body).is_ok(), "{body}");
        }
        for body in [
            "m[-1]=vec3(0.);",
            "m[2u]=vec3(1.);",
            "m[1+1]=vec3(0.);",
            "const int n=1;m[n-2]=vec3(0.);",
            "m[0][2+1]=1.;",
            "m[0][-1]=1.;",
            "m[0][3u]=1.;",
            "m[0].xx=vec2(1.);",
            "if(true){vec3 t=m[0];}m[1]=t;",
        ] {
            assert!(stage(body).is_err(), "{body}");
        }
    }
    #[test]
    fn webgl2_last_matrix_attribute_and_flat_varying_columns() {
        let vs = "#version 300 es\nlayout(location=28) in mat4 a; flat out mat4 m[8]; void main(){m[7]=a;gl_Position=a[0];}";
        let fs = "#version 300 es\nprecision highp float; flat in mat4 m[8]; out vec4 color; void main(){color=m[7][3];}";
        let p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert_ne!(p.vertex.flat & (1 << 31), 0);
        let mut provoking = Varyings::default();
        provoking[31] = [1., 2., 3., 4.];
        let input = Interpolants {
            flat: p.vertex.flat,
            provoking: &provoking,
            ..Default::default()
        };
        assert_eq!(input.component(127), 4.);
        assert!(compile(&vs.replace("location=28", "location=29"), true, true).is_err());
    }
    #[test]
    fn webgl2_legacy_sampler_loop_indices_are_scoped_and_validated() {
        let vs = "void main(){gl_Position=vec4(1.);}";
        let fs="precision mediump float;uniform sampler2D tex[2];uniform int k;
            void main(){vec4 c=vec4(0.);for(int i=1;i<3;++i){if(c.x>3.)break;c+=texture2D(tex[i-1],vec2(.5));}gl_FragColor=c;}";
        let mut p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        p.uniforms[0].data[1] = 1.;
        let result = p.shade(
            0,
            [Interpolants::default(); 3],
            [0.; 4],
            &[],
            &mut sample_buffer(),
            |unit, _, _, _, _| {
                Fragment::Normalized(if unit == 0 {
                    [1., 0., 0., 0.]
                } else {
                    [0., 1., 0., 1.]
                })
            },
        );
        assert!(matches!(
            result,
            Some((Fragment::Normalized([1., 1., 0., 1.]), _))
        ));
        assert!(compile(&fs.replace("i-1", "k"), false, true).is_err());
        let modern = format!(
            "#version 300 es\n{}",
            fs.replace("void main", "out vec4 color;void main")
                .replace("gl_FragColor", "color")
                .replace("texture2D", "texture")
        );
        assert!(compile(&modern, false, true).is_err());
        assert!(compile(&modern.replace("i-1", "1+1"), false, true).is_err());
        compile(&modern.replace("i-1", "2-1"), false, true).unwrap();
    }
    #[test]
    fn webgl2_uniform_sampler_fields_preserve_units_in_helper_arguments() {
        for (decl, param, access) in [
            ("sampler2D tex[2]", "", "arg.tex[1]"),
            ("sampler2D tex", "[2]", "arg[1].tex"),
        ] {
            let fs=format!("precision mediump float;struct S{{{decl};}};vec4 fetch(S arg{param}){{return texture2D({access},vec2(.5));}}uniform S u{param};void main(){{gl_FragColor=fetch(u);}}");
            let vs = "void main(){gl_Position=vec4(1.);}";
            let mut p = Program::link(
                compile(vs, true, true).unwrap(),
                compile(&fs, false, true).unwrap(),
                &HashMap::new(),
            )
            .unwrap();
            *p.uniforms.last_mut().unwrap().data.last_mut().unwrap() = 3.;
            let result = p.shade(
                0,
                [Interpolants::default(); 3],
                [0.; 4],
                &[],
                &mut sample_buffer(),
                |unit, _, _, _, _| Fragment::Normalized([unit as f32, 0., 0., 1.]),
            );
            assert!(matches!(
                result,
                Some((Fragment::Normalized([3., 0., 0., 1.]), _))
            ));
        }
        assert!(compile("#version 300 es\nstruct S{sampler2D tex;};uniform Block{S s;};void main(){gl_Position=vec4(0.);}",true,true).is_err());
    }
    #[test]
    fn webgl2_empty_declarators_and_constant_sequence_extent() {
        for src in [
            "void main(){float;gl_Position=vec4(0.);}",
            "void main(){float, a=0.;gl_Position=vec4(a);}",
            "struct S{float x;},a;void main(){a.x=1.;gl_Position=vec4(a.x);}",
            "void main(){float a[(2,3)];a[2]=1.;gl_Position=vec4(a[2]);}",
        ] {
            compile(src, true, true).unwrap();
        }
        assert!(compile(
            "struct S{float;float x;};void main(){gl_Position=vec4(0.);}",
            true,
            true
        )
        .is_err());
        let long = format!(
            "precision mediump float;{}\n#define A 1.\nvoid main(){{gl_FragColor=vec4(A);}}",
            " ".repeat(100000)
        );
        compile(&long, false, true).unwrap();
    }
    #[test]
    fn webgl2_opaque_record_operations_and_nesting_limits() {
        let prefix = "precision mediump float;struct S{sampler2D t;};uniform S a;uniform S b;";
        for body in ["S x;x=a;", "bool same=a==b;"] {
            assert!(compile(
                &format!("{prefix}void main(){{{body}gl_FragColor=vec4(1.);}}"),
                false,
                true
            )
            .is_err());
        }
        let four = "struct A{float x;};struct B{A a;};struct C{B b;};struct D{C c;};";
        compile(
            &format!("{four}void main(){{gl_Position=vec4(0.);}}"),
            true,
            true,
        )
        .unwrap();
        assert!(compile(
            &format!("{four}struct E{{D d;}};void main(){{gl_Position=vec4(0.);}}"),
            true,
            true
        )
        .is_err());
    }
    #[test]
    fn webgl2_legacy_loop_bounds_and_conditional_types() {
        let src = "void main(){const int k=5;for(int i=0;i<5+k;i++){}gl_Position=vec4(1.);}";
        compile(src, true, true).unwrap();
        assert!(compile(&src.replace("const ", ""), true, true).is_err());
        for fs in [
            "precision mediump float; const bool a=true;const bool b=false;bool c=true?a:b;void main(){gl_FragColor=vec4(c);}",
            "precision mediump float; const ivec2 a=ivec2(1);const ivec2 b=ivec2(0);ivec2 c=true?a:b;void main(){gl_FragColor=vec4(c,c);}",
            "void main(){precision mediump float;float a=1.,b=a>0.?1.:0.;gl_FragColor=vec4(b);}"]{
            compile(fs,false,true).unwrap();
        }
        assert!(compile(
            "precision mediump float;struct S{bool x[2];};void main(){S a;S b;S c=true?a:b;}",
            false,
            true
        )
        .is_err());
    }
    #[test]
    fn webgl2_ordered_varying_arrays_use_dynamic_element_addresses() {
        let vs="#version 300 es\nout vec2 v[4];void main(){for(int i=0;i<4;i++){v[i]=vec2(float(i),1.);}gl_Position=vec4(0.);}";
        let fs="#version 300 es\nprecision highp float;in vec2 v[4];uniform int index;out vec4 c;void main(){c=vec4(v[index],v[0]);}";
        let mut p = Program::link(
            compile(vs, true, true).unwrap(),
            compile(fs, false, true).unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        p.uniforms[0].data[0] = 3.;
        let mut varyings = Varyings::default();
        for (i, k, expr) in &p.vertex.varying_out {
            varyings[*i] = expr.eval(&[[0.; 4]; MAX_ATTRIBUTES], *k, &p.uniforms, &[], 0, 0);
        }
        let input = Interpolants {
            vertices: [&varyings; 3],
            ..Default::default()
        };
        assert!(matches!(
            p.shade(
                0,
                [input; 3],
                [0.; 4],
                &[],
                &mut sample_buffer(),
                |_, _, _, _, _| unreachable!()
            ),
            Some((Fragment::Normalized([3., 1., 0., 1.]), _))
        ));
    }
    #[test]
    fn webgl2_legacy_fragment_output_declarations_and_static_writes() {
        let fs="precision mediump float;invariant gl_FragColor;invariant gl_FragData;void main(){gl_FragColor=vec4(1.);}";
        compile(fs, false, true).unwrap();
        compile(&fs.replace("gl_FragColor=", "gl_FragData[0]="), false, true).unwrap();
        assert!(compile(
            &fs.replace("gl_FragColor=", "gl_FragData[0]=vec4(0.);gl_FragColor="),
            false,
            true
        )
        .is_err());
    }
    #[test]
    fn webgl2_legacy_unsigned_type_names_are_identifiers() {
        for src in ["struct uint{vec4 uint;};struct Foo{uint uint;};attribute vec4 position;void main(){Foo f;f.uint.uint=position;gl_Position=f.uint.uint;}",
            "precision mediump float;vec4 foo(vec4 uint){return uint;}void main(){gl_FragColor=foo(vec4(1.));}",
            "varying vec4 uint;attribute vec4 position;void main(){gl_Position=position;uint=position;}",
            "precision mediump float;varying vec4 uint;void main(){gl_FragColor=uint;}",
            "precision mediump float;uniform vec4 uint;void main(){gl_FragColor=uint;}"]{
            compile(src,src.contains("gl_Position"),true).unwrap_or_else(|e|panic!("{src}: {e}"));
        }
    }
    #[test]
    fn webgl2_unbraced_and_uniform_bounded_loops_read_uniform_arrays() {
        for bound in ["4", "n"] {
            let src=format!("#version 300 es\nuniform float arr[4];uniform int n;void main(){{float sum=0.;for(int i=0;i<{bound};i++)sum+=arr[i];gl_Position=vec4(sum);}}");
            let mut v = compile(&src, true, true).unwrap();
            v.uniforms[0].data.copy_from_slice(&[1., 2., 3., 4.]);
            v.uniforms[1].data[0] = 3.;
            assert_eq!(
                v.output.eval(
                    &[[0.; 4]; MAX_ATTRIBUTES],
                    Kind::Float,
                    &v.uniforms,
                    &[],
                    0,
                    0
                ),
                [if bound == "4" { 10. } else { 6. }; 4]
            );
        }
    }
    #[test]
    fn webgl2_ordered_vector_and_matrix_column_indexing() {
        let src="#version 300 es\nuniform int k;void main(){mediump mat2 m;m[0]=vec2(1.,2.);m[1]=vec2(3.,4.);mediump vec2 v;v=m[k];gl_Position=vec4(v,m[0]);}";
        let mut v = compile(src, true, true).unwrap();
        v.uniforms[0].data[0] = 1.;
        assert_eq!(
            v.output.eval(
                &[[0.; 4]; MAX_ATTRIBUTES],
                Kind::Float,
                &v.uniforms,
                &[],
                0,
                0
            ),
            [3., 4., 1., 2.]
        );
    }
    #[test]
    fn webgl2_sequence_constant_rules_depend_on_shader_version() {
        for decl in ["float a[(2,3)];", "const float f=(0.,1.);"] {
            let src = format!("void main(){{int j;{decl}gl_Position=vec4(0.);}}");
            compile(&src, true, true).unwrap();
            assert!(compile(&format!("#version 300 es\n{src}"), true, true).is_err());
        }
        compile(
            "#version 300 es\nvoid main(){int j;float f=(0.,1.);gl_Position=vec4(f);}",
            true,
            true,
        )
        .unwrap();
    }
}
