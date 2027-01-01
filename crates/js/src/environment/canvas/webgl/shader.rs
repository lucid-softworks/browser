//! Compile GLSL ES expressions to bounded register programs.
//! No page-supplied shader source is submitted to a native graphics driver.
use super::{
    api::*,
    texture::{Level, Textures},
    Color, MAX_ATTRIBUTES,
};
use std::collections::{HashMap, HashSet};

mod condition;
mod preprocess;

type Result<T> = std::result::Result<T, &'static str>;
pub type Varyings = [Color; 8];
#[derive(Clone, Copy)]
pub struct Fragment {
    pub coord: Color,
    pub depth_range: [f32; 2],
    pub front: bool,
    pub point: [f32; 2],
}
pub type Gradients = [[[f32; 4]; 2]; 8];
pub type Data = [f32; 16];
#[derive(Clone, Copy, PartialEq, Eq)]
enum Precision {
    Low,
    Medium,
    High,
}
impl Precision {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "highp" => Some(Self::High),
            "mediump" => Some(Self::Medium),
            "lowp" => Some(Self::Low),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Variable {
    precision: Option<Precision>,
    pub name: String,
    pub ty: i32,
    pub slot: usize,
    pub count: usize,
    pub element: usize,
    pub array: bool,
}
impl Variable {
    fn base(&self) -> &str {
        self.name.split('[').next().unwrap()
    }
}
// GLSL ES 1.00 Appendix A. Each array occupies a rectangle, with
// successive elements at the same component offset in consecutive rows.
// Matrices take one row per column, and mat2 reserves the full row width.
fn pack(vars: &[Variable], limit: usize) -> Result<Vec<usize>> {
    let mut rectangles = Vec::new();
    for (i, v) in vars.iter().enumerate().filter(|(_, v)| v.element == 0) {
        let columns = matrix(v.ty);
        let components = match columns {
            0 => width(v.ty),
            2 => 4,
            _ => columns,
        };
        let rows = columns.max(1) * v.count;
        if rows > limit {
            return Err("Shader array exceeds vector limit");
        }
        rectangles.push((components, rows, i));
    }
    rectangles.sort_by_key(|&(width, height, _)| std::cmp::Reverse((width, height)));
    let mut occupied = vec![0u8; limit];
    let mut offsets = vec![0; vars.len()];
    for (width, height, i) in rectangles {
        let bits = (1u8 << width) - 1;
        // Fill the left pair from the top and the right pair from the
        // bottom. Scalars use the smallest contiguous gap that fits.
        let mut best = None;
        for lane in (0..=4 - width).step_by(width) {
            let mask = bits << lane;
            let mut start = 0;
            for end in 0..=limit {
                if end < limit && occupied[end] & mask == 0 {
                    continue;
                }
                let gap = end - start;
                if gap >= height {
                    let row = if width == 2 && lane == 2 {
                        end - height
                    } else {
                        start
                    };
                    let candidate = (if width == 1 { gap } else { 0 }, lane, row);
                    if best.is_none_or(|b| candidate < b) {
                        best = Some(candidate);
                    }
                }
                start = end + 1;
            }
        }
        let (_, lane, row) = best.ok_or("Shader vector packing limit exceeded")?;
        for line in &mut occupied[row..row + height] {
            *line |= bits << lane;
        }
        let stride = matrix(vars[i].ty).max(1);
        for element in 0..vars[i].count {
            offsets[i + element] = (row + element * stride) * 4 + lane;
        }
    }
    Ok(offsets)
}

pub fn width(ty: i32) -> usize {
    match ty {
        FLOAT_VEC2 | INT_VEC2 | BOOL_VEC2 => 2,
        FLOAT_VEC3 | INT_VEC3 | BOOL_VEC3 => 3,
        FLOAT_VEC4 | INT_VEC4 | BOOL_VEC4 | FLOAT_MAT2 => 4,
        FLOAT_MAT3 => 9,
        FLOAT_MAT4 => 16,
        _ => 1,
    }
}
fn matrix(ty: i32) -> usize {
    match ty {
        FLOAT_MAT2 => 2,
        FLOAT_MAT3 => 3,
        FLOAT_MAT4 => 4,
        _ => 0,
    }
}
fn component(ty: i32) -> i32 {
    match ty {
        BOOL_VEC2 | BOOL_VEC3 | BOOL_VEC4 => BOOL,
        INT_VEC2 | INT_VEC3 | INT_VEC4 => INT,
        FLOAT_VEC2 | FLOAT_VEC3 | FLOAT_VEC4 | FLOAT_MAT2 | FLOAT_MAT3 | FLOAT_MAT4 => FLOAT,
        _ => ty,
    }
}
fn components(ty: i32, n: usize) -> i32 {
    let types = match component(ty) {
        BOOL => [BOOL, BOOL_VEC2, BOOL_VEC3, BOOL_VEC4],
        INT => [INT, INT_VEC2, INT_VEC3, INT_VEC4],
        _ => [FLOAT, FLOAT_VEC2, FLOAT_VEC3, FLOAT_VEC4],
    };
    types[n - 1]
}
// GLSL ES 1.00 has no implicit numeric conversions. Scalar broadcasting
// preserves the component type. Only multiplication mixes vectors and matrices.
fn arithmetic(op: char, a: i32, b: i32) -> Result<i32> {
    if !matches!(component(a), INT | FLOAT) || component(a) != component(b) {
        return Err("Expected matching numeric component types");
    }
    if a == b || width(b) == 1 {
        return Ok(a);
    }
    if width(a) == 1 {
        return Ok(b);
    }
    if op == '*' {
        if matrix(a) == width(b) && matrix(b) == 0 {
            return Ok(b);
        }
        if matrix(b) == width(a) && matrix(a) == 0 {
            return Ok(a);
        }
    }
    Err("Incompatible arithmetic operands")
}
fn kind(s: &str) -> Result<i32> {
    Ok(match s {
        "float" => FLOAT,
        "int" => INT,
        "bool" => BOOL,
        "vec2" => FLOAT_VEC2,
        "vec3" => FLOAT_VEC3,
        "vec4" => FLOAT_VEC4,
        "ivec2" => INT_VEC2,
        "ivec3" => INT_VEC3,
        "ivec4" => INT_VEC4,
        "bvec2" => BOOL_VEC2,
        "bvec3" => BOOL_VEC3,
        "bvec4" => BOOL_VEC4,
        "mat2" => FLOAT_MAT2,
        "mat3" => FLOAT_MAT3,
        "mat4" => FLOAT_MAT4,
        "sampler2D" => SAMPLER_2D,
        "samplerCube" => SAMPLER_CUBE,
        _ => return Err("Unknown GLSL type"),
    })
}
// Resolve the GLSL ES 1.00 built-ins by argument type, including the
// scalar overloads available for only some vector operations.
fn builtin(name: &str, args: &[i32], vertex: bool) -> Result<i32> {
    let float = |ty| component(ty) == FLOAT && matrix(ty) == 0;
    let vector = |ty| matrix(ty) == 0 && width(ty) > 1;
    let scalar_or_same = |x, y| y == FLOAT || x == y;
    let result = match (name, args) {
        (
            "texture2D" | "texture2DProj" | "textureCube" | "texture2DLod" | "texture2DProjLod"
            | "textureCubeLod",
            [sampler, coord, rest @ ..],
        ) => {
            let explicit = name.ends_with("Lod");
            let valid = match name.trim_end_matches("Lod") {
                "texture2D" => *sampler == SAMPLER_2D && *coord == FLOAT_VEC2,
                "texture2DProj" => {
                    *sampler == SAMPLER_2D && matches!(*coord, FLOAT_VEC3 | FLOAT_VEC4)
                }
                _ => *sampler == SAMPLER_CUBE && *coord == FLOAT_VEC3,
            };
            if !valid
                || !match rest {
                    [] => !explicit,
                    [FLOAT] => explicit == vertex,
                    _ => false,
                }
            {
                return Err("Invalid texture arguments or shader stage");
            }
            FLOAT_VEC4
        }
        ("any" | "all", &[a]) if vector(a) && component(a) == BOOL => BOOL,
        ("not", &[a]) if vector(a) && component(a) == BOOL => a,
        (
            "equal" | "notEqual" | "lessThan" | "greaterThan" | "lessThanEqual"
            | "greaterThanEqual",
            &[a, b],
        ) if vector(a)
            && a == b
            && (component(a) != BOOL || matches!(name, "equal" | "notEqual")) =>
        {
            components(BOOL, width(a))
        }
        ("length", &[a]) if float(a) => FLOAT,
        ("dot" | "distance", &[a, b]) if float(a) && a == b => FLOAT,
        ("cross", [FLOAT_VEC3, FLOAT_VEC3]) => FLOAT_VEC3,
        ("matrixCompMult", &[a, b]) if matrix(a) > 0 && a == b => a,
        ("atan" | "pow" | "reflect", &[a, b]) if float(a) && a == b => a,
        ("min" | "max" | "mod", &[a, b]) if float(a) && scalar_or_same(a, b) => a,
        ("step", &[edge, x]) if float(x) && scalar_or_same(x, edge) => x,
        ("smoothstep", &[a, b, x]) if float(x) && a == b && scalar_or_same(x, a) => x,
        ("clamp", &[x, a, b]) if float(x) && a == b && scalar_or_same(x, a) => x,
        ("mix", &[x, y, a]) if float(x) && x == y && scalar_or_same(x, a) => x,
        ("faceforward", &[x, y, z]) if float(x) && x == y && y == z => x,
        ("refract", &[x, y, FLOAT]) if float(x) && x == y => x,
        (
            "radians" | "degrees" | "asin" | "acos" | "atan" | "sign" | "abs" | "cos" | "sin"
            | "tan" | "normalize" | "floor" | "ceil" | "fract" | "sqrt" | "exp" | "log" | "exp2"
            | "log2" | "inversesqrt",
            &[x],
        ) if float(x) => x,
        _ => return Err("No matching GLSL function overload"),
    };
    Ok(result)
}

#[derive(Clone, Copy)]
struct Reg {
    i: usize,
    ty: i32,
}
#[derive(Clone)]
enum Op {
    Constant(f32),
    Copy(Reg),
    LoopIndex(f32),
    Repeat {
        index: usize,
        step: f32,
        iterations: usize,
        stop: Reg,
        guards: Vec<(Reg, bool)>,
        updates: Vec<(usize, usize)>,
    },
    Attribute(usize),
    Uniform(usize),
    Varying(usize),
    Coord,
    DepthRange(usize),
    Front,
    Point,
    Construct(Vec<Reg>),
    Swizzle(Reg, Vec<usize>),
    Binary(char, Reg, Reg),
    Call(String, Vec<Reg>),
    Select(Reg, Reg, Reg),
    Compare(String, Reg, Reg),
    Replace(Reg, Reg, Vec<usize>),
    Index(Reg, Reg),
    ArrayElement(usize, usize, Reg),
    // Local array values are immutable lists of register references. Updates
    // allocate a new list so branches can select between versions.
    LocalArray(Vec<Reg>),
    Record(Vec<Reg>),
    LocalElement(Vec<Reg>, Reg),
}
#[derive(Clone, Default)]
pub struct Shader {
    code: Vec<(i32, Op)>,
    repeated_cost: usize,
    pub used: [bool; 8],
    output: usize,
    discard: Option<usize>,
    point_size: Option<usize>,
    pub attributes: Vec<Variable>,
    pub uniforms: Vec<Variable>,
    varyings: Vec<Variable>,
    varying_offsets: Vec<usize>,
    invariant: HashSet<String>,
    varying_reads: HashSet<String>,
    // Structure names and ordered field paths must agree independently of
    // shader-local numeric type ids. Leaf types and precision are checked below.
    uniform_records: HashMap<String, Vec<(String, String, usize)>>,
}
#[derive(Clone)]
pub struct Program {
    pub vertex: Shader,
    pub fragment: Shader,
    pub uniforms: Vec<Variable>,
    pub data: Vec<Data>,
}
impl Program {
    pub fn link(
        mut vertex: Shader,
        mut fragment: Shader,
        bindings: &HashMap<String, usize>,
    ) -> Result<Self> {
        let mut used = [false; MAX_ATTRIBUTES];
        // A matrix consumes consecutive attribute locations, one per column.
        // Reserve explicit bindings before packing the remaining attributes.
        for explicit in [true, false] {
            for a in &mut vertex.attributes {
                let binding = bindings.get(&a.name).copied();
                if binding.is_some() != explicit {
                    continue;
                }
                let n = matrix(a.ty).max(1);
                let i = binding
                    .or_else(|| used.windows(n).position(|v| !v.contains(&true)))
                    .ok_or("Attribute limit exceeded")?;
                if i + n > MAX_ATTRIBUTES || used[i..i + n].contains(&true) {
                    return Err("Conflicting attribute locations");
                }
                used[i..i + n].fill(true);
                vertex.code[a.slot].1 = Op::Attribute(i);
                a.slot = i;
            }
        }
        vertex.used = used;
        for (input, output) in [
            ("gl_FragCoord", "gl_Position"),
            ("gl_PointCoord", "gl_PointSize"),
        ] {
            if fragment.invariant.contains(input) && !vertex.invariant.contains(output) {
                return Err("Invariant fragment input requires invariant vertex output");
            }
        }
        for v in &fragment.varyings {
            if !fragment.varying_reads.contains(v.base())
                && !vertex.varyings.iter().any(|other| other.base() == v.base())
            {
                continue;
            }
            if vertex.invariant.contains(v.base()) != fragment.invariant.contains(v.base()) {
                return Err("Varying invariance disagrees");
            }
            let i = vertex
                .varyings
                .iter()
                .position(|a| a.name == v.name && a.ty == v.ty && a.count == v.count)
                .ok_or("Unmatched fragment varying")?;
            fragment.code[v.slot].1 = Op::Varying(vertex.varying_offsets[i]);
        }
        for (name, fields) in &vertex.uniform_records {
            if fragment
                .uniform_records
                .get(name)
                .is_some_and(|other| other != fields)
                || fragment.uniforms.iter().any(|v| &v.name == name)
            {
                return Err("Uniform structure definitions disagree");
            }
        }
        if vertex
            .uniforms
            .iter()
            .any(|v| fragment.uniform_records.contains_key(&v.name))
        {
            return Err("Uniform structure definitions disagree");
        }
        let mut uniforms: Vec<Variable> = vec![];
        for stage in [&mut vertex, &mut fragment] {
            for u in &stage.uniforms {
                let i = if let Some(i) = uniforms.iter().position(|a| a.name == u.name) {
                    if uniforms[i].precision != u.precision {
                        return Err("Uniform precision disagrees");
                    }
                    if uniforms[i].ty != u.ty
                        || uniforms[i].count != u.count
                        || uniforms[i].array != u.array
                    {
                        return Err("Uniform types disagree");
                    }
                    i
                } else {
                    uniforms.push(u.clone());
                    uniforms.len() - 1
                };
                stage.code[u.slot].1 = Op::Uniform(i);
            }
        }
        // Built-in uniforms participate in reflection once per program.
        // Their values come from draw state, so they have no writable storage.
        let data = vec![[0.; 16]; uniforms.len()];
        if let Some(stage) = [&vertex, &fragment].into_iter().find(|stage| {
            stage
                .code
                .iter()
                .any(|(_, op)| matches!(op, Op::DepthRange(_)))
        }) {
            for (slot, (_, op)) in stage.code.iter().enumerate() {
                if let Op::DepthRange(index) = op {
                    let field = ["near", "far", "diff"][*index];
                    uniforms.push(Variable {
                        precision: Some(Precision::High),
                        name: format!("gl_DepthRange.{field}"),
                        ty: FLOAT,
                        slot,
                        count: 1,
                        element: 0,
                        array: false,
                    });
                }
            }
        }
        Ok(Self {
            vertex,
            fragment,
            data,
            uniforms,
        })
    }
}
impl Shader {
    // Follow the compiled data dependencies rather than matching shader text.
    // Built-in inputs are always declared, but often don't reach either output.
    pub fn constant_across_draw(&self, uniforms: &[Data], textures: &Textures) -> bool {
        let mut fixed: Vec<bool> = Vec::with_capacity(self.code.len());
        for (_, op) in &self.code {
            let same = |r: &Reg| fixed[r.i];
            let uniform = match op {
                Op::LoopIndex(_) => true,
                Op::Repeat {
                    stop,
                    updates,
                    guards,
                    ..
                } => {
                    // A varying trip count or carried value can affect every
                    // result even if the first iteration was uniform.
                    if !same(stop)
                        || guards.iter().any(|(reg, _)| !same(reg))
                        || updates.iter().any(|&(_, src)| !fixed[src])
                    {
                        return false;
                    }
                    true
                }
                Op::Copy(r) => same(r),
                Op::Constant(_) | Op::Uniform(_) | Op::DepthRange(_) => true,
                Op::Coord | Op::Front | Op::Point | Op::Varying(_) | Op::Attribute(_) => false,
                Op::Construct(args) | Op::Record(args) | Op::LocalArray(args) => {
                    args.iter().all(same)
                }
                Op::Call(name, args) if name.starts_with("texture") => {
                    // A varying coordinate can change both the texel and the
                    // implicit mip level. A 1x1 2D texture has only one of each.
                    let Op::Uniform(unit) = self.code[args[0].i].1 else {
                        return false;
                    };
                    args[0].ty == SAMPLER_2D && textures.single_texel(uniforms[unit][0] as usize)
                }
                Op::Call(_, args) => args.iter().all(same),
                Op::Swizzle(r, _) | Op::ArrayElement(_, _, r) => same(r),
                Op::LocalElement(values, index) => same(index) && values.iter().all(same),
                Op::Binary(_, a, b)
                | Op::Compare(_, a, b)
                | Op::Index(a, b)
                | Op::Replace(a, b, _) => same(a) && same(b),
                Op::Select(c, a, b) => same(c) && same(a) && same(b),
            };
            fixed.push(uniform);
        }
        fixed[self.output] && self.discard.is_none_or(|i| fixed[i])
    }

