use super::*;

impl Compiler<'_> {
    fn field_offset(&mut self, offset: usize, field: usize) -> Result<usize> {
        if field == 0 {
            return Ok(offset);
        }
        let delta = self.literal(INT, field as f64)?;
        let dst = self.alloc(INT)?.start;
        self.code.push(Op::Binary(dst, "+", offset, delta.start));
        Ok(dst)
    }
    fn store(&mut self, place: Option<Place>, v: Value) -> Result<()> {
        match place.ok_or("Expected writable expression")? {
            Place::Swizzle(channels) => {
                for (i, dst) in channels.iter().take(v.ty.width).enumerate() {
                    self.code.push(Op::Copy(*dst, v.start + i, 1));
                }
            }
            Place::Direct(dst) => self.copy(dst, v)?,
            Place::Indexed(base, offset) => self.code.push(Op::Store {
                base,
                offset,
                part: v,
            }),
            Place::IndexedSwizzle(base, offset, channels) => {
                for (i, &channel) in channels.iter().take(v.ty.width).enumerate() {
                    let offset = self.field_offset(offset, channel)?;
                    let part = Value {
                        start: v.start + i,
                        ty: scalar(v.ty.kind),
                    };
                    self.code.push(Op::Store { base, offset, part });
                }
            }
        }
        Ok(())
    }
    fn literal(&mut self, ty: Ty, n: f64) -> Result<Value> {
        let v = self.alloc(ty)?;
        self.code.push(Op::Literal(v.start, n));
        Ok(v)
    }
    fn unary(&mut self, op: &'static str, x: Value) -> Result<Value> {
        if x.ty.record.is_some()
            || x.ty.sampler.is_some()
            || x.ty.count.is_some()
            || x.ty == VOID
            || (op == "!") != (x.ty.kind == Kind::Bool)
        {
            return Err("Invalid unary operand");
        }
        let dst = self.alloc(x.ty)?;
        for i in 0..x.ty.len() {
            self.code.push(Op::Unary(dst.start + i, op, x.start + i));
            if matches!(x.ty.kind, Kind::Int | Kind::Uint) {
                self.code
                    .push(Op::Cast(dst.start + i, dst.start + i, x.ty.kind));
            }
        }
        Ok(dst)
    }
    fn binary(&mut self, op: &'static str, a: Value, b: Value) -> Result<Value> {
        let shift = matches!(op, "<<" | ">>");
        let integer = matches!(a.ty.kind, Kind::Int | Kind::Uint);
        if matches!(op, "%" | "&" | "|" | "^" | "<<" | ">>")
            && (!self.es3 || !integer || !matches!(b.ty.kind, Kind::Int | Kind::Uint))
        {
            return Err("Expected integer operands");
        }
        if shift && b.ty.width != 1 && a.ty.width != b.ty.width {
            return Err("Invalid shift operand width");
        }
        if !shift && a.ty.kind != b.ty.kind
            || a.ty == VOID
            || b.ty == VOID
            || a.ty.sampler.is_some()
            || b.ty.sampler.is_some()
        {
            return Err("Invalid operand types");
        }
        if matches!(op, "==" | "!=") {
            if a.ty != b.ty
                || self.records.opaque(a.ty)
                || (!self.es3 && (a.ty.count.is_some() || self.records.contains_array(a.ty)))
            {
                return Err("Mismatched equality types");
            }
            let dst = self.alloc(BOOL)?;
            let mut exits = Vec::new();
            for i in 0..a.ty.len() {
                self.code
                    .push(Op::Binary(dst.start, op, a.start + i, b.start + i));
                exits.push(self.jump(Op::Branch(dst.start, op == "!=", 0)));
            }
            for at in exits {
                self.patch(at)
            }
            return Ok(dst);
        }
        if a.ty.record.is_some() || b.ty.record.is_some() {
            return Err("Invalid structure operands");
        }
        // Matrices are flattened in column-major order. A left vector
        // behaves as one row and a right vector as one column.
        if op == "*" && (a.ty.cols > 1 || b.ty.cols > 1) && a.ty.width > 1 && b.ty.width > 1 {
            let rows = if a.ty.cols > 1 {
                a.ty.width / a.ty.cols
            } else {
                1
            };
            let cols = b.ty.cols;
            let shared = a.ty.width / rows;
            if a.ty.count.is_some() || b.ty.count.is_some() || shared != b.ty.width / cols {
                return Err("Incompatible matrix product");
            }
            let dst = self.alloc(Ty {
                width: rows * cols,
                cols: if rows == 1 { 1 } else { cols },
                ..FLOAT
            })?;
            self.code.push(Op::Product {
                dst: dst.start,
                left: a,
                right: b,
                rows,
                cols,
                shared,
            });
            return Ok(dst);
        }
        let comparison = matches!(op, "<" | ">" | "<=" | ">=");
        if a.ty.count.is_some()
            || b.ty.count.is_some()
            || a.ty.kind == Kind::Bool
            || (comparison && (a.ty.width != 1 || b.ty.width != 1))
            || (!shift && a.ty.width != 1 && b.ty.width != 1 && a.ty != b.ty)
        {
            return Err("Invalid arithmetic operands");
        }
        let ty = if comparison {
            BOOL
        } else if shift || a.ty.width > 1 {
            a.ty
        } else {
            b.ty
        };
        let dst = self.alloc(ty)?;
        for i in 0..ty.width {
            if integer && !comparison {
                self.code.push(Op::Integer(
                    dst.start + i,
                    op,
                    a.start + i % a.ty.width,
                    b.start + i % b.ty.width,
                    ty.kind,
                ));
                continue;
            }
            self.code.push(Op::Binary(
                dst.start + i,
                op,
                a.start + i % a.ty.width,
                b.start + i % b.ty.width,
            ));
            if !comparison {
                self.code
                    .push(Op::Cast(dst.start + i, dst.start + i, ty.kind));
            }
        }
        Ok(dst)
    }
    fn increment(&mut self, x: Term, add: bool, post: bool) -> Result<Term> {
        let one = self.literal(scalar(x.value.ty.kind), 1.)?;
        let value = self.binary(if add { "+" } else { "-" }, x.value, one)?;
        self.store(x.place, value)?;
        Ok(if post { x.value } else { value }.into())
    }
    fn array_constructor(&mut self, element: Ty, depth: usize) -> Result<Value> {
        let count = if Self::take_inferred_extent(&mut self.t)? {
            None
        } else {
            Some(self.constant_extent(depth + 1)?)
        };
        self.t.expect("(")?;
        let mut parts = Vec::new();
        loop {
            let part = self.expr(1, depth + 1)?.value;
            if part.ty != element || parts.len() >= 64 || self.records.opaque(element) {
                return Err("Invalid array constructor element");
            }
            let saved = self.alloc(element)?;
            self.copy(saved, part)?;
            parts.push(saved);
            if self.t.peek()? != "," {
                break;
            }
            self.t.next()?;
        }
        self.t.expect(")")?;
        if count.is_some_and(|n| n != parts.len()) {
            return Err("Incorrect array length");
        }
        let dst = self.alloc(Ty {
            count: Some(parts.len()),
            ..element
        })?;
        for (i, part) in parts.into_iter().enumerate() {
            self.code.push(Op::Copy(
                dst.start + i * element.width,
                part.start,
                element.width,
            ));
        }
        Ok(dst)
    }
    fn constructor(&mut self, ty: Ty, depth: usize) -> Result<Value> {
        self.t.expect("(")?;
        let dst = self.alloc(ty)?;
        let mut n = 0;
        loop {
            let part = self.expr(1, depth + 1)?.value;
            if ty.cols > 1 && ty.count.is_none() && part.ty.cols > 1 && part.ty.count.is_none() {
                if n != 0 {
                    return Err("Invalid matrix constructor");
                }
                let rows = ty.width / ty.cols;
                let old_rows = part.ty.width / part.ty.cols;
                for i in 0..ty.width {
                    let (c, r) = (i / rows, i % rows);
                    self.code.push(if c < part.ty.cols && r < old_rows {
                        Op::Copy(dst.start + i, part.start + c * old_rows + r, 1)
                    } else {
                        Op::Literal(dst.start + i, f64::from(c == r))
                    });
                }
                self.t.expect(")")?;
                return Ok(dst);
            }
            if part.ty.record.is_some()
                || part.ty.sampler.is_some()
                || part.ty == VOID
                || part.ty.count.is_some()
                || n >= ty.len()
            {
                return Err("Invalid constructor argument");
            }
            if ty.count.is_some()
                && (ty.width != part.ty.width || ty.kind != part.ty.kind || ty.cols != part.ty.cols)
            {
                return Err("Invalid array element");
            }
            for i in 0..part.ty.width.min(ty.len() - n) {
                let cast =
                    if part.ty.kind == Kind::Float && matches!(ty.kind, Kind::Int | Kind::Uint) {
                        Op::FloatToInteger
                    } else {
                        Op::Cast
                    };
                self.code.push(cast(dst.start + n, part.start + i, ty.kind));
                n += 1;
            }
            if self.t.peek()? != "," {
                break;
            }
            self.t.next()?;
        }
        self.t.expect(")")?;
        if n == 1 && ty.count.is_none() {
            for i in 1..ty.width {
                let rows = ty.width / ty.cols;
                self.code.push(if ty.cols == 1 || i / rows == i % rows {
                    Op::Copy(dst.start + i, dst.start, 1)
                } else {
                    Op::Literal(dst.start + i, 0.)
                });
            }
        } else if n != ty.len() {
            return Err("Incomplete constructor");
        }
        Ok(dst)
    }
    fn call(&mut self, name: &str, depth: usize) -> Result<Value> {
        self.t.expect("(")?;
        if !self.functions.contains_key(name) && super::super::textures::builtin(name) {
            return self.texture(name, depth);
        }
        if self.functions.contains_key(name) {
            // Arguments are evaluated into temporaries before entering the
            // callee, including nested calls to the same nonrecursive function.
            let mut args = Vec::new();
            while self.t.peek()? != ")" {
                if !args.is_empty() {
                    self.t.expect(",")?;
                }
                args.push(self.expr(1, depth + 1)?);
            }
            self.t.expect(")")?;
            let f = self.functions[name]
                .iter()
                .find(|candidate| {
                    candidate
                        .params
                        .iter()
                        .map(|p| p.0.ty)
                        .eq(args.iter().map(|a| a.value.ty))
                })
                .cloned()
                .ok_or("No matching function overload")?;
            for (&(param, mode), arg) in f.params.iter().zip(&args) {
                if param.ty != arg.value.ty {
                    return Err("Function argument type mismatch");
                }
                if mode != Mode::Out {
                    self.copy(param, arg.value)?;
                }
            }
            // Propagate only the selected overload’s input dependencies.
            self.vertex_reads.extend(f.vertex_reads);
            self.code.push(Op::Call(f.entry));
            for ((param, mode), arg) in f.params.into_iter().zip(args) {
                if mode != Mode::In {
                    self.store(arg.place, param)?;
                }
            }
            let value = self.alloc(f.result.ty)?;
            self.copy(value, f.result)?;
            return Ok(value);
        }
        let x = self.expr(1, depth + 1)?.value;
        if x.ty.record.is_some() {
            return Err("Unexpected structure argument");
        }
        if let Some((format, unpack)) = Packing::builtin(name) {
            let pair = Ty { width: 2, ..FLOAT };
            let word = scalar(Kind::Uint);
            if !self.es3 || x.ty != if unpack { word } else { pair } {
                return Err("Invalid packing argument");
            }
            self.t.expect(")")?;
            let dst = self.alloc(if unpack { pair } else { word })?;
            self.code.push(if unpack {
                Op::Unpack(format, dst.start, x.start)
            } else {
                Op::Pack(format, dst.start, x.start)
            });
            return Ok(dst);
        }
        let result = match name {
            "floatBitsToUint" | "floatBitsToInt" | "uintBitsToFloat" | "intBitsToFloat"
                if self.es3 =>
            {
                let (from, to) = match name {
                    "floatBitsToUint" => (Kind::Float, Kind::Uint),
                    "floatBitsToInt" => (Kind::Float, Kind::Int),
                    "uintBitsToFloat" => (Kind::Uint, Kind::Float),
                    _ => (Kind::Int, Kind::Float),
                };
                if x.ty.kind != from || x.ty.count.is_some() || x.ty.cols != 1 {
                    return Err("Invalid bit conversion");
                }
                let dst = self.alloc(Ty { kind: to, ..x.ty })?;
                self.code.push(Op::Reinterpret(dst, x));
                dst
            }
            "dFdx" | "dFdy" | "fwidth" => {
                if !self.fragment
                    || x.ty.kind != Kind::Float
                    || x.ty.count.is_some()
                    || x.ty.cols > 1
                {
                    return Err("Invalid derivative operand");
                }
                let dst = self.alloc(x.ty)?;
                self.code.push(Op::Derivative(
                    dst,
                    x,
                    match name {
                        "dFdx" => 0,
                        "dFdy" => 1,
                        _ => 2,
                    },
                ));
                dst
            }
            "normalize" | "dot" | "cross" | "faceforward" | "reflect" | "refract" => {
                let op = match name {
                    "normalize" => Geometry::Normalize,
                    "dot" => Geometry::Dot,
                    "cross" => Geometry::Cross,
                    "faceforward" => Geometry::FaceForward,
                    "reflect" => Geometry::Reflect,
                    _ => Geometry::Refract,
                };
                let y = if name == "normalize" {
                    x
                } else {
                    self.t.expect(",")?;
                    self.expr(1, depth + 1)?.value
                };
                let z = if matches!(name, "refract" | "faceforward") {
                    self.t.expect(",")?;
                    self.expr(1, depth + 1)?.value
                } else {
                    x
                };
                if x.ty.kind != Kind::Float
                    || x.ty.cols != 1
                    || x.ty.count.is_some()
                    || x.ty != y.ty
                    || z.ty != if name == "refract" { FLOAT } else { x.ty }
                    || (name == "cross" && x.ty.width != 3)
                {
                    return Err("Invalid geometric arguments");
                }
                let dst = self.alloc(if name == "dot" { FLOAT } else { x.ty })?;
                self.code.push(Op::Geometry(op, dst, x, y, z));
                dst
            }
            "isnan" | "isinf" if self.es3 => {
                if x.ty.kind != Kind::Float || x.ty.cols != 1 || x.ty.count.is_some() {
                    return Err("Expected float scalar or vector");
                }
                let dst = self.alloc(Ty {
                    kind: Kind::Bool,
                    ..x.ty
                })?;
                let op = if name == "isnan" {
                    super::super::math::Op::IsNan
                } else {
                    super::super::math::Op::IsInf
                };
                for i in 0..x.ty.width {
                    self.code
                        .push(Op::Math(dst.start + i, op, [x.start + i, 0, 0]));
                }
                dst
            }
            "abs" if self.es3 && x.ty.kind == Kind::Int => self.unary("abs", x)?,
            "trunc" if self.es3 => self.unary("trunc", x)?,
            "modf" if self.es3 => {
                self.t.expect(",")?;
                let out = self.expr(1, depth + 1)?;
                if x.ty != out.value.ty || x.ty.kind != Kind::Float {
                    return Err("Invalid modf arguments");
                }
                let integral = self.unary("trunc", x)?;
                self.store(out.place, integral)?;
                self.binary("-", x, integral)?
            }
            "any" | "all" | "not" => {
                if x.ty.kind != Kind::Bool || x.ty.count.is_some() || x.ty.width < 2 {
                    return Err("Expected boolean vector");
                }
                if name == "not" {
                    self.unary("!", x)?
                } else {
                    let result = self.literal(BOOL, f64::from(name == "all"))?;
                    let mut exits = Vec::new();
                    for i in 0..x.ty.width {
                        self.code.push(Op::Copy(result.start, x.start + i, 1));
                        exits.push(self.jump(Op::Branch(result.start, name == "any", 0)));
                    }
                    for at in exits {
                        self.patch(at);
                    }
                    result
                }
            }
            "equal" | "notEqual" | "lessThan" | "greaterThan" | "lessThanEqual"
            | "greaterThanEqual" => {
                self.t.expect(",")?;
                let y = self.expr(1, depth + 1)?.value;
                let op = match name {
                    "equal" => "==",
                    "notEqual" => "!=",
                    "lessThan" => "<",
                    "greaterThan" => ">",
                    "lessThanEqual" => "<=",
                    _ => ">=",
                };
                if x.ty != y.ty
                    || x.ty.width < 2
                    || x.ty.count.is_some()
                    || x.ty.cols != 1
                    || (x.ty.kind == Kind::Bool && !matches!(op, "==" | "!="))
                {
                    return Err("Invalid vector comparison");
                }
                let dst = self.alloc(Ty {
                    kind: Kind::Bool,
                    ..x.ty
                })?;
                for i in 0..x.ty.width {
                    self.code
                        .push(Op::Binary(dst.start + i, op, x.start + i, y.start + i));
                }
                dst
            }
            "inverse" | "transpose" | "determinant" if self.es3 => {
                use super::super::math::Op as Math;
                let cols = x.ty.cols;
                let rows = x.ty.width / cols;
                if cols < 2 || x.ty.count.is_some() || name != "transpose" && cols != rows {
                    return Err("Invalid matrix argument");
                }
                let ty = match name {
                    "determinant" => FLOAT,
                    "transpose" => Ty { cols: rows, ..x.ty },
                    _ => x.ty,
                };
                let dst = self.alloc(ty)?;
                for i in 0..ty.width {
                    let out = dst.start + i;
                    self.code.push(match name {
                        "transpose" => Op::Copy(out, x.start + (i % cols) * rows + i / cols, 1),
                        "inverse" => Op::MatrixMath(out, Math::Inverse(cols, i), x.start),
                        _ => Op::MatrixMath(out, Math::Determinant(cols), x.start),
                    });
                }
                dst
            }
            "outerProduct" if self.es3 => {
                self.t.expect(",")?;
                let y = self.expr(1, depth + 1)?.value;
                if [x.ty, y.ty].iter().any(|ty| {
                    ty.kind != Kind::Float
                        || ty.cols != 1
                        || ty.count.is_some()
                        || ty.record.is_some()
                        || !(2..=4).contains(&ty.width)
                }) {
                    return Err("Expected two floating-point vectors");
                }
                let rows = x.ty.width;
                let cols = y.ty.width;
                let dst = self.alloc(Ty {
                    cols,
                    width: rows * cols,
                    ..FLOAT
                })?;
                for c in 0..cols {
                    for r in 0..rows {
                        let out = dst.start + c * rows + r;
                        self.code
                            .push(Op::Binary(out, "*", x.start + r, y.start + c));
                        self.code.push(Op::Cast(out, out, Kind::Float));
                    }
                }
                dst
            }
            "matrixCompMult" => {
                self.t.expect(",")?;
                let y = self.expr(1, depth + 1)?.value;
                if x.ty.cols == 1 || x.ty.count.is_some() || x.ty != y.ty {
                    return Err("Expected matching matrices");
                }
                let dst = self.alloc(x.ty)?;
                for i in 0..x.ty.width {
                    self.code
                        .push(Op::Binary(dst.start + i, "*", x.start + i, y.start + i));
                    self.code
                        .push(Op::Cast(dst.start + i, dst.start + i, Kind::Float));
                }
                dst
            }
            "distance" | "length" => {
                if x.ty.kind != Kind::Float || x.ty.count.is_some() || x.ty.cols > 1 {
                    return Err("Expected float vector");
                }
                let v = if name == "distance" {
                    self.t.expect(",")?;
                    let y = self.expr(1, depth + 1)?.value;
                    if x.ty != y.ty {
                        return Err("Vector widths differ");
                    }
                    self.binary("-", x, y)?
                } else {
                    x
                };
                let squares = self.binary("*", v, v)?;
                let sum = self.literal(FLOAT, 0.)?;
                for i in 0..v.ty.width {
                    self.code
                        .push(Op::Binary(sum.start, "+", sum.start, squares.start + i));
                }
                self.unary("sqrt", sum)?
            }
            _ => {
                let op = super::super::math::Op::named(name, self.es3).ok_or("Unknown function")?;
                let mut args = vec![x];
                while self.t.peek()? == "," && args.len() < 3 {
                    self.t.next()?;
                    args.push(self.expr(1, depth + 1)?.value);
                }
                // Boolean mix selects whole components, including when the
                // unused input is NaN. Arithmetic interpolation cannot do this.
                if self.es3 && name == "mix" && args.len() == 3 && args[2].ty.kind == Kind::Bool {
                    let mask = Ty {
                        kind: Kind::Bool,
                        ..x.ty
                    };
                    if x.ty.kind != Kind::Float
                        || x.ty.cols != 1
                        || x.ty.count.is_some()
                        || x.ty == VOID
                        || args[1].ty != x.ty
                        || args[2].ty != mask
                    {
                        return Err("Invalid boolean mix arguments");
                    }
                    self.t.expect(")")?;
                    let dst = self.alloc(x.ty)?;
                    for i in 0..x.ty.width {
                        self.code.push(Op::Select(
                            dst.start + i,
                            args[2].start + i,
                            args[1].start + i,
                            x.start + i,
                        ));
                    }
                    return Ok(dst);
                }
                if args.iter().any(|v| {
                    v.ty.record.is_some()
                        || v.ty.kind != x.ty.kind
                        || v.ty.count.is_some()
                        || v.ty.cols != 1
                }) {
                    return Err("Invalid built-in argument");
                }
                let sizes: Vec<_> = args.iter().map(|v| v.ty.width).collect();
                let (op, width) = op.overload(&sizes, Some(x.ty.kind), self.es3)?;
                let dst = self.alloc(Ty { width, ..x.ty })?;
                for i in 0..width {
                    let src = std::array::from_fn(|k| {
                        args.get(k).map_or(0, |v| v.start + i % v.ty.width)
                    });
                    // Keep all 32 bits of integer inputs. The floating-point
                    // math path rounds components to binary32 before evaluation.
                    let out = dst.start + i;
                    if matches!(x.ty.kind, Kind::Int | Kind::Uint)
                        && matches!(name, "min" | "max" | "clamp")
                    {
                        let bound = if name == "min" { "min" } else { "max" };
                        self.code.push(Op::Binary(out, bound, src[0], src[1]));
                        if name == "clamp" {
                            self.code.push(Op::Binary(out, "min", out, src[2]));
                        }
                    } else {
                        self.code.push(Op::Math(out, op, src));
                    }
                }
                dst
            }
        };
        self.t.expect(")")?;
        Ok(result)
    }
    fn pair(&self, token: &str) -> Result<bool> {
        let mut p = Tokens(self.t.0);
        Ok(p.next()? == token && p.next()? == token)
    }
    fn swizzle(&mut self, src: Value, place: Option<Place>, fields: &str) -> Result<Term> {
        if src.ty.count.is_some() || src.ty.cols > 1 || src.ty.record.is_some() || src.ty.width < 2
        {
            return Err("Expected vector");
        }
        let mut lanes = [0, 1, 2, 3];
        let mut width = src.ty.width;
        let mut unique = true;
        for field in fields.split('.') {
            if width < 2 {
                return Err("Cannot swizzle scalar");
            }
            let indices = super::super::channels(width, field)?;
            let prev = lanes;
            for (i, k) in indices.iter().enumerate() {
                unique &= !indices[..i].contains(k);
                lanes[i] = prev[*k];
            }
            width = indices.len();
        }
        let ty = Ty { width, ..src.ty };
        let value = self.alloc(ty)?;
        for (i, k) in lanes.iter().take(width).enumerate() {
            self.code.push(Op::Copy(value.start + i, src.start + k, 1));
        }
        let place = match place {
            Some(Place::Direct(v)) if unique => Some(Place::Swizzle(lanes.map(|k| v.start + k))),
            Some(Place::Indexed(v, offset)) if unique => {
                Some(Place::IndexedSwizzle(v, offset, lanes))
            }
            Some(Place::IndexedSwizzle(v, offset, prev)) if unique => {
                Some(Place::IndexedSwizzle(v, offset, lanes.map(|k| prev[k])))
            }
            Some(Place::Swizzle(prev)) if unique => Some(Place::Swizzle(lanes.map(|k| prev[k]))),
            _ => None,
        };
        Ok(Term { value, place })
    }
    fn subscript(&mut self, depth: usize) -> Result<(Value, Option<usize>)> {
        self.t.expect("[")?;
        let mark = self.code.len();
        let first = self.next;
        let index = self.expr(0, depth + 1)?.value;
        self.t.expect("]")?;
        if index.ty != INT && index.ty != scalar(Kind::Uint) {
            return Err("Invalid subscript");
        }
        // Constant integral expressions include signed literals, unsigned
        // suffixes and arithmetic on const variables. Dynamic indices keep
        // their evaluation and runtime bounds checks.
        let ops = &self.code[mark..];
        let constant = match ops {
            [Op::Literal(slot, n)] if *slot == index.start => Some(*n),
            _ => {
                let mut known = self.constants.clone();
                sampling::fold_constants(ops, first, &mut known)
                    .ok()
                    .and_then(|_| known.get(&index.start).copied())
                    .filter(|n| n.is_finite())
            }
        };
        if constant.is_some_and(|n| n < 0.) {
            return Err("Subscript out of range");
        }
        Ok((index, constant.map(|n| n as usize)))
    }

    fn load_block_array(&mut self, first: usize, mut ty: Ty, depth: usize) -> Result<Value> {
        let count = ty.count.ok_or("Missing block array length")?;
        if self.t.peek()? == ".length" {
            self.t.next()?;
            self.t.expect("(")?;
            self.t.expect(")")?;
            return self.literal(INT, count as f64);
        }
        let index = if self.t.peek()? == "[" {
            let (i, literal) = self.subscript(depth)?;
            if literal.is_some_and(|n| n >= count) {
                return Err("Subscript out of range");
            }
            ty.count = None;
            Some((i.start, count))
        } else {
            None
        };
        let part = self.alloc(ty)?;
        self.code.push(Op::BlockLoad { first, index, part });
        Ok(part)
    }
    fn primary(&mut self, depth: usize) -> Result<Term> {
        let token = super::super::strip_float_suffix(self.t.next()?, self.es3);
        let mut term: Term = match token {
            "(" => {
                let v = self.expr(0, depth + 1)?;
                self.t.expect(")")?;
                v
            }
            "true" | "false" => self.literal(BOOL, f64::from(token == "true"))?.into(),
            "+" | "-" if self.t.peek()? == token => {
                self.t.next()?;
                let arg = self.expr(14, depth + 1)?;
                self.increment(arg, token == "+", false)?
            }
            "+" => {
                let x = self.expr(14, depth + 1)?.value;
                if x.ty.kind == Kind::Bool
                    || x.ty.record.is_some()
                    || x.ty.count.is_some()
                    || x.ty == VOID
                {
                    return Err("Invalid unary plus");
                }
                x.into()
            }
            "~" if self.es3 => {
                let x = self.expr(14, depth + 1)?.value;
                let all = self.literal(scalar(x.ty.kind), -1.)?;
                self.binary("^", x, all)?.into()
            }
            "-" | "!" => {
                let x = self.expr(14, depth + 1)?.value;
                self.unary(if token == "-" { "-" } else { "!" }, x)?.into()
            }
            _ if self.t.peek()? == "(" && self.functions.contains_key(token) => {
                self.call(token, depth)?.into()
            }
            _ if self.es3
                && self.t.peek()? == "["
                && self.records.named(token).is_ok_and(|ty| ty != VOID) =>
            {
                self.array_constructor(self.records.named(token)?, depth)?
                    .into()
            }
            _ if arrays::width(token).is_some()
                || token.starts_with("mat") && Ty::named(token).is_ok() =>
            {
                let ty = Ty::named(token)?.array(&mut self.t)?;
                self.constructor(ty, depth)?.into()
            }
            _ if self.t.peek()? == "("
                && self.records.named(token).is_ok_and(|t| t.record.is_some()) =>
            {
                self.construct_record(self.records.named(token)?, depth)?
                    .into()
            }
            _ if self.es3 && token.ends_with(".length") && self.t.peek()? == "(" => {
                let name = token.strip_suffix(".length").unwrap();
                let count = self
                    .symbols
                    .iter()
                    .rev()
                    .find(|s| s.0 == name)
                    .and_then(|s| s.1.ty.count)
                    .ok_or("Expected array variable")?;
                self.t.expect("(")?;
                self.t.expect(")")?;
                self.literal(INT, count as f64)?.into()
            }
            _ if self.t.peek()? == "(" => self.call(token, depth)?.into(),
            _ if self.es3
                && token.ends_with(['u', 'U'])
                && token.as_bytes()[0].is_ascii_digit() =>
            {
                let raw = &token[..token.len() - 1];
                let n = if let Some(digits) =
                    raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X"))
                {
                    u32::from_str_radix(digits, 16)
                } else if raw.starts_with('0') {
                    u32::from_str_radix(raw, 8)
                } else {
                    raw.parse::<u32>()
                }
                .map_err(|_| "Invalid unsigned integer")?;
                self.literal(scalar(Kind::Uint), f64::from(n))?.into()
            }
            _ if token.starts_with("0x") || token.starts_with("0X") => self
                .literal(INT, super::super::numeric_literal(token)?)?
                .into(),
            _ if token.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
                let ty = if token.contains(['.', 'e', 'E']) {
                    FLOAT
                } else {
                    INT
                };
                let n = super::super::numeric_literal(token)?;
                // Attribute and uniform floats already occupy binary32 values.
                self.literal(ty, if ty == FLOAT { n as f32 as f64 } else { n })?
                    .into()
            }
            _ => {
                let token = if let Some(&count) = self
                    .instance_arrays
                    .get(token)
                    .filter(|_| !self.symbols.iter().any(|s| s.0 == token))
                {
                    let index = self.constant_index(depth + 1)?;
                    if index >= count {
                        return Err("Uniform block index out of range");
                    }
                    let field = instance_field(&mut self.t)?;
                    let key = format!("{token}[{index}].{field}");
                    self.symbols
                        .iter()
                        .find(|s| s.0 == key)
                        .ok_or("Unknown uniform block field")?
                        .0
                } else {
                    let mut probe = Tokens(self.t.0);
                    if let Some(name) = indexed_member(token, &mut probe, |path| {
                        self.symbols.iter().find(|s| s.0 == path).map(|s| s.0)
                    }) {
                        self.t = probe;
                        name
                    } else {
                        token
                    }
                };
                let (id, fields) = token
                    .split_once('.')
                    .filter(|_| !self.symbols.iter().any(|s| s.0 == token))
                    .map_or((token, None), |(a, b)| (a, Some(b)));
                let (slot, &(_, src, writable)) = self
                    .symbols
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, x)| x.0 == id)
                    .ok_or("Unknown variable")?;
                if self.vertex_symbols.contains(&slot) {
                    self.vertex_reads.insert(slot);
                }
                let mut src = src;
                let mut fields = fields;
                while src.ty.record.is_some() {
                    let Some(field) = fields else { break };
                    let (name, rest) = field
                        .split_once('.')
                        .map_or((field, None), |(a, b)| (a, Some(b)));
                    src = self.records.member(src, name)?;
                    fields = rest;
                }
                if let Some(&first) = self.block_sources.get(&slot) {
                    if fields.is_some() {
                        return Err("Expected block array subscript");
                    }
                    self.load_block_array(first, src.ty, depth)?.into()
                } else if let Some(fields) = fields {
                    self.swizzle(src, writable.then_some(Place::Direct(src)), fields)?
                } else if !writable && src.ty.count.is_some() && self.t.peek()? == "[" {
                    // Read-only array storage cannot change while evaluating the index.
                    src.into()
                } else {
                    let value = self.alloc(src.ty)?;
                    self.copy(value, src)?;
                    Term {
                        value,
                        place: writable.then_some(Place::Direct(src)),
                    }
                }
            }
        };
        loop {
            if let Some(fields) = self.t.peek()?.strip_prefix('.') {
                self.t.next()?;
                if fields == "length" && self.es3 {
                    let count = term.value.ty.count.ok_or("Expected an array")?;
                    self.t.expect("(")?;
                    self.t.expect(")")?;
                    term = self.literal(INT, count as f64)?.into();
                    continue;
                }
                let mut rest = Some(fields);
                while term.value.ty.record.is_some() {
                    let Some(field) = rest else { break };
                    let (name, next) = field
                        .split_once('.')
                        .map_or((field, None), |(a, b)| (a, Some(b)));
                    let start = term.value.start;
                    term.value = self.records.member(term.value, name)?;
                    term.place = match term.place {
                        Some(Place::Indexed(v, offset)) => Some(Place::Indexed(
                            v,
                            self.field_offset(offset, term.value.start - start)?,
                        )),
                        Some(Place::Direct(v)) => {
                            Some(Place::Direct(self.records.member(v, name)?))
                        }
                        _ => None,
                    };
                    rest = next;
                }
                if let Some(fields) = rest {
                    term = self.swizzle(term.value, term.place, fields)?;
                }
                continue;
            }
            if self.t.peek()? != "[" {
                break;
            }
            let base = term.value;
            // Fragment output and sampler arrays require constant integral
            // indices. Preserve the selected output as a writable l-value.
            let output = matches!(term.place, Some(Place::Direct(v)) if self.fragment_arrays.contains(&v.start));
            if let Some(count) = base
                .ty
                .count
                .filter(|_| self.es3 && (base.ty.sampler.is_some() || output))
            {
                let k = self.constant_index(depth + 1)?;
                if k >= count {
                    return Err("Subscript out of range");
                }
                let at = |v: Value| Value {
                    start: v.start + k * v.ty.width,
                    ty: Ty {
                        count: None,
                        ..v.ty
                    },
                };
                term = Term {
                    value: at(base),
                    place: match term.place {
                        Some(Place::Direct(v)) => Some(Place::Direct(at(v))),
                        _ => None,
                    },
                };
                continue;
            }
            let (index, literal) = self.subscript(depth)?;
            let ty = if base.ty.count.is_some() {
                Ty {
                    count: None,
                    ..base.ty
                }
            } else if base.ty.record.is_some() {
                return Err("Structure is not indexable");
            } else if base.ty.cols > 1 {
                Ty {
                    width: base.ty.width / base.ty.cols,
                    ..FLOAT
                }
            } else if base.ty.width > 1 {
                scalar(base.ty.kind)
            } else {
                return Err("Not indexable");
            };
            let indexed = match term.place {
                Some(Place::Indexed(v, outer)) => Some((v, Some(outer))),
                Some(Place::Direct(v)) if literal.is_none() => Some((v, None)),
                _ => None,
            };
            let nested = if let Some((v, outer)) = indexed {
                let dst = self.alloc(INT)?.start;
                self.code.push(Op::Subscript {
                    dst,
                    outer,
                    inner: index.start,
                    count: base.ty.len() / ty.len(),
                    stride: ty.len(),
                });
                Some(Place::Indexed(v, dst))
            } else {
                None
            };
            if let Some(k) = literal {
                if k >= base.ty.len() / ty.len() {
                    return Err("Subscript out of range");
                }
                let at = |v: Value| Value {
                    start: v.start + k * ty.len(),
                    ty,
                };
                let place = match term.place {
                    Some(Place::Direct(v)) => Some(Place::Direct(at(v))),
                    _ => nested,
                };
                term = Term {
                    value: at(base),
                    place,
                };
                continue;
            }
            let part = self.alloc(ty)?;
            self.code.push(Op::Index {
                base,
                index: index.start,
                part,
            });
            term = Term {
                value: part,
                place: nested,
            };
        }
        if self.pair("+")? || self.pair("-")? {
            let add = self.t.next()? == "+";
            self.t.next()?;
            term = self.increment(term, add, true)?;
        }
        Ok(term)
    }

    pub(super) fn expr(&mut self, min: u8, depth: usize) -> Result<Term> {
        if depth > 24 || self.code.len() > 8192 {
            return Err("Expression limit");
        }
        let mut lhs = self.primary(depth)?;
        loop {
            let mut probe = Tokens(self.t.0);
            let first = probe.next()?;
            let (mut op, mut prec) = match (first, probe.peek()?) {
                (",", _) => (",", 0),
                ("=", "=") => ("==", 9),
                ("!", "=") => ("!=", 9),
                ("=", _) => ("=", 1),
                ("+", "=") => ("+=", 1),
                ("-", "=") => ("-=", 1),
                ("*", "=") => ("*=", 1),
                ("/", "=") => ("/=", 1),
                ("?", _) => ("?", 2),
                ("|", "|") => ("||", 3),
                ("^", "^") => ("^^", 4),
                ("&", "&") => ("&&", 5),
                ("<", "<") => ("<<", 11),
                (">", ">") => (">>", 11),
                ("<", "=") => ("<=", 10),
                (">", "=") => (">=", 10),
                ("<", _) => ("<", 10),
                (">", _) => (">", 10),
                ("+", _) => ("+", 12),
                ("-", _) => ("-", 12),
                ("*", _) => ("*", 13),
                ("/", _) => ("/", 13),
                ("|", "=") => ("|=", 1),
                ("^", "=") => ("^=", 1),
                ("&", "=") => ("&=", 1),
                ("%", "=") => ("%=", 1),
                ("|", _) => ("|", 6),
                ("^", _) => ("^", 7),
                ("&", _) => ("&", 8),
                ("%", _) => ("%", 13),
                _ => break,
            };
            if op.len() == 2 {
                probe.next()?;
            }
            if matches!(op, "<<" | ">>") && probe.peek()? == "=" {
                probe.next()?;
                op = if op == "<<" { "<<=" } else { ">>=" };
                prec = 1;
            }
            if prec < min {
                break;
            }
            self.t = probe;
            let left = lhs.value;
            lhs = match op {
                "," => {
                    if self.es3 {
                        self.code.push(Op::Sequence);
                    }
                    let right = self.expr(1, depth + 1)?.value;
                    if [left.ty, right.ty].iter().any(|ty| {
                        *ty == VOID || ty.count.is_some() || self.records.contains_array(*ty)
                    }) {
                        return Err("Invalid sequence operand");
                    }
                    right.into()
                }
                _ if prec == 1 => {
                    let rhs = self.expr(1, depth + 1)?.value;
                    let v = if op == "=" {
                        rhs
                    } else {
                        self.binary(&op[..op.len() - 1], left, rhs)?
                    };
                    if v.ty != left.ty
                        || self.records.opaque(v.ty)
                        || (!self.es3 && self.records.contains_array(v.ty))
                    {
                        return Err("Assignment type mismatch");
                    }
                    self.store(lhs.place, v)?;
                    v.into()
                }
                "^^" => {
                    let right = self.expr(prec + 1, depth + 1)?.value;
                    if left.ty != BOOL || right.ty != BOOL {
                        return Err("Expected boolean");
                    }
                    self.binary("!=", left, right)?.into()
                }
                "&&" | "||" => {
                    if left.ty != BOOL {
                        return Err("Expected boolean");
                    }
                    let dst = self.alloc(BOOL)?;
                    self.copy(dst, left)?;
                    let branch = self.jump(Op::Branch(left.start, op == "||", 0));
                    let rhs = self.expr(prec + 1, depth + 1)?.value;
                    self.copy(dst, rhs)?;
                    self.patch(branch);
                    dst.into()
                }
                "?" => {
                    if left.ty != BOOL {
                        return Err("Expected boolean");
                    }
                    let no = self.jump(Op::Branch(left.start, false, 0));
                    let yes = self.expr(0, depth + 1)?.value;
                    if yes.ty == VOID
                        || yes.ty.count.is_some()
                        || self.records.opaque(yes.ty)
                        || self.records.contains_array(yes.ty)
                    {
                        return Err("Invalid ternary operand");
                    }
                    let dst = self.alloc(yes.ty)?;
                    self.copy(dst, yes)?;
                    self.t.expect(":")?;
                    let end = self.jump(Op::Jump(0));
                    self.patch(no);
                    let other = self.expr(1, depth + 1)?.value;
                    self.copy(dst, other)?;
                    self.patch(end);
                    dst.into()
                }
                _ => {
                    let rhs = self.expr(prec + 1, depth + 1)?.value;
                    self.binary(op, left, rhs)?.into()
                }
            };
        }
        Ok(lhs)
    }
}