    // Record the actual register operands. Record and local array
    // constructors are compile-time lists, not loads of all their leaves.
    fn referenced(&self) -> HashSet<usize> {
        let mut used = HashSet::from([self.output]);
        used.extend(self.discard);
        used.extend(self.point_size);
        used.extend(self.varyings.iter().map(|v| v.slot));
        for (_, op) in &self.code {
            match op {
                Op::Copy(r) | Op::Swizzle(r, _) => {
                    used.insert(r.i);
                }
                Op::Select(a, b, c) => used.extend([a.i, b.i, c.i]),
                Op::Binary(_, a, b)
                | Op::Compare(_, a, b)
                | Op::Replace(a, b, _)
                | Op::Index(a, b) => used.extend([a.i, b.i]),
                Op::Construct(args) | Op::Call(_, args) => used.extend(args.iter().map(|r| r.i)),
                Op::LocalElement(args, r) => {
                    used.insert(r.i);
                    used.extend(args.iter().map(|a| a.i));
                }
                Op::ArrayElement(start, len, r) => {
                    used.insert(r.i);
                    used.extend(*start..start + len);
                }
                Op::Repeat {
                    stop,
                    guards,
                    updates,
                    ..
                } => {
                    used.insert(stop.i);
                    used.extend(guards.iter().map(|(r, _)| r.i));
                    used.extend(updates.iter().map(|&(_, src)| src));
                }
                Op::LocalArray(_)
                | Op::Record(_)
                | Op::Constant(_)
                | Op::Uniform(_)
                | Op::Attribute(_)
                | Op::Varying(_)
                | Op::Coord
                | Op::Point
                | Op::DepthRange(_)
                | Op::Front
                | Op::LoopIndex(_) => {}
            }
        }
        used
    }

    fn allocate_inputs(&mut self, vertex: bool) -> Result<()> {
        let attributes = self
            .attributes
            .iter()
            .map(|v| matrix(v.ty).max(1))
            .sum::<usize>();
        let uniforms = pack(&self.uniforms, 128);
        let varyings = pack(&self.varyings, 8);
        if attributes > MAX_ATTRIBUTES || uniforms.is_err() || varyings.is_err() {
            let used = self.referenced();
            if attributes > MAX_ATTRIBUTES {
                self.attributes.retain(|v| used.contains(&v.slot));
            }
            if uniforms.is_err() {
                // Keep contiguous array locations even for constant subscripts.
                self.uniforms.retain(|v| {
                    let first = v.slot - v.element;
                    if (first..first + v.count).any(|i| used.contains(&i)) {
                        return true;
                    }
                    self.code[v.slot].1 = Op::Constant(0.);
                    false
                });
                pack(&self.uniforms, 128)?;
            }
            if varyings.is_err() {
                let written: HashSet<String> = self
                    .varyings
                    .iter()
                    .filter(|v| vertex && !matches!(self.code[v.slot].1, Op::Varying(_)))
                    .map(|v| v.base().to_owned())
                    .collect();
                self.varyings.retain(|v| {
                    written.contains(v.base()) || self.varying_reads.contains(v.base())
                });
            }
        }
        self.varying_offsets = match varyings {
            Ok(offsets) => offsets,
            Err(_) => pack(&self.varyings, 8)?,
        };
        Ok(())
    }
    pub fn cost(&self) -> usize {
        self.code.len() + self.repeated_cost
    }
    pub fn run(
        &self,
        inputs: &Varyings,
        uniforms: &[Data],
        textures: &Textures,
        depth_range: [f32; 2],
        regs: &mut Vec<Data>,
    ) -> Color {
        self.evaluate(
            inputs,
            uniforms,
            textures,
            Fragment {
                coord: [0.; 4],
                depth_range,
                front: true,
                point: [0.; 2],
            },
            regs,
            &[[[0.; 4]; 2]; 8],
        )
        .0
    }
    // The instruction stream executes once, plus the body of each taken
    // back edge. Count actual work so untaken loops do not exhaust a draw.
    pub fn evaluate(
        &self,
        inputs: &Varyings,
        uniforms: &[Data],
        textures: &Textures,
        fragment: Fragment,
        regs: &mut Vec<Data>,
        gradients: &Gradients,
    ) -> (Color, usize) {
        let mut work = self.code.len();
        regs.clear();
        while let Some((ty, op)) = self.code.get(regs.len()) {
            let n = width(*ty);
            let mut d = [0.; 16];
            let get = |r: Reg, i: usize| regs[r.i][if width(r.ty) == 1 { 0 } else { i }];
            match op {
                Op::Select(cond, a, b) => d = regs[if get(*cond, 0) != 0. { a.i } else { b.i }],
                Op::Replace(old, value, indices) => {
                    d = regs[old.i];
                    for (j, &k) in indices.iter().enumerate() {
                        d[k] = get(*value, j)
                    }
                }
                Op::Compare(op, a, b) => {
                    let x = get(*a, 0);
                    let y = get(*b, 0);
                    d[0] = f32::from(match op.as_str() {
                        "<" => x < y,
                        ">" => x > y,
                        "<=" => x <= y,
                        ">=" => x >= y,
                        "==" => regs[a.i][..width(a.ty)] == regs[b.i][..width(b.ty)],
                        "!=" => regs[a.i][..width(a.ty)] != regs[b.i][..width(b.ty)],
                        "&&" => x != 0. && y != 0.,
                        "||" => x != 0. || y != 0.,
                        "^^" => (x != 0.) ^ (y != 0.),
                        _ => false,
                    });
                }
                Op::LocalArray(_) | Op::Record(_) => (),
                Op::LocalElement(values, index) => {
                    if let Some(value) = values.get(get(*index, 0) as usize) {
                        d = regs[value.i];
                    }
                }
                Op::ArrayElement(start, len, index) => {
                    let k = get(*index, 0) as usize;
                    if k < *len {
                        d = regs[*start + k]
                    }
                }
                Op::Index(r, index) => {
                    let start = (get(*index, 0) as usize).saturating_mul(n);
                    if start <= width(r.ty) - n {
                        d[..n].copy_from_slice(&regs[r.i][start..start + n])
                    }
                }
                Op::Constant(x) => d[0] = *x,
                Op::Copy(value) => d = regs[value.i],
                Op::LoopIndex(start) => d[0] = *start,
                Op::Repeat {
                    index,
                    step,
                    iterations,
                    stop,
                    guards,
                    updates,
                } => {
                    // The second lane of the scalar index counts iterations.
                    // Its bound is independent of floating point rounding.
                    if regs[stop.i][0] == 0.
                        && regs[*index][1] + 1. < *iterations as f32
                        && guards
                            .iter()
                            .all(|(r, expected)| (regs[r.i][0] != 0.) == *expected)
                    {
                        work += regs.len() - *index;
                        for &(dst, src) in updates {
                            regs[dst] = regs[src];
                        }
                        regs[*index][0] += *step;
                        regs[*index][1] += 1.;
                        regs.truncate(*index + 1);
                        continue;
                    }
                }
                Op::Attribute(i) if matrix(*ty) > 0 => {
                    let m = matrix(*ty);
                    for j in 0..m {
                        d[j * m..(j + 1) * m].copy_from_slice(&inputs[*i + j][..m])
                    }
                }
                Op::Attribute(i) => d[..4].copy_from_slice(&inputs[*i]),
                Op::Varying(offset) => {
                    let len = matrix(*ty).max(1);
                    let size = n / len;
                    for j in 0..len {
                        d[j * size..(j + 1) * size].copy_from_slice(
                            &inputs[offset / 4 + j][offset % 4..offset % 4 + size],
                        );
                    }
                }
                Op::Uniform(i) => d = uniforms[*i],
                Op::DepthRange(i) => {
                    let [near, far] = fragment.depth_range;
                    d[0] = [near, far, far - near][*i];
                }
                Op::Coord => d[..4].copy_from_slice(&fragment.coord),
                Op::Front => d[0] = f32::from(fragment.front),
                Op::Point => d[..2].copy_from_slice(&fragment.point),
                Op::Construct(args) => {
                    let src = matrix(args[0].ty);
                    let dst = matrix(*ty);
                    if src != 0 && dst != 0 {
                        // Copy the upper-left submatrix in column-major order
                        // and fill new rows and columns from the identity.
                        for col in 0..dst {
                            for row in 0..dst {
                                d[col * dst + row] = if col < src && row < src {
                                    get(args[0], col * src + row)
                                } else {
                                    f32::from(col == row)
                                };
                            }
                        }
                    } else if args.len() == 1 && width(args[0].ty) == 1 {
                        for j in 0..n {
                            if matrix(*ty) == 0 || j % (matrix(*ty) + 1) == 0 {
                                d[j] = get(args[0], 0)
                            }
                        }
                    } else {
                        for (dst, x) in d
                            .iter_mut()
                            .zip(args.iter().flat_map(|r| regs[r.i][..width(r.ty)].iter()))
                        {
                            *dst = *x
                        }
                    }
                }
                Op::Swizzle(a, indices) => {
                    for (j, &k) in indices.iter().enumerate() {
                        d[j] = get(*a, k)
                    }
                }
                Op::Binary(c, a, b) => {
                    let m = matrix(a.ty).max(matrix(b.ty));
                    for j in 0..n {
                        let x = get(*a, j);
                        let y = get(*b, j);
                        d[j] = match c {
                            '+' => x + y,
                            '-' => x - y,
                            '/' => x / y,
                            '*' if m > 0 && width(a.ty) > 1 && width(b.ty) > 1 => (0..m)
                                .map(|k| {
                                    let l = if matrix(a.ty) > 0 { k * m + j % m } else { k };
                                    let r = if matrix(b.ty) > 0 {
                                        (if matrix(a.ty) > 0 { j / m } else { j }) * m + k
                                    } else {
                                        k
                                    };
                                    get(*a, l) * get(*b, r)
                                })
                                .sum(),
                            _ => x * y,
                        }
                    }
                }
                Op::Call(name, args) => {
                    let a = args[0];
                    if name.starts_with("texture") {
                        let uv = &regs[args[1].i];
                        let divisor = if name.starts_with("texture2DProj") {
                            uv[width(args[1].ty) - 1]
                        } else {
                            1.
                        };
                        let value = args.get(2).map_or(0., |r| get(*r, 0));
                        let level = if name.ends_with("Lod") {
                            Level::Explicit(value)
                        } else {
                            let gradient = match self.code[args[1].i].1 {
                                Op::Varying(i) => gradients[i / 4]
                                    .map(|row| [row[i % 4] / divisor, row[i % 4 + 1] / divisor]),
                                _ => [[0.; 2]; 2],
                            };
                            Level::Implicit {
                                gradient,
                                bias: value,
                            }
                        };
                        d[..4].copy_from_slice(&textures.sample(
                            get(a, 0) as usize,
                            [uv[0] / divisor, uv[1] / divisor, uv[2]],
                            a.ty == SAMPLER_CUBE,
                            level,
                        ));
                    } else {
                        let length = || {
                            regs[a.i][..width(a.ty)]
                                .iter()
                                .map(|x| x * x)
                                .sum::<f32>()
                                .sqrt()
                        };
                        for j in 0..n {
                            let x = get(a, j);
                            let y = args.get(1).map_or(0., |b| get(*b, j));
                            let z = args.get(2).map_or(0., |c| get(*c, j));
                            d[j] = match name.as_str() {
                                "dot" => {
                                    (0..width(a.ty)).map(|i| get(a, i) * get(args[1], i)).sum()
                                }
                                "any" => {
                                    f32::from(regs[a.i][..width(a.ty)].iter().any(|v| *v != 0.))
                                }
                                "all" => {
                                    f32::from(regs[a.i][..width(a.ty)].iter().all(|v| *v != 0.))
                                }
                                "not" => f32::from(x == 0.),
                                "equal" => f32::from(x == y),
                                "notEqual" => f32::from(x != y),
                                "lessThan" => f32::from(x < y),
                                "greaterThan" => f32::from(x > y),
                                "lessThanEqual" => f32::from(x <= y),
                                "greaterThanEqual" => f32::from(x >= y),
                                "faceforward" => {
                                    if (0..width(a.ty))
                                        .map(|k| get(args[2], k) * get(args[1], k))
                                        .sum::<f32>()
                                        < 0.
                                    {
                                        x
                                    } else {
                                        -x
                                    }
                                }
                                "refract" => {
                                    let dot = (0..width(a.ty))
                                        .map(|k| get(args[1], k) * get(a, k))
                                        .sum::<f32>();
                                    let k = 1. - z * z * (1. - dot * dot);
                                    if k < 0. {
                                        0.
                                    } else {
                                        z * x - (z * dot + k.sqrt()) * y
                                    }
                                }
                                "length" => length(),
                                "radians" => x.to_radians(),
                                "degrees" => x.to_degrees(),
                                "asin" => x.asin(),
                                "acos" => x.acos(),
                                "atan" if args.len() == 2 => x.atan2(y),
                                "atan" => x.atan(),
                                "sign" => {
                                    if x == 0. {
                                        0.
                                    } else {
                                        x.signum()
                                    }
                                }
                                "distance" => (0..width(a.ty))
                                    .map(|k| (get(a, k) - get(args[1], k)).powi(2))
                                    .sum::<f32>()
                                    .sqrt(),
                                "cross" => {
                                    let i = (j + 1) % 3;
                                    let k = (j + 2) % 3;
                                    get(a, i) * get(args[1], k) - get(a, k) * get(args[1], i)
                                }
                                "reflect" => {
                                    x - 2.
                                        * y
                                        * (0..width(a.ty))
                                            .map(|k| get(a, k) * get(args[1], k))
                                            .sum::<f32>()
                                }
                                "matrixCompMult" => x * y,
                                "normalize" => x / length(),
                                "mix" => x + (y - x) * z,
                                "clamp" => x.max(y).min(z),
                                "min" => x.min(y),
                                "max" => x.max(y),
                                "pow" => x.powf(y),
                                "step" => f32::from(y >= x),
                                "smoothstep" => {
                                    let t = ((z - x) / (y - x)).clamp(0., 1.);
                                    t * t * (3. - 2. * t)
                                }
                                "abs" => x.abs(),
                                "sin" => x.sin(),
                                "cos" => x.cos(),
                                "tan" => x.tan(),
                                "floor" => x.floor(),
                                "ceil" => x.ceil(),
                                "fract" => x - x.floor(),
                                "sqrt" => x.sqrt(),
                                "mod" => x - y * (x / y).floor(),
                                "exp" => x.exp(),
                                "log" => x.ln(),
                                "exp2" => x.exp2(),
                                "log2" => x.log2(),
                                "inversesqrt" => 1. / x.sqrt(),
                                _ => unreachable!(),
                            }
                        }
                    }
                }
            }
            if matches!(*ty, INT | INT_VEC2 | INT_VEC3 | INT_VEC4) {
                for x in &mut d[..n] {
                    *x = x.trunc()
                }
            }
            if matches!(*ty, BOOL | BOOL_VEC2 | BOOL_VEC3 | BOOL_VEC4) {
                for x in &mut d[..n] {
                    *x = f32::from(*x != 0.)
                }
            }
            regs.push(d)
        }
        (regs[self.output][..4].try_into().unwrap(), work)
    }
    pub fn point_size(&self, regs: &[Data]) -> f32 {
        self.point_size.map_or(1., |i| regs[i][0])
    }
    // The fixed wgpu fragment stage can interpolate a single intact vec4.
    #[cfg(feature = "experimental-webgl")]
    pub(super) fn direct_varying(&self) -> Option<usize> {
        if self
            .discard
            .is_some_and(|i| !matches!(self.code[i].1, Op::Constant(0.)))
        {
            return None;
        }
        match self.code[self.output].1 {
            Op::Varying(offset) if offset % 4 == 0 => Some(offset / 4),
            _ => None,
        }
    }
    pub fn discarded(&self, regs: &[Data]) -> bool {
        self.discard.is_some_and(|i| regs[i][0] != 0.)
    }
    pub fn outputs(&self, regs: &[Data]) -> Varyings {
        let mut out = [[0.; 4]; 8];
        for (v, &offset) in self.varyings.iter().zip(&self.varying_offsets) {
            let columns = matrix(v.ty).max(1);
            let size = width(v.ty) / columns;
            for j in 0..columns {
                out[offset / 4 + j][offset % 4..offset % 4 + size]
                    .copy_from_slice(&regs[v.slot][j * size..(j + 1) * size]);
            }
        }
        out
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    In,
    Out,
    InOut,
}
#[derive(Clone)]
struct Parameter<'a> {
    name: &'a str,
    ty: i32,
    len: usize,
    direction: Direction,
    constant: bool,
}
type Signature<'a> = (&'a str, Vec<(i32, usize)>);
#[derive(Clone)]
struct Function<'a> {
    ty: i32,
    params: Vec<Parameter<'a>>,
    declared_at: usize,
    body: Option<&'a str>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpressionContext {
    Normal,
    GlobalInitializer,
    Constant,
}
#[derive(Clone, Copy)]
struct Field<'a> {
    name: &'a str,
    ty: i32,
    precision: Option<Precision>,
    len: usize,
}
struct Record<'a> {
    name: &'a str,
    fields: Vec<Field<'a>>,
    depth: usize,
    assignable: bool,
}

enum Access {
    Field(usize),
    Element(Reg),
    Lanes(Vec<usize>),
}
struct Destination<'a> {
    name: &'a str,
    path: Vec<(Reg, Access)>,
}
struct Parser<'a> {
    checked: HashSet<usize>,
    readonly: HashSet<&'a str>,
    declared: HashMap<&'a str, usize>,
    functions: HashMap<Signature<'a>, Function<'a>>,
    // A hidden global still participates in branch merges and loop updates.
    aliases: HashMap<&'a str, &'a str>,
    globals: HashSet<&'a str>,
    context: ExpressionContext,
    guards: Vec<(Reg, bool)>,
    constants: HashSet<&'a str>,
    literals: HashMap<(i32, u32), Reg>,
    // Negative type ids refer to records. Members are registers, so
    // accessing a field adds no work to the per-fragment interpreter.
    types: HashMap<&'a str, i32>,
    defaults: HashMap<i32, Precision>,
    scope: HashSet<&'a str>,
    frag_output: Option<&'a str>,
    global_records: usize,
    records: Vec<Record<'a>>,
    steps: usize,
    call_depth: usize,
    vertex: bool,
    src: &'a str,
    vars: HashMap<&'a str, Reg>,
    shader: Shader,
}
fn identifier(s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > 256
        || s.contains("__")
        || s.starts_with("gl_")
        || s.as_bytes()[0].is_ascii_digit()
        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || kind(s).is_ok()
        || matches!(
            s,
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
                | "void"
                | "true"
                | "false"
                | "lowp"
                | "mediump"
                | "highp"
                | "precision"
                | "invariant"
                | "discard"
                | "return"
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
    {
        return Err("Invalid or reserved identifier");
    }
    Ok(())
}

impl<'a> Parser<'a> {
    fn precision(&self, ty: i32, explicit: Option<Precision>) -> Result<Option<Precision>> {
        if (component(ty) == BOOL || ty < 0) && explicit.is_some() {
            return Err("Invalid precision qualifier");
        }
        Ok(explicit.or_else(|| self.defaults.get(&component(ty)).copied()))
    }
    fn array_len(&mut self) -> Result<usize> {
        if !self.eat("[")? {
            return Ok(0);
        }
        let n = self.constant_scalar(INT)?;
        if !(1.0..=128.0).contains(&n) {
            return Err("Invalid array length");
        }
        self.expect("]")?;
        Ok(n as usize)
    }
    fn record(&self, ty: i32) -> &Record<'a> {
        &self.records[(-ty - 1) as usize]
    }
    fn assignable(&self, ty: i32) -> bool {
        if ty < 0 {
            self.record(ty).assignable
        } else {
            !matches!(ty, SAMPLER_2D | SAMPLER_CUBE)
        }
    }
    fn structure(&mut self, name: &'a str, local: bool) -> Result<i32> {
        if !name.is_empty() {
            identifier(name)?;
            if local {
                if !self.scope.insert(name) {
                    return Err("Duplicate structure definition");
                }
            } else if self.types.contains_key(name)
                || self.vars.contains_key(name)
                || self.functions.keys().any(|(n, _)| *n == name)
            {
                return Err("Duplicate structure definition");
            }
        }
        self.expect("{")?;
        let mut fields = Vec::<Field>::new();
        let mut depth = 1;
        let mut assignable = true;
        while !self.eat("}")? {
            let mut word = self.next()?;
            let explicit = Precision::parse(word);
            if explicit.is_some() {
                word = self.next()?;
            }
            let ty = self.resolve(word)?;
            let precision = self.precision(ty, explicit)?;
            if ty < 0 {
                depth = depth.max(self.record(ty).depth + 1);
            }
            loop {
                let field = self.next()?;
                identifier(field)?;
                if fields.len() >= 128 || fields.iter().any(|f| f.name == field) {
                    return Err("Invalid structure member");
                }
                let len = self.array_len()?;
                assignable &= len == 0 && self.assignable(ty);
                fields.push(Field {
                    name: field,
                    ty,
                    precision,
                    len,
                });
                if !self.eat(",")? {
                    break;
                }
            }
            self.expect(";")?;
        }
        if fields.is_empty() || depth > 4 || self.records.len() >= 1024 {
            return Err("Invalid structure definition or nesting limit exceeded");
        }
        self.records.push(Record {
            name,
            fields,
            depth,
            assignable,
        });
        let ty = -(self.records.len() as i32);
        if !name.is_empty() {
            self.types.insert(name, ty);
        }
        Ok(ty)
    }
    fn resolve(&self, name: &str) -> Result<i32> {
        self.types.get(name).copied().map_or_else(|| kind(name), Ok)
    }
    fn member(&self, reg: Reg, name: &str) -> Result<(usize, Reg)> {
        let Op::Record(values) = &self.shader.code[reg.i].1 else {
            return Err("Expected structure");
        };
        let i = self
            .record(reg.ty)
            .fields
            .iter()
            .position(|f| f.name == name)
            .ok_or("Unknown structure member")?;
        Ok((i, *values.get(i).ok_or("Missing structure field")?))
    }
    fn signature(&self, ty: i32, path: &str, len: usize, out: &mut Vec<(String, String, usize)>) {
        let record = self.record(ty);
        out.push((path.to_owned(), record.name.to_owned(), len));
        for f in &record.fields {
            let child = format!("{path}.{}", f.name);
            if f.ty < 0 {
                self.signature(f.ty, &child, f.len, out);
            } else {
                out.push((child, String::new(), f.len));
            }
        }
    }
    fn array(&mut self, ty: i32, len: usize, name: Option<&str>) -> Result<Reg> {
        let mut values = Vec::with_capacity(len);
        if let Some(name) = name {
            for element in 0..len {
                let slot = self.shader.uniforms.len();
                values.push(self.initialize(ty, Some(format!("{name}[{element}]")))?);
                if ty >= 0 {
                    let leaf = &mut self.shader.uniforms[slot];
                    leaf.element = element;
                    leaf.count = len;
                    leaf.array = true;
                }
            }
        } else {
            // Registers are immutable, so zero elements can share storage.
            values.resize(len, self.initialize(ty, None)?);
        }
        self.emit(ty, Op::LocalArray(values))
    }
    fn initialize(&mut self, ty: i32, uniform: Option<String>) -> Result<Reg> {
        if ty < 0 {
            let mut values = vec![];
            for field in self.record(ty).fields.clone() {
                let name = uniform.as_ref().map(|n| format!("{n}.{}", field.name));
                let slot = self.shader.uniforms.len();
                let value = if field.len > 0 {
                    self.array(field.ty, field.len, name.as_deref())?
                } else {
                    self.initialize(field.ty, name)?
                };
                if field.ty >= 0 {
                    for u in &mut self.shader.uniforms[slot..] {
                        u.precision = field.precision;
                    }
                }
                values.push(value);
            }
            self.emit(ty, Op::Record(values))
        } else if let Some(name) = uniform {
            if self.shader.uniforms.len() >= 512 {
                return Err("Uniform limit exceeded");
            }
            let r = self.emit(ty, Op::Uniform(0))?;
            self.shader.uniforms.push(Variable {
                precision: self.precision(ty, None)?,
                name,
                ty,
                slot: r.i,
                count: 1,
                element: 0,
                array: false,
            });
            Ok(r)
        } else {
            self.emit(ty, Op::Constant(0.))
        }
    }

    fn next(&mut self) -> Result<&'a str> {
        loop {
            let s = self.src.trim_start();
            if let Some(rest) = s.strip_prefix("//") {
                self.src = rest.split_once('\n').map_or("", |x| x.1)
            } else if let Some(rest) = s.strip_prefix("/*") {
                self.src = rest.split_once("*/").ok_or("Unclosed comment")?.1
            } else {
                let mut n = 0;
                if s.starts_with("0x") || s.starts_with("0X") {
                    n = 2 + s[2..].bytes().take_while(u8::is_ascii_hexdigit).count();
                } else if s.starts_with(|c: char| {
                    c.is_ascii_digit()
                        || c == '.' && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                }) {
                    for (i, b) in s.bytes().enumerate() {
                        if !(b.is_ascii_digit()
                            || matches!(b, b'.' | b'e' | b'E')
                            || matches!(b, b'+' | b'-')
                                && matches!(s.as_bytes()[i - 1], b'e' | b'E'))
                        {
                            break;
                        }
                        n += 1
                    }
                } else {
                    n = s
                        .bytes()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                        .count()
                }
                if matches!(
                    s.get(..2),
                    Some(
                        "==" | "!=" | ">=" | "<=" | "&&" | "^^" | "||" | "+=" | "-=" | "*=" | "/="
                    )
                ) {
                    n = 2
                }
                n = n.max(usize::from(!s.is_empty()));
                self.src = &s[n..];
                let token = &s[..n];
                if token.starts_with("webgl_") || token.starts_with("_webgl_") {
                    return Err("Reserved WebGL identifier");
                }
                return Ok(token);
            }
        }
    }
    // Keep a suffix of the original source so calls can check whether
    // a declaration was visible, even when lowering a body out of order.
    fn body(&mut self) -> Result<&'a str> {
        self.expect("{")?;
        let body = self.src;
        let mut braces = 1;
        while braces != 0 {
            match self.next()? {
                "{" => braces += 1,
                "}" => braces -= 1,
                "" => return Err("Unclosed function"),
                _ => (),
            }
        }
        Ok(body)
    }
    fn eat(&mut self, s: &str) -> Result<bool> {
        let old = self.src;
        if self.next()? == s {
            Ok(true)
        } else {
            self.src = old;
            Ok(false)
        }
    }
    fn expect(&mut self, s: &str) -> Result<()> {
        if self.eat(s)? {
            Ok(())
        } else {
            Err("Unexpected GLSL token")
        }
    }
    fn scalar(&self, r: Reg) -> Option<f32> {
        match self.shader.code[r.i].1 {
            Op::Constant(value) if matches!(r.ty, INT | FLOAT | BOOL) => Some(value),
            _ => None,
        }
    }

    // Every register represents an immutable value. Reading a component
    // written by a scalar assignment can use the source register directly.
    fn lane(&self, mut vector: Reg, lane: usize, ty: i32) -> Option<Reg> {
        loop {
            match &self.shader.code[vector.i].1 {
                Op::Replace(prev, value, indices) => {
                    if indices.contains(&lane) {
                        return (value.ty == ty).then_some(*value);
                    }
                    vector = *prev;
                }
                Op::Construct(args)
                    if args.len() == 1 && args[0].ty == ty && matrix(vector.ty) == 0 =>
                {
                    return Some(args[0])
                }
                _ => return None,
            }
        }
    }

    fn emit(&mut self, ty: i32, mut op: Op) -> Result<Reg> {
        // Eliminate guards on paths that cannot yet have returned. This
        // also exposes the last write to each lane in an unrolled loop.
        match &op {
            Op::Select(cond, yes, no) => {
                if let Some(value) = self.scalar(*cond) {
                    return Ok(if value != 0. { *yes } else { *no });
                }
            }
            Op::Index(vector, index) if width(ty) == 1 => {
                if let Some(i) = self.scalar(*index) {
                    if let Some(value) = self.lane(*vector, i as usize, ty) {
                        return Ok(value);
                    }
                }
            }
            Op::Swizzle(vector, indices) if indices.len() == 1 => {
                if let Some(value) = self.lane(*vector, indices[0], ty) {
                    return Ok(value);
                }
            }
            Op::Construct(args) if width(ty) == 1 && args.len() == 1 => {
                if let Some(value) = self.scalar(args[0]) {
                    op = Op::Constant(match ty {
                        BOOL => f32::from(value != 0.),
                        INT => value.trunc(),
                        _ => value,
                    });
                }
            }
            Op::Call(name, args) if matches!(name.as_str(), "min" | "max") && width(ty) == 1 => {
                if let (Some(a), Some(b)) = (self.scalar(args[0]), self.scalar(args[1])) {
                    op = Op::Constant(if name == "min" { a.min(b) } else { a.max(b) });
                }
            }
            Op::Binary(operator, a, b) => {
                if let (Some(x), Some(y)) = (self.scalar(*a), self.scalar(*b)) {
                    let value = match operator {
                        '+' => x + y,
                        '-' => x - y,
                        '*' => x * y,
                        '/' => x / y,
                        _ => unreachable!(),
                    };
                    if value.is_finite() {
                        op = Op::Constant(if ty == INT { value.trunc() } else { value });
                    }
                }
            }
            _ => (),
        }
        // Loop unrolling can produce many copies of the same literal. Keep
        // signed zero distinct and preserve the declared type of each value.
        if let Op::Constant(value) = op {
            let key = (ty, value.to_bits());
            if let Some(&reg) = self.literals.get(&key) {
                return Ok(reg);
            }
            self.literals.insert(
                key,
                Reg {
                    i: self.shader.code.len(),
                    ty,
                },
            );
        }
        let i = self.shader.code.len();
        if i >= 2048 {
            return Err("Shader instruction limit exceeded");
        }
        self.shader.code.push((ty, op));
        Ok(Reg { i, ty })
    }
    fn name(&mut self) -> Result<&'a str> {
        let s = self.next()?;
        identifier(s)?;
        if self.vars.contains_key(s)
            || self.types.contains_key(s)
            || self.functions.keys().any(|(name, _)| *name == s)
        {
            return Err("Duplicate identifier");
        }
        self.declared.insert(s, self.src.len());
        Ok(s)
    }
    fn select(&mut self, cond: Reg, a: Reg, b: Reg) -> Result<Reg> {
        if a.i == b.i {
            return Ok(a);
        }
        if let (Op::LocalArray(yes), Op::LocalArray(no)) | (Op::Record(yes), Op::Record(no)) =
            (&self.shader.code[a.i].1, &self.shader.code[b.i].1)
        {
            if a.ty != b.ty || yes.len() != no.len() {
                return Err("Aggregate shape mismatch");
            }
            let pairs: Vec<_> = yes.iter().copied().zip(no.iter().copied()).collect();
            let values = pairs
                .into_iter()
                .map(|(v, w)| {
                    if v.i == w.i {
                        Ok(v)
                    } else {
                        self.select(cond, v, w)
                    }
                })
                .collect::<Result<_>>()?;
            return self.emit(
                a.ty,
                if matches!(self.shader.code[a.i].1, Op::Record(_)) {
                    Op::Record(values)
                } else {
                    Op::LocalArray(values)
                },
            );
        }
        self.emit(a.ty, Op::Select(cond, a, b))
    }
    fn compare(&mut self, op: &str, a: Reg, b: Reg) -> Result<Reg> {
        if !self.assignable(a.ty) {
            return Err("Cannot compare an aggregate containing a sampler or array");
        }
        if a.ty >= 0 {
            return self.emit(BOOL, Op::Compare(op.into(), a, b));
        }
        let (Op::Record(left), Op::Record(right)) =
            (&self.shader.code[a.i].1, &self.shader.code[b.i].1)
        else {
            return Err("Invalid structure comparison");
        };
        let fields = left
            .iter()
            .copied()
            .zip(right.iter().copied())
            .collect::<Vec<_>>();
        let mut result = None;
        for (x, y) in fields {
            let field = self.compare(op, x, y)?;
            result = Some(if let Some(previous) = result {
                let combine = if op == "==" { "&&" } else { "||" };
                self.emit(BOOL, Op::Compare(combine.into(), previous, field))?
            } else {
                field
            });
        }
        result.ok_or("Empty structure")
    }
    fn compound(&mut self, assign: &str, prev: Reg, r: Reg) -> Result<Reg> {
        let op = match assign {
            "+=" => '+',
            "-=" => '-',
            "*=" => '*',
            "/=" => '/',
            _ => return Err("Expected assignment"),
        };
        if arithmetic(op, prev.ty, r.ty)? != prev.ty {
            return Err("Invalid compound assignment");
        }
        self.emit(prev.ty, Op::Binary(op, prev, r))
    }
    fn hide_global(&mut self, name: &str) {
        if let Some(&alias) = self.aliases.get(name) {
            let current = self.vars[name];
            self.vars.entry(alias).or_insert(current);
        }
    }
    fn visible(&self, name: &str) -> Result<()> {
        if !self.globals.is_empty()
            && self
                .declared
                .get(name)
                .is_some_and(|&at| self.src.len() > at)
            && !self.scope.contains(name)
            && !self
                .aliases
                .get(name)
                .is_some_and(|key| self.vars.contains_key(key))
        {
            return Err("Identifier used before declaration");
        }
        Ok(())
    }
    fn writable(&self, name: &str) -> Result<()> {
        self.visible(name)?;
        if self.readonly.contains(name) {
            return Err("Read-only function parameter");
        }
        if self.constants.contains(name)
            || matches!(
                name,
                "gl_DepthRange" | "gl_FragCoord" | "gl_FrontFacing" | "gl_PointCoord"
            )
            || name.starts_with("gl_Max")
            || self
                .shader
                .attributes
                .iter()
                .chain(&self.shader.uniforms)
                .any(|v| {
                    v.name == name
                        || v.name
                            .strip_prefix(name)
                            .is_some_and(|s| s.starts_with('.') || s.starts_with('['))
                })
            || (!self.vertex && self.shader.varyings.iter().any(|v| v.base() == name))
        {
            return Err("Read-only argument");
        }
        Ok(())
    }
    fn invoke(
        &mut self,
        mut f: Function<'a>,
        args: &[Reg],
        targets: Vec<Option<Destination<'a>>>,
    ) -> Result<Reg> {
        let src = self.src;
        if src.len() > f.declared_at {
            return Err("Function called before declaration");
        }
        // Collapse parameterless forwarding functions without growing the
        // native stack. Charge each call to the same shader work budget.
        while f.ty != 0 && f.params.is_empty() {
            self.src = f.body.ok_or("Missing function definition")?;
            self.checked.insert(self.src.len());
            if !self.eat("return")? {
                break;
            }
            let target = self.next()?;
            if !self.eat("(")? || !self.eat(")")? || !self.eat(";")? || !self.eat("}")? {
                break;
            }
            let Some(next) = self.functions.get(&(target, vec![])) else {
                break;
            };
            if next.ty != f.ty || self.src.len() > next.declared_at {
                break;
            }
            self.steps += 1;
            if self.steps > 8192 {
                return Err("Shader call limit exceeded");
            }
            f = next.clone();
        }
        self.src = src;
        if self.call_depth >= 4 {
            return Err("Function nesting limit exceeded");
        }
        self.src = f.body.ok_or("Missing function definition")?;
        self.checked.insert(self.src.len());
        self.call_depth += 1;
        // Registers are immutable. Share input values until a write creates
        // a new register, then copy back only global and output bindings.
        let caller_scope = std::mem::take(&mut self.scope);
        let readonly = std::mem::take(&mut self.readonly);
        let caller_types = self.types.clone();
        let defaults = self.defaults.clone();
        self.types
            .retain(|_, index| index.unsigned_abs() as usize <= self.global_records);
        let mut caller = self.vars.clone();
        let constants = self.constants.clone();
        self.constants.retain(|name| self.globals.contains(name));
        self.vars.retain(|name, _| self.globals.contains(name));
        for &key in &self.globals {
            if let Some(value) = caller.get(self.aliases[key]) {
                self.vars.insert(key, *value);
            }
        }
        for (param, &arg) in f.params.iter().zip(args) {
            if param.name.is_empty() {
                continue;
            }
            let value = if param.direction == Direction::Out {
                let zero = self.initialize(param.ty, None)?;
                if param.len == 0 {
                    zero
                } else {
                    self.emit(param.ty, Op::LocalArray(vec![zero; param.len]))?
                }
            } else {
                arg
            };
            self.hide_global(param.name);
            self.scope.insert(param.name);
            self.vars.insert(param.name, value);
            // A const parameter is immutable but is not a constant expression.
            self.constants.remove(param.name);
            if param.constant {
                self.readonly.insert(param.name);
            }
        }
        if f.ty != 0 {
            let result = self.initialize(f.ty, None)?;
            self.vars.insert("$result", result);
        }
        let active = self.emit(BOOL, Op::Constant(0.))?;
        self.vars.insert("$returned", active);
        while !self.eat("}")? {
            // A path which returned early cannot write output parameters
            // or globals in subsequent statements.
            let returned = self.vars["$returned"];
            let saved = (returned.i != active.i).then(|| self.vars.clone());
            statement(self, self.vertex, 0)?;
            if let Some(saved) = saved {
                for (name, old) in saved {
                    let now = self.vars[name];
                    let selected = self.select(returned, old, now)?;
                    self.vars.insert(name, selected);
                }
            }
        }
        if f.ty != 0 && self.vars["$returned"].i == active.i {
            return Err("Missing function return value");
        }
        let result = self
            .vars
            .get("$result")
            .copied()
            .unwrap_or(Reg { ty: 0, i: active.i });
        for &name in &self.globals {
            let alias = self.aliases[name];
            let value = self.vars.get(alias).copied().unwrap_or(self.vars[name]);
            caller.insert(
                if caller.contains_key(alias) {
                    alias
                } else {
                    name
                },
                value,
            );
        }
        let mut outputs = vec![];
        for (param, target) in f.params.iter().zip(targets) {
            if param.direction != Direction::In && !param.name.is_empty() {
                outputs.push((
                    target.ok_or("Missing output target")?,
                    self.vars[param.name],
                ));
            }
        }
        self.scope = caller_scope;
        self.readonly = readonly;
        self.types = caller_types;
        self.defaults = defaults;
        self.vars = caller;
        self.constants = constants;
        self.src = src;
        self.call_depth -= 1;
        for (dst, value) in outputs {
            self.store(dst, value)?;
        }
        Ok(result)
    }
    fn postfix(&mut self) -> Option<&'static str> {
        let src = self.src.trim_start();
        for (token, sign) in [("++", "+"), ("--", "-")] {
            if let Some(rest) = src.strip_prefix(token) {
                self.src = rest;
                return Some(sign);
            }
        }
        None
    }
    // Look ahead without evaluating subscript expressions twice. An
    // assignment is right-associative and has the lowest expression
    // precedence. Prefix and postfix operations also work on subobjects.
    fn has_write(&mut self, prec: u8) -> Result<bool> {
        if self.postfix().is_some() {
            return Ok(true);
        }
        let mut parens = 0;
        while self.eat("(")? {
            parens += 1;
        }
        let name = self.next()?;
        if !self.vars.contains_key(name) && name != "gl_FragData" {
            return Ok(false);
        }
        loop {
            if self.eat(".")? {
                self.next()?;
            } else if self.eat("[")? {
                let mut depth = 1;
                while depth > 0 {
                    match self.next()? {
                        "[" => depth += 1,
                        "]" => depth -= 1,
                        "" | ";" => return Ok(false),
                        _ => (),
                    }
                }
            } else if parens > 0 && self.eat(")")? {
                parens -= 1;
            } else {
                break;
            }
        }
        Ok(parens == 0
            && (self.postfix().is_some()
                || prec == 0 && matches!(self.next()?, "=" | "+=" | "-=" | "*=" | "/=")))
    }

    fn destination(&mut self, depth: u8) -> Result<(Destination<'a>, Reg)> {
        let mut parens = 0;
        while self.eat("(")? {
            parens += 1;
        }
        let mut name = self.next()?;
        if !self.vertex && matches!(name, "gl_FragColor" | "gl_FragData") {
            if self
                .frag_output
                .replace(name)
                .is_some_and(|prev| prev != name)
            {
                return Err("Cannot write both gl_FragColor and gl_FragData");
            }
            if name == "gl_FragData" {
                self.expect("[")?;
                if self.constant_scalar(INT)? != 0. {
                    return Err("Invalid fragment output index");
                }
                self.expect("]")?;
                name = "gl_FragColor";
            }
        }
        self.writable(name)?;
        let mut current = *self.vars.get(name).ok_or("Unknown assignment target")?;
        let mut path = Vec::new();
        loop {
            if parens > 0 && self.eat(")")? {
                parens -= 1;
                continue;
            }
            let step = if self.eat("[")? {
                let index = self.array_index(depth + 1)?;
                self.expect("]")?;
                if matches!(self.shader.code[current.i].1, Op::LocalArray(_)) {
                    Access::Element(index)
                } else {
                    let n = matrix(current.ty).max(1);
                    let k = self
                        .scalar(index)
                        .ok_or("Expected constant component index")?
                        as usize;
                    if width(current.ty) == 1 || k >= width(current.ty) / n {
                        return Err("Invalid component index");
                    }
                    Access::Lanes((n * k..n * (k + 1)).collect())
                }
            } else if self.eat(".")? {
                let field = self.next()?;
                if current.ty < 0 {
                    Access::Field(self.member(current, field)?.0)
                } else {
                    Access::Lanes(swizzle_fields(field, current.ty)?)
                }
            } else {
                break;
            };
            if path.len() >= 32 {
                return Err("Assignment nesting limit exceeded");
            }
            let next = self.access(current, &step)?;
            path.push((current, step));
            current = next;
        }
        if parens != 0
            || matches!(self.shader.code[current.i].1, Op::LocalArray(_))
            || !self.assignable(current.ty)
        {
            return Err("Invalid assignment target");
        }
        Ok((Destination { name, path }, current))
    }
    fn access(&mut self, base: Reg, step: &Access) -> Result<Reg> {
        match step {
            Access::Field(i) => {
                let Op::Record(fields) = &self.shader.code[base.i].1 else {
                    return Err("Expected structure");
                };
                fields.get(*i).copied().ok_or("Invalid structure field")
            }
            Access::Element(index) => {
                let Op::LocalArray(values) = &self.shader.code[base.i].1 else {
                    return Err("Expected array");
                };
                self.array_element(base.ty, values.clone(), *index)
            }
            Access::Lanes(indices) => self.emit(
                components(base.ty, indices.len()),
                Op::Swizzle(base, indices.clone()),
            ),
        }
    }
    fn store(&mut self, mut dst: Destination<'a>, mut value: Reg) -> Result<()> {
        // Refresh parents after a nested assignment or a function call
        // changed another component of the same object.
        let root = self.vars[dst.name];
        let mut current = root;
        for (prior, step) in &mut dst.path {
            if prior.i == current.i {
                break;
            }
            *prior = current;
            current = self.access(current, step)?;
        }
        for (parent, step) in dst.path.into_iter().rev() {
            value = match step {
                Access::Lanes(indices) => {
                    self.emit(parent.ty, Op::Replace(parent, value, indices))?
                }
                Access::Element(index) => self.write_element(parent, index, value)?,
                Access::Field(i) => {
                    let Op::Record(mut values) = self.shader.code[parent.i].1.clone() else {
                        return Err("Expected structure");
                    };
                    values[i] = value;
                    self.emit(parent.ty, Op::Record(values))?
                }
            }
        }
        if matches!(dst.name, "gl_Position" | "gl_FragColor" | "gl_PointSize")
            || self.shader.varyings.iter().any(|v| v.base() == dst.name)
        {
            value = self.select(self.vars["$returned"], root, value)?;
        }
        self.vars.insert(dst.name, value);
        Ok(())
    }
    fn write_expr(&mut self, depth: u8) -> Result<(Reg, bool)> {
        if self.context != ExpressionContext::Normal {
            return Err("Assignment in restricted initializer");
        }
        let prefix = self.postfix();
        let (dst, prior) = self.destination(depth)?;
        let increment = prefix.or_else(|| self.postfix());
        let value = if let Some(sign) = increment {
            let one = self.emit(component(prior.ty), Op::Constant(1.))?;
            self.compound(if sign == "+" { "+=" } else { "-=" }, prior, one)?
        } else {
            let op = self.next()?;
            let rhs = self.expr(0, depth + 1)?;
            if op == "=" {
                if prior.ty != rhs.ty {
                    return Err("Assignment type mismatch");
                }
                rhs
            } else {
                self.compound(op, prior, rhs)?
            }
        };
        self.store(dst, value)?;
        Ok((
            if increment.is_some() && prefix.is_none() {
                prior
            } else {
                value
            },
            increment.is_none(),
        ))
    }
    fn initializer(&mut self, context: ExpressionContext) -> Result<Reg> {
        let previous = std::mem::replace(&mut self.context, context);
        let value = self.expr(0, 0);
        self.context = previous;
        value
    }

    fn constant_scalar(&mut self, ty: i32) -> Result<f32> {
        // An unmodified local can have a literal register without being
        // a constant expression in GLSL.
        let value = self.initializer(ExpressionContext::Constant)?;
        if value.ty != ty {
            return Err("Wrong constant expression type");
        }
        self.scalar(value).ok_or("Expected constant expression")
    }
    // Commas in argument lists and variable declarations are separators.
    // Only consume sequences in grammar positions expecting a full expression.
    fn sequence(&mut self, depth: u8) -> Result<Reg> {
        let mut value = self.expr(0, depth)?;
        while self.eat(",")? {
            value = self.expr(0, depth)?;
        }
        Ok(value)
    }
    // Instructions operate on immutable registers. A short-circuited
    // operand must leave globals, output arguments and local writes untouched.
    fn merge_expression(
        &mut self,
        cond: Reg,
        other: HashMap<&'a str, Reg>,
        other_if_true: bool,
    ) -> Result<()> {
        for (name, saved) in other {
            let current = self.vars[name];
            if current.i != saved.i {
                let (yes, no) = if other_if_true {
                    (saved, current)
                } else {
                    (current, saved)
                };
                let value = self.select(cond, yes, no)?;
                self.vars.insert(name, value);
            }
        }
        Ok(())
    }

    // WebGL 1 fragment array indices are constant-index-expressions.
    // Check identifiers before folding so ordinary variables initialized
    // from literals do not become legal indices. Loop indices are admitted.
    fn array_index(&mut self, depth: u8) -> Result<Reg> {
        let context = self.context;
        if !self.vertex {
            self.context = ExpressionContext::Constant;
        }
        let index = self.expr(0, depth)?;
        self.context = context;
        if index.ty != INT || self.scalar(index).is_some_and(|v| v < 0.) {
            return Err("Invalid array index");
        }
        Ok(index)
    }
    fn write_element(&mut self, array: Reg, index: Reg, value: Reg) -> Result<Reg> {
        let Op::LocalArray(values) = &self.shader.code[array.i].1 else {
            return Err("Expected array");
        };
        let mut values = values.clone();
        if value.ty != array.ty {
            return Err("Invalid array element type");
        }
        if let Op::Constant(i) = self.shader.code[index.i].1 {
            *values
                .get_mut(i as usize)
                .ok_or("Array index out of bounds")? = value;
        } else {
            for (i, slot) in values.iter_mut().enumerate() {
                let k = self.emit(INT, Op::Constant(i as f32))?;
                let cond = self.emit(BOOL, Op::Compare("==".into(), index, k))?;
                *slot = self.select(cond, value, *slot)?;
            }
        }
        self.emit(array.ty, Op::LocalArray(values))
    }
    fn array_element(&mut self, ty: i32, values: Vec<Reg>, index: Reg) -> Result<Reg> {
        if index.ty != INT {
            return Err("Array index must be an integer");
        }
        if let Op::Constant(i) = self.shader.code[index.i].1 {
            return values
                .get(i as usize)
                .copied()
                .ok_or("Array index out of bounds");
        }
        if ty >= 0 {
            return self.emit(ty, Op::LocalElement(values, index));
        }
        let mut value = values[0];
        for (i, &r) in values.iter().enumerate().skip(1) {
            let k = self.emit(INT, Op::Constant(i as f32))?;
            let selected = self.compare("==", index, k)?;
            value = self.select(selected, r, value)?;
        }
        Ok(value)
    }
    fn expr(&mut self, prec: u8, depth: u8) -> Result<Reg> {
        if depth > 32 {
            return Err("Expression nesting limit exceeded");
        }
        self.steps += 1;
        if self.steps > 8192 {
            return Err("Shader expression limit exceeded");
        }
        let start = self.src;
        let writes = self.has_write(prec)?;
        self.src = start;
        let t = if writes { "" } else { self.next()? };
        let mut a = if writes {
            let (result, assigned) = self.write_expr(depth)?;
            if assigned {
                return Ok(result);
            }
            result
        } else if t == "(" {
            let r = self.sequence(depth + 1)?;
            self.expect(")")?;
            r
        } else if matches!(t, "true" | "false") {
            self.emit(BOOL, Op::Constant(f32::from(t == "true")))?
        } else if t == "!" {
            let a = self.expr(8, depth + 1)?;
            if a.ty != BOOL {
                return Err("Expected boolean");
            }
            let b = self.emit(BOOL, Op::Constant(0.))?;
            self.emit(BOOL, Op::Compare("==".into(), a, b))?
        } else if matches!(t, "-" | "+") {
            let v = self.expr(8, depth + 1)?;
            if !matches!(component(v.ty), INT | FLOAT) {
                return Err("Invalid unary arithmetic operand");
            }
            if t == "+" {
                v
            } else {
                let zero = self.emit(component(v.ty), Op::Constant(0.))?;
                self.emit(v.ty, Op::Binary('-', zero, v))?
            }
        } else if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            let n = u32::from_str_radix(hex, 16).map_err(|_| "Invalid hexadecimal literal")?;
            self.emit(INT, Op::Constant(n as i32 as f32))?
        } else if t.starts_with('0') && t.len() > 1 && t.bytes().all(|b| b.is_ascii_digit()) {
            let value = u32::from_str_radix(t, 8).map_err(|_| "Invalid octal literal")?;
            self.emit(INT, Op::Constant(value as i32 as f32))?
        } else if t.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            // A well-formed exponent may overflow f32. Keep the rounded
            // value without rejecting subsequent expressions in this shader.
            let x = t.parse::<f32>().map_err(|_| "Invalid number")?;
            if !x.is_finite() && !t.contains(['.', 'e', 'E']) {
                return Err("Invalid integer");
            }
            self.emit(
                if t.bytes().all(|b| b.is_ascii_digit()) {
                    INT
                } else {
                    FLOAT
                },
                Op::Constant(x),
            )?
        } else if self.eat("(")? {
            let mut args = vec![];
            let mut targets = vec![];
            let mut types = vec![];
            if !self.eat(")")? {
                loop {
                    let start = self.src;
                    let name = self.next()?;
                    let suffix = self.src;
                    let bare = matches!(self.next()?, "," | ")") && self.vars.contains_key(name);
                    self.src = start;
                    let mut len = 0;
                    if bare {
                        let reg = self.vars[name];
                        if let Op::LocalArray(values) = &self.shader.code[reg.i].1 {
                            len = values.len();
                        }
                    }
                    // Capture writable paths during argument evaluation so
                    // dynamic subscripts with side effects run exactly once.
                    let output = self
                        .functions
                        .iter()
                        .filter(|((n, _), _)| *n == t)
                        .filter_map(|(_, f)| f.params.get(args.len()))
                        .map(|param| param.direction != Direction::In)
                        .reduce(|a, b| a && b)
                        .unwrap_or(false);
                    let mut target = bare.then(|| Destination { name, path: vec![] });
                    let arg = if output && !bare {
                        let (dst, reg) = self.destination(depth + 1)?;
                        target = Some(dst);
                        reg
                    } else if len != 0 {
                        self.src = suffix;
                        self.vars[name]
                    } else {
                        self.expr(0, depth + 1)?
                    };
                    types.push((arg.ty, len));
                    args.push(arg);
                    targets.push(target);
                    if !self.eat(",")? {
                        break;
                    }
                }
                self.expect(")")?;
            }
            let signature = (t, types);
            if let Some(f) = self.functions.get(&signature).cloned() {
                if self.context != ExpressionContext::Normal {
                    return Err("User function in restricted initializer");
                }
                if f.ty == 0 && (depth != 0 || !self.src.trim_start().starts_with(';')) {
                    return Err("Void function used as a value");
                }
                for (param, target) in f.params.iter().zip(&targets) {
                    if param.direction != Direction::In {
                        self.writable(
                            target
                                .as_ref()
                                .ok_or("Output argument must be writable")?
                                .name,
                        )?;
                    }
                }
                self.invoke(f, &args, targets)?
            } else if signature.1.iter().any(|&(_, len)| len != 0) {
                return Err("No matching array parameter");
            } else if let Some(&ty) = self.types.get(t) {
                self.visible(t)?;
                if !self
                    .record(ty)
                    .fields
                    .iter()
                    .map(|f| (f.ty, f.len))
                    .eq(signature.1.iter().copied())
                {
                    return Err("Structure constructor argument mismatch");
                }
                self.emit(ty, Op::Record(args))?
            } else if args.iter().any(|r| r.ty < 0) {
                return Err("Invalid structure argument");
            } else if args.is_empty() {
                return Err("Missing argument");
            } else if let Ok(ty) = kind(t) {
                if matches!(ty, SAMPLER_2D | SAMPLER_CUBE)
                    || args
                        .iter()
                        .any(|r| matches!(r.ty, SAMPLER_2D | SAMPLER_CUBE))
                {
                    return Err("Invalid sampler constructor");
                }
                let count = args.iter().map(|r| width(r.ty)).sum::<usize>();
                let matrix_conversion = matrix(ty) > 0 && args.iter().any(|r| matrix(r.ty) > 0);
                if matrix_conversion && args.len() != 1 {
                    return Err("Matrix conversion takes one argument");
                }
                if !matrix_conversion
                    && count != 1
                    && (count < width(ty) || count - width(args.last().unwrap().ty) >= width(ty))
                {
                    return Err("Wrong number of constructor components");
                }
                self.emit(ty, Op::Construct(args))?
            } else {
                if self.context != ExpressionContext::Normal && t.starts_with("texture") {
                    return Err("Texture lookup in restricted initializer");
                }
                let ty = builtin(
                    t,
                    &args.iter().map(|v| v.ty).collect::<Vec<_>>(),
                    self.vertex,
                )?;
                self.emit(ty, Op::Call(t.into(), args))?
            }
        } else {
            if self.context == ExpressionContext::GlobalInitializer
                && ((t.starts_with("gl_") && !t.starts_with("gl_Max"))
                    || self
                        .shader
                        .attributes
                        .iter()
                        .chain(&self.shader.varyings)
                        .any(|v| v.name == t))
            {
                return Err("Shader input in global initializer");
            }
            if self.context == ExpressionContext::Constant
                && !self.constants.contains(t)
                && !t.starts_with("gl_Max")
            {
                return Err("Nonconstant identifier");
            }
            self.visible(t)?;
            let r = *self.vars.get(t).ok_or("Undeclared identifier")?;
            if self.shader.varyings.iter().any(|v| v.base() == t) {
                self.shader.varying_reads.insert(t.to_owned());
            }
            if let Op::LocalArray(values) = &self.shader.code[r.i].1 {
                let values = values.clone();
                self.expect("[")?;
                let index = self.array_index(depth + 1)?;
                self.expect("]")?;
                self.array_element(r.ty, values, index)?
            } else if let Some(len) = self
                .shader
                .uniforms
                .iter()
                .find(|v| v.slot == r.i && v.array)
                .map(|v| v.count)
            {
                self.expect("[")?;
                let index = self.array_index(depth + 1)?;
                self.expect("]")?;
                if self.scalar(index).is_some_and(|v| v as usize >= len) {
                    return Err("Uniform array index out of bounds");
                }
                self.emit(r.ty, Op::ArrayElement(r.i, len, index))?
            } else {
                r
            }
        };
        loop {
            if self.eat("[")? {
                let index = self.array_index(depth + 1)?;
                self.expect("]")?;
                if let Op::LocalArray(values) = &self.shader.code[a.i].1 {
                    a = self.array_element(a.ty, values.clone(), index)?;
                    continue;
                }
                if width(a.ty) == 1 || index.ty != INT {
                    return Err("Invalid index expression");
                }
                if let Op::Constant(i) = self.shader.code[index.i].1 {
                    if i as usize >= width(a.ty) / matrix(a.ty).max(1) {
                        return Err("Index out of bounds");
                    }
                }
                let ty = match matrix(a.ty) {
                    0 if (BOOL_VEC2..=BOOL_VEC4).contains(&a.ty) => BOOL,
                    0 if (INT_VEC2..=INT_VEC4).contains(&a.ty) => INT,
                    2 => FLOAT_VEC2,
                    3 => FLOAT_VEC3,
                    4 => FLOAT_VEC4,
                    _ => FLOAT,
                };
                a = self.emit(ty, Op::Index(a, index))?;
                continue;
            }
            if self.eat(".")? {
                let fields = self.next()?;
                if a.ty < 0 {
                    a = self.member(a, fields)?.1;
                    continue;
                }
                let set = ["xyzw", "rgba", "stpq"]
                    .into_iter()
                    .find(|s| fields.chars().all(|c| s.contains(c)))
                    .ok_or("Invalid swizzle")?;
                let indices: Vec<_> = fields.chars().map(|c| set.find(c).unwrap()).collect();
                if matrix(a.ty) != 0
                    || width(a.ty) == 1
                    || !(1..=4).contains(&indices.len())
                    || indices.iter().any(|i| *i >= width(a.ty))
                {
                    return Err("Swizzle out of range");
                }
                a = self.emit(components(a.ty, indices.len()), Op::Swizzle(a, indices))?;
                continue;
            }
            let old = self.src;
            let op = self.next()?;
            let p = match op {
                "?" => 1,
                "||" => 2,
                "^^" => 3,
                "&&" => 4,
                "==" | "!=" => 5,
                "<" | ">" | "<=" | ">=" => 6,
                "+" | "-" => 7,
                "*" | "/" => 8,
                _ => 0,
            };
            if p <= prec {
                self.src = old;
                break;
            }
            if op == "?" {
                let before = self.vars.clone();
                let yes = self.sequence(depth + 1)?;
                self.expect(":")?;
                let yes_vars = std::mem::replace(&mut self.vars, before);
                let no = self.expr(0, depth + 1)?;
                if a.ty != BOOL || yes.ty != no.ty || !self.assignable(yes.ty) {
                    return Err("Invalid conditional");
                }
                self.merge_expression(a, yes_vars, true)?;
                a = self.select(a, yes, no)?;
                continue;
            }
            let before = matches!(op, "&&" | "||").then(|| self.vars.clone());
            let b = self.expr(p, depth + 1)?;
            if p <= 6 {
                let valid = match op {
                    "==" | "!=" => !matches!(a.ty, SAMPLER_2D | SAMPLER_CUBE),
                    "&&" | "^^" | "||" => a.ty == BOOL,
                    _ => matches!(a.ty, INT | FLOAT),
                };
                if a.ty != b.ty || !valid {
                    return Err("Invalid comparison");
                }
                if let Some(before) = before {
                    self.merge_expression(a, before, op == "||")?;
                }
                a = self.compare(op, a, b)?;
                continue;
            }
            let operator = op.chars().next().unwrap();
            let ty = arithmetic(operator, a.ty, b.ty)?;
            a = self.emit(ty, Op::Binary(operator, a, b))?;
        }
        Ok(a)
    }
}
// Preserve the original text for getShaderSource, but only validate and
// tokenize non-comment characters. Handle block comments spanning lines.
fn strip_comments(source: &str) -> Result<String> {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(i) = rest.find('/') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(tail) = rest.strip_prefix("//") {
            rest = tail;
            while let Some(i) = rest.find(['\n', '\r']) {
                let continued = rest[..i].ends_with('\\');
                rest = &rest[i..];
                if !continued {
                    break;
                }
                out.push('\n');
                rest = rest.strip_prefix("\r\n").unwrap_or(&rest[1..]);
            }
            if !rest.starts_with(['\r', '\n']) {
                rest = ""
            }
        } else if let Some(tail) = rest.strip_prefix("/*") {
            let Some((comment, tail)) = tail.split_once("*/") else {
                return Err("Unclosed block comment");
            };
            out.push(' ');
            out.extend(comment.matches('\n').map(|_| '\r'));
            rest = tail;
        } else {
            out.push('/');
            rest = &rest[1..]
        }
    }
    out.push_str(rest);
    Ok(out)
}
pub fn compile(source: &str, vertex: bool) -> Result<Shader> {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let source = strip_comments(&normalized)?;
    if source.len() > 1 << 20 {
        return Err("Invalid shader source");
    }
    let mut invariant_all = false;
    let source = preprocess::process(&source, &mut invariant_all)?;
    let mut p = Parser {
        aliases: HashMap::new(),
        src: &source,
        checked: HashSet::new(),
        readonly: HashSet::new(),
        declared: HashMap::new(),
        functions: HashMap::new(),
        globals: HashSet::new(),
        context: ExpressionContext::Normal,
        guards: vec![],
        constants: HashSet::new(),
        literals: HashMap::new(),
        types: HashMap::new(),
        defaults: HashMap::from([
            (
                INT,
                if vertex {
                    Precision::High
                } else {
                    Precision::Medium
                },
            ),
            (SAMPLER_2D, Precision::Low),
            (SAMPLER_CUBE, Precision::Low),
        ]),
        scope: HashSet::new(),
        frag_output: None,
        global_records: 0,
        records: vec![],
        steps: 0,
        call_depth: 0,
        vertex,
        vars: HashMap::new(),
        shader: Shader::default(),
    };
    for (key, value) in [
        ("gl_MaxVertexAttribs", 8.),
        ("gl_MaxVertexUniformVectors", 128.),
        ("gl_MaxVaryingVectors", 8.),
        ("gl_MaxVertexTextureImageUnits", 8.),
        ("gl_MaxCombinedTextureImageUnits", 8.),
        ("gl_MaxTextureImageUnits", 8.),
        ("gl_MaxFragmentUniformVectors", 128.),
        ("gl_MaxDrawBuffers", 1.),
    ] {
        if source.contains(key) {
            let reg = p.emit(INT, Op::Constant(value))?;
            p.vars.insert(key, reg);
        }
    }

    if source.contains("gl_DepthRange") {
        p.records.push(Record {
            name: "gl_DepthRangeParameters",
            fields: ["near", "far", "diff"]
                .map(|name| Field {
                    name,
                    ty: FLOAT,
                    len: 0,
                    precision: Some(Precision::High),
                })
                .to_vec(),
            depth: 1,
            assignable: true,
        });
        p.types.insert("gl_DepthRangeParameters", -1);
        let fields = (0..3)
            .map(|i| p.emit(FLOAT, Op::DepthRange(i)))
            .collect::<Result<_>>()?;
        let range = p.emit(-1, Op::Record(fields))?;
        p.vars.insert("gl_DepthRange", range);
    }
    if vertex {
        p.defaults.insert(FLOAT, Precision::High);
        if invariant_all {
            p.shader
                .invariant
                .extend(["gl_Position".to_owned(), "gl_PointSize".to_owned()]);
        }
    }
    if !vertex {
        let r = p.emit(FLOAT_VEC4, Op::Coord)?;
        p.vars.insert("gl_FragCoord", r);
        let front = p.emit(BOOL, Op::Front)?;
        p.vars.insert("gl_FrontFacing", front);
        let point = p.emit(FLOAT_VEC2, Op::Point)?;
        p.vars.insert("gl_PointCoord", point);
    } else {
        let size = p.emit(FLOAT, Op::Constant(1.))?;
        p.vars.insert("gl_PointSize", size);
    }
    let mut main = None;
    loop {
        let mut q = p.next()?;
        if let Some(precision) = Precision::parse(q) {
            q = p.next()?;
            p.precision(p.resolve(q)?, Some(precision))?;
        }
        let invariant = q == "invariant";
        if invariant {
            q = p.next()?;
            if q != "varying" {
                let builtin = if vertex {
                    matches!(q, "gl_Position" | "gl_PointSize")
                } else {
                    matches!(
                        q,
                        "gl_FragCoord" | "gl_PointCoord" | "gl_FragColor" | "gl_FragData"
                    )
                };
                if !builtin && !p.shader.varyings.iter().any(|v| v.base() == q) {
                    return Err("Expected previously declared varying");
                }
                p.expect(";")?;
                p.shader.invariant.insert(q.to_owned());
                continue;
            }
        }
        if q.is_empty() {
            break;
        }
        if q == "void" && p.eat("main")? {
            p.expect("(")?;
            p.eat("void")?;
            p.expect(")")?;
            if p.eat(";")? {
                continue;
            }
            if main.replace(p.body()?).is_some() {
                return Err("Duplicate main definition");
            }
            continue;
        }
        if main.is_some() && q != "void" && p.resolve(q).is_err() {
            return Err("Unsupported declaration after main");
        }
        let mut t = p.next()?;
        if q == "struct" {
            p.declared.insert(t, p.src.len());
            let ty = p.structure(t, false)?;
            if p.eat(";")? {
                continue;
            }
            p.eat(",")?;
            loop {
                let name = p.name()?;
                let len = p.array_len()?;
                let val = if len != 0 {
                    p.array(ty, len, None)?
                } else if p.eat("=")? {
                    p.initializer(ExpressionContext::GlobalInitializer)?
                } else {
                    p.initialize(ty, None)?
                };
                if val.ty != ty {
                    return Err("Global initializer type mismatch");
                }
                p.vars.insert(name, val);
                if !p.eat(",")? {
                    break;
                }
            }
            p.expect(";")?;
            continue;
        }
        if q == "uniform" && (t == "struct" || p.types.contains_key(t)) {
            let ty = if t == "struct" {
                let before = p.src;
                let mut name = p.next()?;
                if name == "{" {
                    p.src = before;
                    name = "";
                }
                p.structure(name, false)?
            } else {
                p.types[t]
            };
            loop {
                let name = p.name()?;
                let len = p.array_len()?;
                let value = if len == 0 {
                    p.initialize(ty, Some(name.into()))?
                } else {
                    p.array(ty, len, Some(name))?
                };
                let mut signature = vec![];
                p.signature(ty, name, len, &mut signature);
                p.shader.uniform_records.insert(name.to_owned(), signature);
                p.vars.insert(name, value);
                if !p.eat(",")? {
                    break;
                }
            }
            p.expect(";")?;
            continue;
        }
        if let Ok(ty) = if q == "void" { Ok(0) } else { p.resolve(q) } {
            identifier(t)?;
            if !p.eat("(")? {
                if ty == 0 || p.vars.contains_key(t) || p.functions.keys().any(|(n, _)| *n == t) {
                    return Err("Invalid global variable");
                }
                p.declared.insert(t, p.src.len());
                let len = p.array_len()?;
                let value = if len != 0 {
                    p.array(ty, len, None)?
                } else if p.eat("=")? {
                    p.initializer(ExpressionContext::GlobalInitializer)?
                } else {
                    p.initialize(ty, None)?
                };
                if value.ty != ty {
                    return Err("Global initializer type mismatch");
                }
                p.expect(";")?;
                p.vars.insert(t, value);
                continue;
            }
            let mut params = vec![];
            if p.eat("void")? {
                p.expect(")")?;
            } else if !p.eat(")")? {
                loop {
                    let constant = p.eat("const")?;
                    let direction = if p.eat("out")? {
                        Direction::Out
                    } else if p.eat("inout")? {
                        Direction::InOut
                    } else {
                        p.eat("in")?;
                        Direction::In
                    };
                    if constant && direction != Direction::In {
                        return Err("Output parameters cannot be const");
                    }
                    let mut ty = p.next()?;
                    let explicit = Precision::parse(ty);
                    if explicit.is_some() {
                        ty = p.next()?;
                    }
                    let ty = p.resolve(ty)?;
                    p.precision(ty, explicit)?;
                    let start = p.src;
                    let mut name = p.next()?;
                    if matches!(name, "," | ")") {
                        p.src = start;
                        name = "";
                    } else {
                        identifier(name)?;
                    }
                    if !name.is_empty() && params.iter().any(|v: &Parameter| v.name == name) {
                        return Err("Duplicate parameter");
                    }
                    let len = if p.eat("[")? {
                        let n = p
                            .next()?
                            .parse::<usize>()
                            .map_err(|_| "Invalid parameter array size")?;
                        if !(1..=128).contains(&n) {
                            return Err("Invalid parameter array size");
                        }
                        p.expect("]")?;
                        n
                    } else {
                        0
                    };
                    params.push(Parameter {
                        name,
                        ty,
                        len,
                        direction,
                        constant,
                    });
                    if !p.eat(",")? {
                        break;
                    }
                }
                p.expect(")")?;
            }
            let signature = (t, params.iter().map(|v| (v.ty, v.len)).collect());
            if p.vars.contains_key(t)
                || p.types.contains_key(t)
                || (ty < 0 && !p.assignable(ty))
                || (params.iter().all(|v| v.len == 0 && v.ty > 0)
                    && builtin(t, &params.iter().map(|v| v.ty).collect::<Vec<_>>(), vertex).is_ok())
            {
                return Err("Invalid function declaration");
            }
            let declared_at = p.src.len();
            let body = if p.eat(";")? { None } else { Some(p.body()?) };
            if body.is_none() && p.functions.contains_key(&signature) {
                return Err("Duplicate function declaration");
            }
            let f = p.functions.entry(signature).or_insert_with(|| Function {
                ty,
                declared_at,
                params: params.clone(),
                body: None,
            });
            if f.ty != ty
                || f.params
                    .iter()
                    .zip(&params)
                    .any(|(a, b)| a.direction != b.direction || a.constant != b.constant)
            {
                return Err("Conflicting function declaration");
            }
            if let Some(body) = body {
                if f.body.is_some() {
                    return Err("Duplicate function definition");
                }
                f.params = params;
                f.body = Some(body);
            }
            continue;
        }
        if q == "precision" {
            let value = Precision::parse(t).ok_or("Invalid precision")?;
            let ty = kind(p.next()?)?;
            if !matches!(ty, FLOAT | INT | SAMPLER_2D | SAMPLER_CUBE) {
                return Err("Invalid precision type");
            }
            p.defaults.insert(ty, value);
            p.expect(";")?;
            continue;
        }
        let explicit = Precision::parse(t);
        if explicit.is_some() {
            t = p.next()?;
        }
        let ty = if q == "const" && t == "struct" {
            let id = p.next()?;
            p.structure(id, false)?
        } else if q == "const" {
            p.resolve(t)?
        } else {
            kind(t)?
        };
        if matches!(q, "varying" | "attribute") && component(ty) != FLOAT {
            return Err("Attributes and varyings require floating-point types");
        }
        let precision = p.precision(ty, explicit)?;
        if precision.is_none() && component(ty) == FLOAT {
            return Err("Missing default precision for float");
        }
        if q == "const" {
            loop {
                let name = p.name()?;
                p.expect("=")?;
                let r = p.initializer(ExpressionContext::Constant)?;
                if r.ty != ty {
                    return Err("Constant type mismatch");
                }
                p.vars.insert(name, r);
                p.constants.insert(name);
                if !p.eat(",")? {
                    break;
                }
            }
            p.expect(";")?;
            continue;
        }
        loop {
            let name = p.name()?;
            if q == "varying" && (invariant || vertex && invariant_all) {
                p.shader.invariant.insert(name.to_owned());
            }
            let op = match q {
                "attribute" if vertex && p.shader.attributes.len() < 64 => Op::Attribute(0),
                "varying" if p.shader.varyings.len() < 32 => Op::Varying(0),
                "uniform" if p.shader.uniforms.len() < 512 => Op::Uniform(0),
                _ => return Err("Invalid GLSL declaration or limit exceeded"),
            };
            let array = p.eat("[")?;
            let count = if array {
                let n = p.constant_scalar(INT)? as usize;
                p.expect("]")?;
                let available = match q {
                    "uniform" => 128.min(512 - p.shader.uniforms.len()),
                    "varying" => 8.min(32 - p.shader.varyings.len()),
                    _ => 0,
                };
                if n == 0 || n > available / matrix(ty).max(1) {
                    return Err("Array limit exceeded");
                }
                n
            } else {
                1
            };
            let mut slots = vec![];
            for element in 0..count {
                let r = p.emit(ty, op.clone())?;
                if array && q == "varying" {
                    slots.push(r);
                }
                if element == 0 {
                    p.vars.insert(name, r);
                }
                let list = match q {
                    "attribute" => &mut p.shader.attributes,
                    "varying" => &mut p.shader.varyings,
                    _ => &mut p.shader.uniforms,
                };
                list.push(Variable {
                    precision,
                    name: if array {
                        format!("{name}[{element}]")
                    } else {
                        name.into()
                    },
                    ty,
                    slot: r.i,
                    count,
                    element,
                    array,
                });
            }
            if !slots.is_empty() {
                let reg = p.emit(ty, Op::LocalArray(slots))?;
                p.vars.insert(name, reg);
            }
            if !p.eat(",")? {
                break;
            }
        }
        p.expect(";")?;
    }

    p.src = main.ok_or("Missing main definition")?;
    let output_name = if vertex {
        "gl_Position"
    } else {
        "gl_FragColor"
    };
    let zero = p.emit(FLOAT_VEC4, Op::Constant(0.))?;
    p.vars.insert(output_name, zero);
    let running = p.emit(BOOL, Op::Constant(0.))?;
    p.vars.insert("$returned", running);
    if !vertex {
        let r = p.emit(BOOL, Op::Constant(0.))?;
        p.vars.insert("$discard", r);
    }
    p.global_records = p.records.len();
    p.globals
        .extend(p.vars.keys().copied().filter(|&name| name != "$returned"));
    let aliases: Vec<String> = p.globals.iter().map(|key| format!("$%{}", key)).collect();
    p.aliases
        .extend(aliases.iter().map(|s| (&s[2..], s.as_str())));
    let globals = p.vars.clone();
    let global_types = p.types.clone();
    let global_constants = p.constants.clone();
    while !p.eat("}")? {
        statement(&mut p, vertex, 0)?
    }
    p.shader.output = p.vars[output_name].i;
    p.shader.point_size = p.vars.get("gl_PointSize").map(|r| r.i);
    p.shader.discard = p.vars.get("$discard").map(|r| r.i);
    if vertex {
        for v in &mut p.shader.varyings {
            let result = p.vars[v.base()];
            v.slot = if v.array {
                let Op::LocalArray(values) = &p.shader.code[result.i].1 else {
                    return Err("Expected varying array");
                };
                values.get(v.element).ok_or("Missing varying element")?.i
            } else {
                result.i
            };
        }
    }
    p.shader.allocate_inputs(vertex)?;
    // Unreferenced definitions must also be well-formed. Type-check them
    // with temporary arguments and discard the emitted instructions.
    let unused: Vec<_> = p
        .functions
        .values()
        .filter(|f| f.body.is_some_and(|body| !p.checked.contains(&body.len())))
        .cloned()
        .collect();
    if unused.is_empty() {
        return Ok(p.shader);
    }
    let result = p.shader.clone();
    p.src = "";
    p.types = global_types;
    p.constants = global_constants;
    p.vars = globals;
    for f in unused {
        if f.body.is_some_and(|b| p.checked.contains(&b.len())) {
            continue;
        }
        let mut args = vec![];
        for param in &f.params {
            args.push(if param.len > 0 {
                p.array(param.ty, param.len, None)?
            } else {
                p.initialize(param.ty, None)?
            });
        }
        p.invoke(f, &args, vec![])?;
    }
    Ok(result)
}

// Arrays and structures are compile-time lists of registers. Allocate
// independent input slots for their leaves, then pair each changed leaf
// with its next value. Snapshot aliases before the simultaneous update.
fn loop_slots(
    p: &mut Parser<'_>,
    value: Reg,
    input: Option<Reg>,
    index: usize,
    updates: &mut Vec<(usize, usize)>,
) -> Result<Reg> {
    if input.is_some_and(|r| r.i == value.i) {
        return Ok(value);
    }
    let array = matches!(p.shader.code[value.i].1, Op::LocalArray(_));
    if let Op::LocalArray(values) | Op::Record(values) = &p.shader.code[value.i].1 {
        let mut values = values.clone();
        let previous = if let Some(r) = input {
            match &p.shader.code[r.i].1 {
                Op::LocalArray(v) | Op::Record(v) if v.len() == values.len() => Some(v.clone()),
                _ => return Err("Invalid loop aggregate"),
            }
        } else {
            None
        };
        for (i, v) in values.iter_mut().enumerate() {
            *v = loop_slots(p, *v, previous.as_ref().map(|r| r[i]), index, updates)?;
        }
        return p.emit(
            value.ty,
            if array {
                Op::LocalArray(values)
            } else {
                Op::Record(values)
            },
        );
    }
    let result = if input.is_none() || value.i <= index {
        p.emit(value.ty, Op::Copy(value))?
    } else {
        value
    };
    if let Some(r) = input {
        updates.push((r.i, result.i));
    }
    Ok(result)
}

// Compile a long counted loop once. Each writable binding receives its own
// input slot so that aliases outside the loop keep the original value.
fn counted_loop<'a>(
    p: &mut Parser<'a>,
    var: &'a str,
    ty: i32,
    start: f32,
    step: f32,
    iterations: usize,
    depth: u8,
) -> Result<()> {
    let enclosing_break = p.vars.remove("$break");
    let enclosing_skip = p.vars.remove("$skip");
    let outer = p.vars.clone();
    let mut updates = Vec::new();
    for (&name, &value) in &outer {
        if p.writable(name).is_ok() {
            let slot = loop_slots(p, value, None, 0, &mut updates)?;
            p.vars.insert(name, slot);
        }
    }
    let inputs = p.vars.clone();
    let index = p.emit(ty, Op::LoopIndex(start))?.i;
    p.vars.insert(var, Reg { ty, i: index });
    let before = p.shader.cost();
    let inactive = p.emit(BOOL, Op::Constant(0.))?;
    p.vars.insert("$break", inactive);
    p.vars.insert("$skip", inactive);
    let constants = p.constants.clone();
    p.constants.insert(var);
    loop_body(p, var, depth + 1)?;
    p.constants = constants;
    // The first pass computes candidate writes to immutable registers.
    // A surrounding select ignores them on an inactive path. Only active,
    // live invocations need to execute the back edge.
    let stop = p.vars["$break"];
    let mut guards = p.guards.clone();
    guards.push((p.vars["$returned"], false));
    if let Some(&discard) = p.vars.get("$discard") {
        guards.push((discard, false));
    }
    p.vars.retain(|key, _| outer.contains_key(key));
    for (name, input) in inputs {
        let output = p.vars[name];
        if input.i == output.i {
            p.vars.insert(name, outer[name]);
            continue;
        }
        if outer[name].i == input.i {
            return Err("Loop writes a read-only variable");
        }
        let result = loop_slots(p, output, Some(input), index, &mut updates)?;
        p.vars.insert(name, result);
    }
    if let Some(value) = enclosing_break {
        p.vars.insert("$break", value);
    }
    if let Some(value) = enclosing_skip {
        p.vars.insert("$skip", value);
    }
    p.emit(
        INT,
        Op::Repeat {
            stop,
            guards,
            index,
            step,
            iterations,
            updates,
        },
    )?;
    let work = (p.shader.cost() - before).saturating_mul(iterations - 1);
    if work > 65536usize.saturating_sub(p.shader.cost()) {
        return Err("Shader loop work limit exceeded");
    }
    p.shader.repeated_cost += work;
    Ok(())
}

// Lower short control-flow paths to register selections. Compile-time loop
// bounds and a shared instruction limit prevent unbounded page work.
fn swizzle_fields(f: &str, ty: i32) -> Result<Vec<usize>> {
    let set = ["xyzw", "rgba", "stpq"]
        .into_iter()
        .find(|s| f.chars().all(|c| s.contains(c)))
        .ok_or("Invalid swizzle")?;
    let indices: Vec<_> = f.chars().map(|c| set.find(c).unwrap()).collect();
    let n = width(ty);
    if n == 1
        || matrix(ty) != 0
        || !(1..=4).contains(&indices.len())
        || indices
            .iter()
            .enumerate()
            .any(|(i, &k)| k >= n || indices[..i].contains(&k))
    {
        return Err("Invalid swizzle assignment");
    }
    Ok(indices)
}

fn scoped<'a>(p: &mut Parser<'a>, body: impl FnOnce(&mut Parser<'a>) -> Result<()>) -> Result<()> {
    let defaults = p.defaults.clone();
    let outer_types = p.types.clone();
    let outer_scope = std::mem::take(&mut p.scope);
    let outer_constants = p.constants.clone();
    let outer_readonly = p.readonly.clone();
    let outer = p.vars.clone();
    body(p)?;
    p.defaults = defaults;
    p.types = outer_types;
    p.constants = outer_constants;
    p.readonly = outer_readonly;
    for name in std::mem::replace(&mut p.scope, outer_scope) {
        if let Some(value) = outer.get(name) {
            let saved = p
                .aliases
                .get(name)
                .filter(|alias| !outer.contains_key(**alias))
                .and_then(|alias| p.vars.get(alias));
            p.vars.insert(name, saved.copied().unwrap_or(*value));
        }
    }
    p.vars.retain(|key, _| outer.contains_key(key));
    Ok(())
}
fn block(p: &mut Parser<'_>, vertex: bool, depth: u8) -> Result<()> {
    while !p.eat("}")? {
        // Suppress writes after a taken break or continue, including
        // side effects of nested calls and nested loops.
        let saved = p
            .vars
            .get("$skip")
            .copied()
            .filter(|&r| p.scalar(r) != Some(0.))
            .map(|r| (r, p.vars.clone()));
        statement(p, vertex, depth + 1)?;
        if let Some((skip, before)) = saved {
            for (key, prev) in before {
                let value = p.select(skip, prev, p.vars[key])?;
                p.vars.insert(key, value);
            }
        }
    }
    Ok(())
}
// The outermost loop body and its index share one declaration scope.
fn loop_body<'a>(p: &mut Parser<'a>, var: &'a str, depth: u8) -> Result<()> {
    scoped(p, |p| {
        p.scope.insert(var);
        if p.eat("{")? {
            block(p, p.vertex, depth)
        } else {
            statement(p, p.vertex, depth)
        }
    })
}
fn branch(p: &mut Parser<'_>, vertex: bool, depth: u8) -> Result<()> {
    if p.src.trim_start().starts_with('{') {
        statement(p, vertex, depth)
    } else {
        scoped(p, |p| statement(p, vertex, depth))
    }
}
fn statement(p: &mut Parser<'_>, vertex: bool, depth: u8) -> Result<()> {
    if depth > 16 {
        return Err("Statement nesting limit exceeded");
    }
    p.steps += 1;
    if p.steps > 8192 {
        return Err("Statement limit exceeded");
    }
    let statement_start = p.src;
    let mut name = p.next()?;
    match name {
        ";" => return Ok(()),
        "precision" => {
            let value = Precision::parse(p.next()?).ok_or("Invalid precision")?;
            let ty = kind(p.next()?)?;
            if !matches!(ty, FLOAT | INT | SAMPLER_2D | SAMPLER_CUBE) {
                return Err("Invalid precision type");
            }
            p.defaults.insert(ty, value);
            return p.expect(";");
        }
        "break" | "continue" => {
            if !p.vars.contains_key("$skip") {
                return Err("Loop control outside a loop");
            }
            p.expect(";")?;
            let active = p.emit(BOOL, Op::Constant(1.))?;
            p.vars.insert("$skip", active);
            if name == "break" {
                p.vars.insert("$break", active);
            }
            return Ok(());
        }
        "{" => return scoped(p, |p| block(p, vertex, depth)),
        "return" => {
            // Branches are lowered to selects. Keep the first return value
            // for each invocation even when more paths are evaluated.
            if let Some(&prior) = p.vars.get("$result") {
                let value = p.sequence(0)?;

                if value.ty != prior.ty {
                    return Err("Function result type mismatch");
                }
                let result = p.select(p.vars["$returned"], prior, value)?;
                p.vars.insert("$result", result);
            }
            p.expect(";")?;
            let done = p.emit(BOOL, Op::Constant(1.))?;
            p.vars.insert("$returned", done);
            return Ok(());
        }
        "discard" if !vertex => {
            p.expect(";")?;
            let r = p.emit(BOOL, Op::Constant(1.))?;
            let r = p.emit(BOOL, Op::Select(p.vars["$returned"], p.vars["$discard"], r))?;
            p.vars.insert("$discard", r);
            return Ok(());
        }
        "if" => {
            // An else-if chain only nests one statement on the native stack.
            // Keep each true branch until its false path has been compiled.
            let mut branches = Vec::new();
            let guard_base = p.guards.len();
            loop {
                p.expect("(")?;
                let cond = p.sequence(0)?;
                p.expect(")")?;
                if cond.ty != BOOL {
                    return Err("Expected boolean condition");
                }
                let original = p.vars.clone();
                p.guards.push((cond, true));
                branch(p, vertex, depth + 1)?;
                p.guards.pop();
                let mut yes = std::mem::replace(&mut p.vars, original);
                yes.retain(|key, _| p.vars.contains_key(key));
                branches.push((cond, yes));
                if !p.eat("else")? {
                    break;
                }
                p.guards.push((cond, false));
                if !p.eat("if")? {
                    branch(p, vertex, depth + 1)?;
                    break;
                }
                if branches.len() >= 128 {
                    return Err("Conditional chain limit exceeded");
                }
            }
            p.guards.truncate(guard_base);
            for (cond, mut yes) in branches.into_iter().rev() {
                for (key, a) in &mut yes {
                    *a = p.select(cond, *a, p.vars[key])?;
                }
                p.vars = yes;
            }
            return Ok(());
        }
        "for" => {
            p.expect("(")?;
            let mut kind = p.next()?;
            if matches!(kind, "highp" | "mediump" | "lowp") {
                kind = p.next()?;
            }
            let ty = match kind {
                "int" => INT,
                "float" => FLOAT,
                _ => return Err("Expected numeric loop index"),
            };
            let var = p.next()?;
            identifier(var)?;
            p.expect("=")?;
            let start = p.constant_scalar(ty)?;
            p.expect(";")?;
            p.expect(var)?;
            let cmp = p.next()?;
            let end = p.constant_scalar(ty)?;
            p.expect(";")?;
            let postfix = p.eat(var)?;
            let step = match p.next()? {
                "+" => {
                    p.expect("+")?;
                    1.
                }
                "-" => {
                    p.expect("-")?;
                    -1.
                }
                "+=" if postfix => p.constant_scalar(ty)?,
                "-=" if postfix => -p.constant_scalar(ty)?,
                _ => return Err("Invalid loop step"),
            };
            if !postfix {
                p.expect(var)?;
            }
            p.expect(")")?;
            // Use the same rounding as the interpreter for fractional steps.
            // Charge the bound calculation itself to the compiler work limit.
            let mut iterations = 0;
            let mut value = start;
            while match cmp {
                "<" => value < end,
                "<=" => value <= end,
                ">" => value > end,
                ">=" => value >= end,
                "==" => value == end,
                "!=" => value != end,
                _ => return Err("Invalid loop comparison"),
            } {
                if iterations >= 65536 || value + step == value {
                    return Err("Invalid loop bounds");
                }
                iterations += 1;
                value += step;
            }
            p.steps += iterations / 32;
            let rest = p.src;
            let body = if rest.trim_start().starts_with('{') {
                p.body()?;
                &rest[..rest.len() - p.src.len()]
            } else {
                rest.split(';').next().unwrap_or_default()
            };
            p.src = rest;
            let control = body
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| matches!(word, "break" | "continue"));
            // The index hides an enclosing declaration for the duration
            // of the loop, including compiled loops with a back edge.
            let shadowed = p.vars.get(var).copied();
            let alias = p
                .aliases
                .get(var)
                .copied()
                .filter(|key| !p.vars.contains_key(key));
            p.hide_global(var);
            if iterations > 128 || (control && iterations > 0) {
                p.vars.remove(var);
                counted_loop(p, var, ty, start, step, iterations, depth)?;
            } else {
                let body = p.src;
                let outer = p.vars.clone();
                let constants = p.constants.clone();
                value = start;
                // Even an empty range must parse and type-check the body.
                if iterations == 0 && control {
                    let inactive = p.emit(BOOL, Op::Constant(0.))?;
                    p.vars.insert("$break", inactive);
                    p.vars.insert("$skip", inactive);
                }
                for _ in 0..iterations.max(1) {
                    let r = p.emit(ty, Op::Constant(value))?;
                    p.vars.insert(var, r);
                    p.constants.insert(var);
                    p.src = body;
                    loop_body(p, var, depth + 1)?;
                    p.vars.retain(|key, _| outer.contains_key(key));
                    p.constants.clone_from(&constants);
                    value += step;
                }
                if iterations == 0 {
                    p.vars = outer;
                }
            }
            if let Some(prev) = shadowed {
                let value = alias.and_then(|key| p.vars.remove(key)).unwrap_or(prev);
                p.vars.insert(var, value);
            }
            return Ok(());
        }
        _ => (),
    }
    // Constructors and calls can be expression statements with an unused result.
    if name == "(" || p.eat("(")? {
        p.src = statement_start;
        p.sequence(0)?;
        return p.expect(";");
    }
    let constant = name == "const";
    if constant {
        name = p.next()?;
    }
    if let Some(precision) = Precision::parse(name) {
        name = p.next()?;
        p.precision(p.resolve(name)?, Some(precision))?;
    }
    let local_type = if name == "struct" {
        let id = if p.src.trim_start().starts_with('{') {
            ""
        } else {
            p.next()?
        };
        Ok(p.structure(id, true)?)
    } else {
        p.resolve(name)
    };
    if let Ok(t) = local_type {
        if constant && name == "struct" && p.eat(";")? {
            return Ok(());
        }
        if !constant {
            if p.eat(";")? {
                return Ok(());
            }
            p.eat(",")?;
        }
        loop {
            let local = p.next()?;
            identifier(local)?;
            if !p.scope.insert(local) {
                return Err("Duplicate local variable");
            }

            let value = if p.eat("[")? {
                let n = p.constant_scalar(INT)?;
                if !(1.0..=128.0).contains(&n) || constant {
                    return Err("Invalid local array");
                }
                p.expect("]")?;
                p.array(t, n as usize, None)?
            } else if p.eat("=")? {
                let init = if constant {
                    p.initializer(ExpressionContext::Constant)?
                } else {
                    p.expr(0, 0)?
                };
                if init.ty != t {
                    return Err("Initializer type mismatch");
                }
                init
            } else if constant {
                return Err("Missing constant initializer");
            } else {
                p.initialize(t, None)?
            };
            p.types.remove(local);
            p.constants.remove(local);
            p.readonly.remove(local);
            if constant {
                p.constants.insert(local);
            }
            p.hide_global(local);
            p.vars.insert(local, value);
            if !p.eat(",")? {
                return p.expect(";");
            }
        }
    }
    // An array identifier may appear by itself as a discarded expression.
    if p.vars.contains_key(name) && p.eat(";")? {
        p.visible(name)?;
        return Ok(());
    }
    p.src = statement_start;
    p.sequence(0)?;
    p.expect(";")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl_global_initializers_and_block_lifetimes() {
        assert!(compile(
            "uniform float u; float x=u; float y=sin(x);
            void main(){ {const float z=2.; x=z;} float z=y; gl_Position=vec4(x,z,0.,1.); }",
            true
        )
        .is_ok());
        for global in [
            "float c=1.; float x=c++;",
            "float c=1.; float x=(c=0.);",
            "attribute float a; float x=a;",
            "varying float v; float x=v;",
            "float f(){return 1.;} float x=f();",
            "uniform sampler2D s; vec4 x=texture2DLod(s, vec2(0.),0.);",
        ] {
            assert!(
                compile(
                    &format!("{global} void main(){{gl_Position=vec4(1.);}}"),
                    true
                )
                .is_err(),
                "{global}"
            );
        }
        assert!(compile(
            "void main(){{int i=0; i++;} i++; gl_Position=vec4(1.);}",
            true
        )
        .is_err());
        assert!(compile(
            "precision mediump float;vec4 v=gl_FragCoord;void main(){gl_FragColor=v;}",
            false
        )
        .is_err());
    }

    #[test]
    fn webgl_nested_loop_control_and_increment_values() {
        let src = "precision mediump float; void main(){
            int x=0, y=0;
            for(mediump int i=0;i<6;i++) {
                if(i==4) break;
                if(i==1) continue;
                for(int j=0;j<5;j++) {
                    if(j==3) break;
                    if(j==1) continue;
                    x++;
                }
                ++y;
            }
            int before=x++;
            int after=--y;
            if((x+=2)!=9) x=0;
            gl_FragColor=vec4(float(before),float(x),float(after),float(y));
        }";
        let shader = compile(src, false).unwrap();
        assert!(shader.constant_across_draw(&[], &Textures::default()));
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [6., 9., 2., 2.]
        );
        let varying = compile(
            "precision mediump float; void main(){
            int x=0;
            for(int i=0;i<4;i++){if(float(i)>=gl_FragCoord.x) break;x++;}
            gl_FragColor=vec4(float(x));}",
            false,
        )
        .unwrap();
        assert!(!varying.constant_across_draw(&[], &Textures::default()));
        for invalid in ["break;", "continue;", "const int a=2;a++;", "int a[2];++a;"] {
            assert!(compile(
                &format!("void main(){{{invalid}gl_Position=vec4(1.);}}"),
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl_loop_constant_expressions_fractional_steps_and_empty_ranges() {
        let shader = compile(
            "void main(){
            const int n=2; float x=0.;
            for(int i=n+1;i>=0;i--){x+=float(i);}
            for(float i=0.;i<1.;i+=0.25){x+=i;}
            for(int i=2;i<1;i++){x=99.;}
            gl_Position=vec4(x);
        }",
            true,
        )
        .unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [7.5; 4]
        );
        for src in [
            "int n=3;for(int i=0;i<n;i++){}",
            "for(int i=0;i<3;i--){ }",
            "for(float i=0.;i<1.;i+=0.){}",
            "for(int i=2;i<1;i++){missing=0;}",
            "for(int i=0;i<1;i++){i=4;}",
        ] {
            assert!(compile(&format!("void main(){{{src}gl_Position=vec4(1.);}}"), true).is_err());
        }
    }

    #[test]
    fn webgl_loop_updates_independent_array_and_record_leaves() {
        let src = r#"void main(){
            struct Pair {float a; float b;} pair;
            pair.a=1.; pair.b=2.;
            float v[2];v[0]=0.;v[1]=0.;
            for(int i=0;i<129;i++){
                float temp=pair.a;pair.a=pair.b;pair.b=temp;
                v[0]+=pair.a;v[1]+=pair.b;
            }
            gl_Position=vec4(pair.a,pair.b,v[0],v[1]);
        }"#;
        let s = compile(src, true).unwrap();
        assert_eq!(
            s.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [2., 1., 194., 193.]
        );
    }

    #[test]
    fn webgl_long_counted_loops_keep_simultaneous_updates_and_bound_work() {
        let shader = compile(
            "void main(){
            float a=1., b=2., initial=a, sum=0.;
            for(int i=1;i<1000;i+=2){
                float tmp=a; a=b; b=tmp; sum+=float(i);
            }
            for(int i=0;i<129;i++){float tmp=a; a=b; b=tmp;}
            gl_Position=vec4(a,b,initial,sum);
        }",
            true,
        )
        .unwrap();
        assert!(shader.code.len() < 100 && shader.cost() > 1000);
        let mut regs = Vec::new();
        for _ in 0..2 {
            assert_eq!(
                shader.run(
                    &[[0.; 4]; 8],
                    &[],
                    &Textures::default(),
                    [0., 1.],
                    &mut regs
                ),
                [2., 1., 1., 250000.]
            );
        }
        for src in [
            "for(int i=0;i<1000000;i++){x+=float(i);}",
            "for(int i=0;i<500;i++){for(int j=0;j<500;j++){x+=float(j);}}",
            "for(int i=0;i<500;i++){i+=1;}",
        ] {
            assert!(compile(
                &format!("void main(){{float x=0.;{src}gl_Position=vec4(x);}}"),
                true
            )
            .is_err());
        }
    }

    #[test]
    fn webgl_constant_array_sizes_and_long_conditional_chains() {
        let chain = (0..32)
            .map(|i| format!("if(k=={i}) v.x={i}.; else "))
            .collect::<String>();
        let src = format!(
            "const int n=2; uniform float a[2*n]; void main(){{
            int k=int(a[3]); vec2 v=vec2(0.); {chain} v.x=99.;
            v.y=v.x; v.x+=1.; gl_Position=vec4(v[0],v.y,v.x,v[1]);
        }}"
        );
        let shader = compile(&src, true).unwrap();
        assert_eq!(shader.uniforms.len(), 4);
        let fragment = compile(
            "precision mediump float; void main(){gl_FragColor=vec4(1.);}",
            false,
        )
        .unwrap();
        let mut program = Program::link(shader, fragment, &HashMap::new()).unwrap();
        for (input, expected) in [(0., 0.), (25., 25.), (32., 99.)] {
            program.data[3][0] = input;
            assert_eq!(
                program.vertex.run(
                    &[[0.; 4]; 8],
                    &program.data,
                    &Textures::default(),
                    [0., 1.],
                    &mut vec![]
                ),
                [expected + 1., expected, expected + 1., expected]
            );
        }
        assert!(compile(
            "uniform int n; uniform float a[n]; void main(){gl_Position=vec4(a[0]);}",
            true
        )
        .is_err());
    }

    #[test]
    fn webgl_unrolled_loop_shares_typed_literals() {
        let shader = compile(
            "void main(){
                float x=0.;
                for(int i=0;i<100;i++){x+=1.;}
                gl_Position=vec4(x);
            }",
            true,
        )
        .unwrap();
        for ty in [FLOAT, INT] {
            assert_eq!(
                shader
                    .code
                    .iter()
                    .filter(|(t, op)| *t == ty && matches!(op, Op::Constant(1.)))
                    .count(),
                1
            );
        }
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [100.; 4]
        );
    }

    #[test]
    fn webgl_logical_xor_precedence_and_operand_types() {
        let shader = compile(
            "void main(){
                gl_Position=vec4(float(true || true ^^ true),
                                 float(true ^^ true && false),
                                 float(false ^^ false),
                                 float(1. < 2. ^^ 3. > 2.));
            }",
            true,
        )
        .unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [1., 1., 0., 0.]
        );
        assert!(compile("void main(){bool b=1 ^^ 0; gl_Position=vec4(1.);}", true).is_err());
    }

    #[test]
    fn webgl_depth_range_follows_draw_state_in_both_stages() {
        for (vertex, output) in [(true, "gl_Position"), (false, "gl_FragColor")] {
            let source = format!("precision mediump float; void main(){{{output}=vec4(gl_DepthRange.near,gl_DepthRange.far,gl_DepthRange.diff,1.);}}");
            let shader = compile(&source, vertex).unwrap();
            assert!(shader.uniforms.is_empty());
            for [near, far] in [[0., 1.], [0.25, 0.75]] {
                assert_eq!(
                    shader.run(
                        &[[0.; 4]; 8],
                        &[],
                        &Textures::default(),
                        [near, far],
                        &mut vec![]
                    ),
                    [near, far, far - near, 1.]
                );
            }
        }
        assert!(compile(
            "void main(){gl_DepthRange.near=0.;gl_Position=vec4(1.);}",
            true
        )
        .is_err());
    }

    #[test]
    fn webgl_expression_sequences_and_short_circuits_preserve_selected_writes() {
        let src = r#"precision mediump float;
            float x=0.0;
            bool update(){x=99.0;return true;}
            void main(){
                float a=0.0,b=0.0;
                a=2.0,b=a+3.0;
                bool skipped=(x=1.0, false && update());
                bool selected=(true || (x=88.0)>0.0);
                float result=(selected && !skipped) ? (a++, x+=a, b) : (x=0.0, a);
                gl_FragColor=vec4(x,a,b,result);
            }"#;
        let shader = compile(src, false).unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [4., 3., 5., 5.]
        );
        assert!(compile(
            "void main(){float a[(2,3)]; a[2]=1.;gl_Position=vec4(a[2]);}",
            true
        )
        .is_ok());
    }

    #[test]
    fn webgl_precision_and_invariance_are_checked_across_shader_stages() {
        let vs = "invariant varying vec4 v;uniform vec4 a;void main(){v=a;gl_Position=a;}";
        let fs="precision highp float;invariant varying vec4 v;uniform vec4 a;void main(){gl_FragColor=v+a;}";
        let link = |v: &str, f: &str| {
            Program::link(
                compile(v, true).unwrap(),
                compile(f, false).unwrap(),
                &HashMap::new(),
            )
            .is_ok()
        };
        assert!(link(vs, fs));
        assert!(link(
            &vs.replace("invariant ", "#pragma STDGL invariant(all)\n"),
            fs
        ));
        assert!(!link(vs, &fs.replace("invariant ", "")));
        assert!(!link(vs, &fs.replace("highp", "mediump")));
        assert!(compile("void main(){mediump bool b=true;}", true).is_err());
        assert!(compile(
            "void main(){gl_FragData[0]=vec4(1.);gl_FragColor=vec4(0.);}",
            false
        )
        .is_err());
    }

    #[test]
    fn webgl_uniform_structure_arrays_keep_nested_names_and_leaf_extents() {
        let vertex = compile("void main(){gl_Position=vec4(0.);}", true).unwrap();
        let fragment = compile(
            r#"precision mediump float;
            uniform struct Palette { vec4 colors[2]; float scale; } palettes[2];
            void main(){gl_FragColor=palettes[1].colors[1]*palettes[0].scale;}
        "#,
            false,
        )
        .unwrap();
        let mut program = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        let leaves = program
            .uniforms
            .iter()
            .map(|v| (v.name.as_str(), v.count, v.element))
            .collect::<Vec<_>>();
        assert_eq!(
            leaves,
            [
                ("palettes[0].colors[0]", 2, 0),
                ("palettes[0].colors[1]", 2, 1),
                ("palettes[0].scale", 1, 0),
                ("palettes[1].colors[0]", 2, 0),
                ("palettes[1].colors[1]", 2, 1),
                ("palettes[1].scale", 1, 0)
            ]
        );
        program.data[4][..4].copy_from_slice(&[0., 1., 0., 1.]);
        program.data[2][0] = 0.5;
        assert_eq!(
            program.fragment.run(
                &[[0.; 4]; 8],
                &program.data,
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [0., 0.5, 0., 0.5]
        );
    }

    #[test]
    fn webgl_structure_identity_uses_field_order_names_and_types() {
        let vs = compile(
            "struct S{vec4 pos; float alpha;};uniform S u; void main(){gl_Position=u.pos;}",
            true,
        )
        .unwrap();
        for (definition, ok) in [
            ("struct S{vec4 pos; float alpha;};uniform S u;", true),
            ("struct T{vec4 pos;float alpha;};uniform T u;", false),
            ("struct S{float alpha;vec4 pos;};uniform S u;", false),
            ("struct S{vec4 pos;float alpha[1];};uniform S u;", false),
        ] {
            let fs = compile(
                &format!("precision highp float;{definition}void main(){{gl_FragColor=u.pos;}}"),
                false,
            )
            .unwrap();
            assert_eq!(
                Program::link(vs.clone(), fs, &HashMap::new()).is_ok(),
                ok,
                "{definition}"
            );
        }
    }

    #[test]
    fn webgl_local_structure_arrays_and_shadowed_names_preserve_outer_values() {
        let src = r#"struct S {float x;};
            void main(){
                S values[2], s;
                values[1].x=3.;s.x=4.;
                {struct S{vec2 y;}; S s;s.y=vec2(1.,2.);gl_Position.xy=s.y;}
                gl_Position.zw=vec2(values[1].x,s.x);
            }"#;
        let vertex = compile(src, true).unwrap();
        assert_eq!(
            vertex.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [1., 2., 3., 4.]
        );
        assert!(compile("struct S{float v[2];};void main(){S a,b;a=b;}", true).is_err());
        assert!(compile(
            "struct S{float v[2];};void main(){S a,b;bool c=a==b;}",
            true
        )
        .is_err());
    }

    #[test]
    fn webgl_rejects_loop_index_redeclarations_and_array_valued_conditionals() {
        for body in ["int i=0;", "{int i=0;}"] {
            let src = format!("void main(){{for(int i=0;i<2;i++){{{body}}}}}");
            assert_eq!(compile(&src, true).is_ok(), body.starts_with('{'));
        }
        assert!(compile(
            "struct S{bool a[2];};void main(){S a,b;S c=true?a:b;}",
            true
        )
        .is_err());
        assert!(compile("struct S{bool a;};void main(){S a,b;S c=true?a:b;}", true).is_ok());
    }

    #[test]
    fn webgl_helper_chains_constant_initializers_and_unused_inputs() {
        let mut src = String::from("float f0(){return 1.;}");
        for i in 1..=16 {
            src.push_str(&format!("float f{i}(){{return f{}();}}", i - 1));
        }
        src.push_str("void main(){gl_Position=vec4(f16());}");
        let vs = compile(&src, true).unwrap();
        assert_eq!(
            vs.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [1.; 4]
        );
        assert!(compile("int f(){return 1;}void main(){const int n=f();}", true).is_err());
        for value in ["vec4(1.)", "a"] {
            let fs = compile(
                &format!(
                    "precision mediump float;varying vec4 a;void main(){{gl_FragColor={value};}}"
                ),
                false,
            )
            .unwrap();
            assert_eq!(
                Program::link(vs.clone(), fs, &HashMap::new()).is_ok(),
                value != "a"
            );
        }
    }

    #[test]
    fn webgl_inactive_declarations_do_not_exhaust_shader_inputs() {
        let src = r#"attribute mat4 a,b,c; uniform mat4 data[32], unused;
        varying mat4 x,y,z;
        void main(){x=a;y=b;gl_Position=data[1]*vec4(1.);}"#;
        let vs = compile(src, true).unwrap();
        assert_eq!(vs.attributes.len(), 2);
        assert_eq!(vs.varyings.len(), 2);
        assert_eq!(vs.uniforms.len(), 32);
        assert!(compile(&src.replace("x=a;", "z=c;x=a;"), true).is_err());
    }

    #[test]
    fn webgl_vector_packing_limits_and_matrix_varying_interpolation() {
        for (ty, rows) in [
            ("mat2", 2),
            ("mat3", 3),
            ("mat4", 4),
            ("vec4", 1),
            ("float", 1),
        ] {
            for (qualifier, limit) in [("uniform", 128), ("varying", 8)] {
                for extra in [0, 1] {
                    let n = limit / rows + extra;
                    let src =
                        format!("{qualifier} {ty} a[{n}];void main(){{gl_Position=vec4(1.);}}");
                    assert_eq!(compile(&src, true).is_ok(), extra == 0, "{src}");
                }
            }
        }
        let vs = compile(
            "varying vec2 a[4], b[4]; varying mat3 m; varying float x;
            void main(){a[3]=vec2(1.);b[1]=vec2(2.);x=3.;m=mat3(4.);gl_Position=vec4(1.);}",
            true,
        )
        .unwrap();
        let fs = compile(
            "precision mediump float; varying float x;varying mat3 m;varying vec2 b[4],a[4];
            void main(){gl_FragColor=vec4(a[3].y,b[1].x,x,m[2][2]);}",
            false,
        )
        .unwrap();
        let program = Program::link(vs, fs, &HashMap::new()).unwrap();
        let mut regs = vec![];
        let tex = Textures::default();
        program
            .vertex
            .run(&[[0.; 4]; 8], &[], &tex, [0., 1.], &mut regs);
        let values = program.vertex.outputs(&regs);
        assert_eq!(
            program
                .fragment
                .run(&values, &[], &tex, [0., 1.], &mut regs),
            [1., 2., 3., 4.]
        );
        assert!(compile("varying vec2 a[8],b[8];void main(){}", true).is_ok());
        assert!(compile(
            "varying vec2 a[8],b[8]; varying float c;void main(){a[0]=b[0]=vec2(1.);c=2.;}",
            true
        )
        .is_err());
    }

    #[test]
    fn webgl_varying_arrays_link_in_element_order() {
        let vertex = compile(
            "varying float a[3];void main(){a[2]=3.;a[0]=1.;a[1]=2.;gl_Position=vec4(1.);}",
            true,
        )
        .unwrap();
        let fragment=compile("precision mediump float;varying float a[3];void main(){gl_FragColor=vec4(a[2],a[0],a[1],1.);}",false).unwrap();
        let short = compile(
            "precision mediump float;varying float a[2];void main(){gl_FragColor=vec4(a[0]);}",
            false,
        )
        .unwrap();
        assert!(Program::link(vertex.clone(), short, &HashMap::new()).is_err());
        let program = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        let mut regs = vec![];
        let textures = Textures::default();
        program
            .vertex
            .run(&[[0.; 4]; 8], &[], &textures, [0., 1.], &mut regs);
        let values = program.vertex.outputs(&regs);
        assert_eq!(
            program
                .fragment
                .run(&values, &[], &textures, [0., 1.], &mut regs),
            [3., 1., 2., 1.]
        );
        assert!(compile(
            "precision mediump float;varying float a[2];void main(){a[0]=1.;}",
            false
        )
        .is_err());
        assert!(compile("varying vec4 a[9];void main(){}", true).is_err());
    }

    #[test]
    fn webgl_global_writes_survive_parameter_and_branch_shadowing() {
        let src = r#"vec2 p;
        void add(inout vec2 q){p+=q;q=vec2(0.);}
        void forward(in vec2 p){if(true)add(p);}
        void main(){
            precision mediump float;
            float; float, x=1.;
            if(true)float x=2.;else float x=3.;
            vec2 v; v.x=v.y=x;
            forward(v);gl_Position=vec4(p,v);
        }"#;
        let shader = compile(src, true).unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [1.; 4]
        );
        assert!(compile("void main(){vec2 v;vec2 k=v.xx=vec2(0.);}", true).is_err());
    }

    #[test]
    fn webgl_local_structures_are_scoped_to_their_declaring_block() {
        let good="void main(){struct Inner{float x;};struct Outer{Inner y;};Outer a=Outer(Inner(1.));gl_Position=vec4(a.y.x);}";
        assert!(compile(good, true).is_ok());
        assert!(compile(
            "void main(){{struct Foo{float x;};}Foo a;gl_Position=vec4(a.x);}",
            true
        )
        .is_err());
        assert!(compile(
            "void f(){struct Foo{float x;};}void main(){f();Foo a;gl_Position=vec4(a.x);}",
            true
        )
        .is_err());
    }

    #[test]
    fn webgl_structure_fields_follow_branch_selection_and_uniform_paths() {
        let source = "struct Inner { vec4 color; }; struct Outer { Inner item; float weight; };
            uniform Outer u;
            void main(){
                Inner(vec4(0.));
                Outer v=Outer(Inner(vec4(1.)),0.5);
                if (u.weight>0.) { v.item.color.yz=u.item.color.xy; }
                else { v.item.color.w=0.; }
                gl_Position=v.item.color*v.weight;
            }";
        let vertex = compile(source, true).unwrap();
        let fragment = compile(
            "precision mediump float; void main(){ gl_FragColor=vec4(1.); }",
            false,
        )
        .unwrap();
        let mut program = Program::link(vertex, fragment, &HashMap::new()).unwrap();
        assert_eq!(program.uniforms[0].name, "u.item.color");
        assert_eq!(program.uniforms[1].name, "u.weight");
        program.data[0][..2].copy_from_slice(&[0.25, 0.5]);
        for (weight, expected) in [(1., [0.5, 0.125, 0.25, 0.5]), (0., [0.5, 0.5, 0.5, 0.])] {
            program.data[1][0] = weight;
            assert_eq!(
                program.vertex.run(
                    &[[0.; 4]; 8],
                    &program.data,
                    &Textures::default(),
                    [0., 1.],
                    &mut vec![]
                ),
                expected
            );
        }
        for invalid in [
            "u.item.color=vec4(0.);",
            "v.item.color=1.;",
            "v.unknown=1.;",
            "v.item=Inner(0.);",
        ] {
            assert!(compile(&source.replace("v.item.color.w=0.;", invalid), true).is_err());
        }
    }

    #[test]
    fn webgl_structure_nesting_limit_counts_the_outer_record() {
        let mut declarations = "struct T1 {vec4 value;};".to_string();
        for n in 2..=5 {
            declarations.push_str(&format!("struct T{n} {{ T{} value; }};", n - 1));
            let shader = format!(
                "{declarations} uniform T{n} u; void main(){{gl_Position=u{};}}",
                ".value".repeat(n)
            );
            assert_eq!(compile(&shader, true).is_ok(), n <= 4);
        }
    }

    #[test]
    fn webgl_validates_names_in_all_declaration_positions() {
        for declaration in [
            "attribute float while;",
            "uniform float a__b;",
            "uniform float webgl_private;",
            "struct enum {float x;};",
            "struct S {float sampler3D;};",
            "float cast(){return 1.;}",
            "float f(float gl_test){return gl_test;}",
            "float f(float n,int n){return 1.;}",
        ] {
            assert!(
                compile(
                    &format!("{declaration} void main(){{gl_Position=vec4(1.);}}"),
                    true
                )
                .is_err(),
                "{declaration}"
            );
        }
        assert!(compile("struct Buffer {vec4 Buffer;}; void main(){Buffer b; b.Buffer=vec4(1.);gl_Position=b.Buffer;}",true).is_ok());
    }

    #[test]
    fn webgl_builtin_overloads_and_stage_restrictions() {
        for call in [
            "mix(vec3(1.),vec3(0.),0.5)",
            "dot(1.,2.)",
            "lessThan(ivec2(0),ivec2(1))",
            "step(0.,vec3(1.))",
        ] {
            assert!(
                compile(
                    &format!("void main(){{gl_Position=vec4(float(({call})));}}"),
                    true
                )
                .is_ok(),
                "{call}"
            );
        }
        for bad in [
            "dot(vec3(1.),vec2(0.))",
            "any(vec2(0.))",
            "lessThan(bvec2(true),bvec2(false))",
            "min(1.,vec2(1.))",
            "matrixCompMult(vec2(1.),vec2(1.))",
            "sin(1)",
            "normalize(mat2(1.))",
            "texture2D(s,vec2(0.),1.)",
            "texture2DProj(s,vec2(0.))",
        ] {
            assert!(
                compile(
                    &format!("uniform sampler2D s; void main(){{gl_Position=vec4({bad});}}"),
                    true
                )
                .is_err(),
                "{bad}"
            );
        }
        assert!(compile("precision mediump float;uniform sampler2D s;void main(){gl_FragColor=texture2DLod(s,vec2(0.),0.);}",false).is_err());
    }

    #[test]
    fn webgl_constant_fragment_analysis_tracks_discard_and_coordinates() {
        for (body, constant) in [
            ("gl_FragColor=vec4(1.);", true),
            ("gl_FragColor=vec4(gl_FragCoord.x);", false),
            (
                "gl_FragColor=vec4(1.);if(gl_FragCoord.x<2.) discard;",
                false,
            ),
            ("gl_FragColor=gl_FrontFacing?vec4(1.):vec4(0.);", false),
            ("gl_FragColor=vec4(1.);discard;", true),
        ] {
            let shader = compile(
                &format!("precision mediump float;void main(){{{body}}}"),
                false,
            )
            .unwrap();
            assert_eq!(
                shader.constant_across_draw(&[], &Textures::default()),
                constant,
                "{body}"
            );
        }
    }

    #[test]
    fn webgl_fragment_expressions_and_component_writes() {
        let frag=compile("precision mediump float; void main(){vec4 v=vec4(1.0);v.xy=vec2(0.2,0.4);v.a*=0.5;gl_FragData[0]=v.a>0.0?v.yxzw:vec4(0.0);}",false).unwrap();
        let color = frag.run(
            &[[0.; 4]; 8],
            &[],
            &Textures::default(),
            [0., 1.],
            &mut vec![],
        );
        assert_eq!(color, [0.4, 0.2, 1., 0.5]);
    }

    #[test]
    fn webgl_bad_swizzles_nested_expressions_and_link_failures() {
        for source in [
            "void main(){gl_Position=vec2(1.0).zzzz;}",
            "void main(){vec4 v; v.xx=vec2(0.);gl_Position=v;}",
            "void main(){gl_Position=vec4(1.,2.);}",
            "void main(){gl_Position=missing;}",
        ] {
            assert!(compile(source, true).is_err(), "{source}")
        }
        let nested = format!(
            "void main(){{gl_Position={}vec4(1.){};}}",
            "(".repeat(500),
            ")".repeat(500)
        );
        assert!(compile(&nested, true).is_err());
        let v = compile(
            "varying vec2 x;void main(){x=vec2(0.);gl_Position=vec4(1.);}",
            true,
        )
        .unwrap();
        let f = compile(
            "precision mediump float; varying vec4 x;void main(){gl_FragColor=x;}",
            false,
        )
        .unwrap();
        assert!(Program::link(v, f, &HashMap::new()).is_err());
    }
    #[test]
    fn webgl_arithmetic_requires_matching_components_and_matrix_dimensions() {
        for op in ["+", "-", "*", "/"] {
            for ty in ["vec2", "vec3", "vec4", "mat2", "mat3", "mat4"] {
                assert!(
                    compile(&format!("void main(){{{ty} v={ty}(1.);v=v{op}1;}}"), true).is_err()
                );
                assert!(
                    compile(&format!("void main(){{{ty} v={ty}(1.);v{op}=1;}}"), true).is_err()
                );
            }
        }
        for bad in [
            "mat2 m=mat2(mat2(1.),1.);",
            "float a=vec2(1.)[2];",
            "float _webgl_name=1.;",
            "bool b=1&&2;",
        ] {
            assert!(
                compile(&format!("void main(){{{bad}}}"), true).is_err(),
                "{bad}"
            );
        }
        let shader=compile("void main(){mat2 m=mat2(mat3(1.,2.,3.,4.,5.,6.,7.,8.,9.)); mat3 n=mat3(m); ivec2 i=ivec2(4,6); i.y+=1; gl_Position=vec4(n[1].xy,n[2].z,float(i.y));}",true).unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [4., 5., 1., 7.]
        );
    }
    #[test]
    fn webgl_declarations_and_unused_functions_are_checked() {
        for src in [
            "attribute int i;",
            "varying bool b;",
            "int n=08;",
            "void f(){break;}",
            "void f(){return 1.;}",
            "float f(){return;}",
            "void f(){uniform float u;}",
            "int f(const int n){int a[n];return 1;}",
            "void f();void f();",
            "float sin(float x){return x;}",
            "void f(int a);float f;",
            "void f(){x=1.;}float x;",
        ] {
            assert!(
                compile(&format!("{src}void main(){{gl_Position=vec4(1.);}}"), true).is_err(),
                "{src}"
            );
        }
        assert!(compile(
            "void f(){gl_FragData[0]=vec4(1.);}void main(){gl_FragColor=vec4(1.);}",
            false
        )
        .is_err());
        let shader=compile("struct S{int v;};void main(){int S=S(0173).v;for(int S=0;S<3;S++){}float a[int(max(2.,1.))];a[0]=a[1]=1.;gl_Position=vec4(float(S),a[0],a[1],0.);}",true).unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [123., 1., 1., 0.]
        );
    }

    #[test]
    fn webgl_nested_writes_preserve_postfix_values_and_other_matrix_lanes() {
        let src = r#"void main(){
            struct Record { mat2 m; } a[2];
            a[1].m=mat2(2.);
            float before=a[1].m[0][0]++;
            a[1].m[1].yx+=vec2(3.,4.);
            gl_Position=vec4(before,a[1].m[0][0],a[1].m[1]);
        }"#;
        let s = compile(src, true).unwrap();
        assert_eq!(
            s.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [2., 3., 4., 5.]
        );
    }

    #[test]
    fn webgl_local_array_updates_and_dynamic_indexing() {
        let src = r#"attribute float index;
        void main(){
            float a[3];
            for(int i=0;i<3;i++){a[i]=float(i);}
            int j=int(index);
            if(j==1){a[j]=0.25;}
            gl_Position=vec4(a[j],a[0],a[2],1.);
        }"#;
        let s = compile(src, true).unwrap();
        assert_eq!(
            s.run(
                &[[1.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [0.25, 0., 2., 1.]
        );
        for body in ["a[2]=1.;", "a[-1]=1.;", "float x=a[-1];"] {
            assert!(compile(&format!("void main(){{float a[2];{body}}}"), true).is_err());
        }
        for body in [
            "int j=0; a[j]=1.;",
            "float x=a[int(gl_FragCoord.x)];",
            "float x=b[int(gl_FragCoord.y)];",
            "float x=b[2];",
        ] {
            assert!(compile(&format!("precision mediump float;uniform float b[2];void main(){{float a[2];{body}}}"),false).is_err(),"{body}");
        }
        assert!(compile("precision mediump float;void main(){float a[3];for(int i=0;i<3;i++){a[i]=float(i);}const int j=1;gl_FragColor=vec4(a[j+1]);}",false).is_ok());
    }
    #[test]
    fn webgl_fragment_loop_work_tracks_branches_and_discard() {
        let shader = compile(
            "precision mediump float;void main(){
            float n=0.;
            if(gl_FragCoord.x<2.){
                for(int i=0;i<256;i++){
                    n+=1.;
                    if(gl_FragCoord.y<2.)discard;
                }
            }
            gl_FragColor=vec4(n);
        }",
            false,
        )
        .unwrap();
        let mut regs = vec![];
        for (x, y, discard, expected) in [
            (1., 1., true, 1.),
            (2., 1., false, 0.),
            (1., 2., false, 256.),
        ] {
            let (color, work) = shader.evaluate(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                Fragment {
                    coord: [x, y, 0., 1.],
                    depth_range: [0., 1.],
                    front: true,
                    point: [0.; 2],
                },
                &mut regs,
                &[[[0.; 4]; 2]; 8],
            );
            assert_eq!(shader.discarded(&regs), discard);
            if !discard {
                assert_eq!(color, [expected; 4]);
            }
            assert_eq!(
                work,
                if expected == 256. {
                    shader.cost()
                } else {
                    shader.code.len()
                }
            );
        }
    }
    #[test]
    fn webgl_function_outputs_copy_back_to_indexed_elements_and_swizzles() {
        let src = r#"void write(inout float x, out vec2 y){ x+=2.; y=vec2(4.,5.); }
            void main(){ float a[2]; a[0]=1.; int i=0; vec2 b;
                write(a[i++],b.yx); gl_Position=vec4(a[0],float(i),b); }"#;
        let s = compile(src, true).unwrap();
        assert_eq!(
            s.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [3., 1., 5., 4.]
        );
    }

    #[test]
    fn webgl_function_array_copy_in_and_out() {
        let shader = compile(
            r#"precision mediump float;
            float global = 0.0;
            void set(out float a[2], const in float x);
            float update(inout float a[2], float x) {
                float previous=a[1];
                set(a,x);
                a[1]+=previous;
                x=0.0;
                return previous;
            }
            void main(){
                float a[2];
                float x=0.25, y=0.5;
                set(a,y);
                float old=update(a,x);
                gl_FragColor=vec4(a[0],a[1],old,global+x);
            }
            void set(out float a[2], const in float x){
                a[0]=x;
                a[1]=x;
                global+=x;
            }"#,
            false,
        )
        .unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [0.25, 0.75, 0.5, 1.]
        );
    }

    #[test]
    fn webgl_function_record_and_matrix_outputs() {
        let shader = compile(
            r#"precision mediump float;
            struct Pair {float a; float b;};
            void fill(out mat2 m, inout Pair p, bool stop){
                m[0][1]=p.a;
                p.b+=p.a;
                if(stop) return;
                p.a=0.0;
                m[0][1]=0.0;
            }
            void main(){
                Pair p=Pair(0.25,0.5);
                mat2 m;
                fill(m,p,true);
                gl_FragColor=vec4(m[0][1],p.b,p.a,float(p==Pair(0.25,0.75)));
            }"#,
            false,
        )
        .unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [0.25, 0.75, 0.25, 1.]
        );
    }

    #[test]
    fn webgl_function_parameter_validation() {
        for source in [
            "void f(out float a){} void main(){f(1.0);}",
            "void f(inout float a){} void main(){float b; f(b+1.0);}",
            "void f(const out float a){} void main(){}",
            "void f(out float a); void f(in float a){} void main(){}",
            "void f(in float a[2]){} void main(){float x[3]; f(x);}",
            "void f(in float a[2]){} void main(){float x; f(x);}",
            "void f(const in float a){a=1.0;} void main(){f(1.0);}",
            "uniform float x; void f(out float a){} void main(){f(x);}",
            "void f(out float a){} void main(){const float x=1.; f(x);}",
            "void f(){} void main(){float x=f();}",
            "void f(){x=0.;} void main(){float x; f();}",
        ] {
            assert!(compile(source, true).is_err(), "{source}");
        }
    }

    #[test]
    fn webgl_forward_function_declarations() {
        let shader = compile(
            "precision mediump float;
            float f(in mediump float); float f(int);
            void main(){ gl_FragColor=vec4(f(0.5), f(1), 0., 1.); }
            float f(float x){ return x; }
            float f(int i){ return 0.25; }",
            false,
        )
        .unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [0.5, 0.25, 0., 1.]
        );
        for src in [
            "void main(){float x=f();} float f(){return 1.;}",
            "float f(); void main(){float x=f();}",
            "float f(); void main(){} int f(){return 1;}",
            "void main(){} void main(){}",
            "void main(){} float f(){return 1.;} float f(){return 2.;}",
        ] {
            assert!(compile(src, true).is_err(), "{src}");
        }
    }
    #[test]
    fn webgl_function_overloads_and_early_returns() {
        let src = r#"precision mediump float;
            float get(float x){if(x>0.0)return x; return 0.0;}
            float get(int x){return 0.25;}
            void main(){
                gl_FragColor=vec4(get(0.5),get(1),get(-1.0),1.);
                if(true) return;
                gl_FragColor=vec4(0.);
            }"#;
        let shader = compile(src, false).unwrap();
        assert_eq!(
            shader.run(
                &[[0.; 4]; 8],
                &[],
                &Textures::default(),
                [0., 1.],
                &mut vec![]
            ),
            [0.5, 0.25, 0., 1.]
        );
        assert!(compile(
            "float f(float x){return f(x);} void main(){gl_Position=vec4(f(0.));}",
            true
        )
        .is_err());
    }
    #[test]
    fn webgl_preprocessing_validates_active_tokens_and_numeric_literals() {
        let src="#if 0\n$ 一些注释\n#endif\n#define TEST 0x1F\nvoid main(){float a=1E100;int b=TEST;gl_Position=vec4(float(b));}";
        assert!(compile(src, true).is_ok());
        assert!(compile("#if 0\n#error no\n#elif __VERSION__ == 100 && defined GL_ES\nvoid main(){}\n#else\n#error no\n#endif",true).is_ok());
        assert!(compile(&src.replace("#if 0", "#if 1"), true).is_err());
        assert!(compile(&src.replace("#if 0", "#if UNKNOWN"), true).is_err());
        assert!(compile(
            &format!("#define A {}\nvoid main(){{}}", "x".repeat(257)),
            true
        )
        .is_err());
        assert!(compile("void main(){} // continued\\\nignored text", true).is_ok());
    }

    #[test]
    fn webgl_shader_conditionals_functions_loops_and_uniform_arrays() {
        let source = r#"
#ifdef GL_ES
precision mediump float;
#endif
uniform vec4 colors[2];
bool visible(float alpha){return alpha>0.0;}
void main(){
    vec4 sum=vec4(0.0);
    for(int i=0;i<2;i++){sum+=colors[i];}
    if(visible(sum.a)){gl_FragColor=sum;}else{discard;}
}
"#;
        let v = compile("void main(){gl_Position=vec4(0.,0.,0.,1.);}", true).unwrap();
        let p = Program::link(v, compile(source, false).unwrap(), &HashMap::new()).unwrap();
        let mut regs = vec![];
        let mut data = [[0.; 16]; 2];
        let run = |data: &[Data], regs: &mut Vec<Data>| {
            p.fragment
                .run(&[[0.; 4]; 8], data, &Textures::default(), [0., 1.], regs)
        };
        run(&data, &mut regs);
        assert!(p.fragment.discarded(&regs));
        data[0][0] = 0.25;
        data[1][3] = 1.;
        assert_eq!(run(&data, &mut regs), [0.25, 0., 0., 1.]);
        assert!(!p.fragment.discarded(&regs));
    }
}
