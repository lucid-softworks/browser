//! Ordered shaders store structure fields consecutively in scalar registers.
//! Keep the nominal type for assignment and overload selection. Uniform block
//! alignment and padding do not apply to local variables.
use super::super::Layout;
use super::*;

#[derive(Default)]
pub(in super::super) struct Records {
    pub(in super::super) block_names: std::collections::HashSet<String>,
    types: Vec<Record>,
    pub(super) uniforms: Vec<Binding>,
}
pub(super) struct Binding {
    pub(super) ty: Ty,
    pub(super) first: usize,
    pub(super) leaves: usize,
}
struct Record {
    name: String,
    fields: Vec<(String, Ty)>,
    ty: Ty,
    arrays: bool,
    opaque: bool,
    depth: usize,
}
impl Records {
    pub(in super::super) fn bind(
        &mut self,
        name: &str,
        count: Option<usize>,
        first: usize,
        n: usize,
    ) -> Result<()> {
        let ty = Ty {
            count,
            ..self.named(name)?
        };
        self.uniforms.push(Binding {
            ty,
            first,
            leaves: n,
        });
        Ok(())
    }
    pub(super) fn opaque(&self, ty: Ty) -> bool {
        ty.kind == Kind::Sampler || ty.record.is_some_and(|i| self.types[i].opaque)
    }
    pub(super) fn contains_array(&self, ty: Ty) -> bool {
        ty.record.is_some_and(|i| self.types[i].arrays)
    }
    pub(in super::super) fn define(&mut self, name: &str, layout: &Layout) -> Result<()> {
        let mut fields: Vec<(String, Ty)> = Vec::new();
        let mut previous = None;
        for member in &layout.members {
            if let Some((root, _)) = member.name.split_once('.') {
                if previous == Some(root) {
                    continue;
                }
                previous = Some(root);
                let (_, nested) = layout
                    .records
                    .iter()
                    .find(|(path, _)| path == root)
                    .ok_or("Unknown nested structure")?;
                let mut ty = self.named(nested)?;
                if let Some((base, _)) = root.split_once('[') {
                    if let Some((name, last)) = fields.last_mut() {
                        if name == base {
                            last.count = Some(last.count.unwrap_or(0) + 1);
                            continue;
                        }
                    }
                    ty.count = Some(1);
                    fields.push((base.to_owned(), ty));
                } else {
                    fields.push((root.to_owned(), ty));
                }
            } else {
                let field = member.name.strip_suffix("[0]");
                fields.push((
                    field.unwrap_or(&member.name).to_owned(),
                    Ty {
                        kind: member.kind,
                        width: member.width * member.cols,
                        cols: member.cols,
                        count: field.map(|_| member.count),
                        record: None,
                        sampler: (member.kind == Kind::Sampler).then_some(member.gl_type),
                    },
                ));
            }
        }
        self.insert(name, fields)
    }
    pub(super) fn len(&self) -> usize {
        self.types.len()
    }
    pub(super) fn leave(&mut self, scope: usize) {
        self.types.truncate(scope);
    }
}

impl<'a> Compiler<'a> {
    pub(super) fn local_record(&mut self) -> Result<&'a str> {
        self.t.expect("struct")?;
        if self.records.len() >= 32 {
            return Err("Too many structure types");
        }
        let name = if self.t.peek()? == "{" {
            // This label cannot be a source identifier. Each declaration
            // still gets a distinct record index, even with identical fields.
            "<anonymous>"
        } else {
            let name = self.t.next()?;
            if !language_identifier(name, self.es3)
                || self.records.types[self.type_scope..]
                    .iter()
                    .any(|r| r.name == name)
            {
                return Err("Invalid structure name");
            }
            name
        };
        self.t.expect("{")?;
        let mut fields = Vec::new();
        while self.t.peek()? != "}" {
            if matches!(self.t.peek()?, "lowp" | "mediump" | "highp") {
                self.t.next()?;
            }
            let ty = self.records.named(self.t.next()?)?;
            let ty = if self.es3 { self.array_extent(ty)? } else { ty };
            loop {
                let id = self.t.next()?;
                if ty == VOID
                    || !language_identifier(id, self.es3)
                    || fields.iter().any(|(n, _)| n == id)
                    || fields.len() >= SLOTS
                {
                    return Err("Invalid structure field");
                }
                let field = if self.es3 {
                    self.array_extent(ty)?
                } else {
                    ty.array(&mut self.t)?
                };
                fields.push((id.to_owned(), field));
                if self.t.peek()? != "," {
                    break;
                }
                self.t.next()?;
            }
            self.t.expect(";")?;
        }
        self.t.expect("}")?;
        self.records.insert(name, fields)?;
        Ok(name)
    }
}

impl Records {
    fn insert(&mut self, name: &str, fields: Vec<(String, Ty)>) -> Result<()> {
        let width = fields.iter().map(|(_, t)| t.len()).sum();
        if width == 0 || width > 65536 {
            return Err("Invalid structure size");
        }
        let ty = Ty {
            width,
            record: Some(self.types.len()),
            ..FLOAT
        };
        let arrays = fields
            .iter()
            .any(|(_, t)| t.count.is_some() || self.contains_array(*t));
        let opaque = fields.iter().any(|(_, t)| self.opaque(*t));
        let depth = 1 + fields
            .iter()
            .filter_map(|(_, t)| t.record.map(|i| self.types[i].depth))
            .max()
            .unwrap_or(0);
        if depth > 4 {
            return Err("Structure nesting exceeds four levels");
        }
        self.types.push(Record {
            arrays,
            opaque,
            depth,
            name: name.into(),
            fields,
            ty,
        });
        Ok(())
    }
    // External arrays use flattened GLSL paths. Walk their declared types
    // to recover contiguous values without copying std140 padding.
    pub(super) fn load_inputs(
        &self,
        path: &str,
        v: Value,
        vars: &HashMap<String, Vec<Input>>,
        external: &mut Vec<(usize, Kind, Input)>,
    ) -> Result<()> {
        let ty = v.ty;
        if let Some(n) = ty.count {
            for i in 0..n {
                self.load_inputs(
                    &format!("{path}[{i}]"),
                    Value {
                        start: v.start + i * ty.width,
                        ty: Ty { count: None, ..ty },
                    },
                    vars,
                    external,
                )?;
            }
        } else if let Some(fields) = self.fields(ty) {
            let mut start = v.start;
            for (field, ty) in fields {
                self.load_inputs(
                    &format!("{path}.{field}"),
                    Value { start, ty: *ty },
                    vars,
                    external,
                )?;
                start += ty.len();
            }
        } else {
            let data = match vars.get(path).ok_or("Missing array element")?.as_slice() {
                [Input::Matrix(_, entries)] => entries.as_slice(),
                data => data,
            };
            if data.len() != ty.width {
                return Err("Incorrect array element width");
            }
            for (k, input) in data.iter().enumerate() {
                external.push((v.start + k, ty.kind, input.clone()));
            }
        }
        Ok(())
    }
    pub(super) fn fields(&self, ty: Ty) -> Option<&[(String, Ty)]> {
        ty.record.map(|i| self.types[i].fields.as_slice())
    }
    pub(super) fn named(&self, name: &str) -> Result<Ty> {
        self.types
            .iter()
            .rev()
            .find(|r| r.name == name)
            .map_or_else(|| Ty::named(name), |r| Ok(r.ty))
    }
    pub(super) fn member(&self, src: Value, name: &str) -> Result<Value> {
        let id = src.ty.record.ok_or("Expected structure")?;
        if src.ty.count.is_some() {
            return Err("Missing structure subscript");
        }
        let mut start = src.start;
        for (field, ty) in &self.types[id].fields {
            if field == name {
                return Ok(Value { start, ty: *ty });
            }
            start += ty.len();
        }
        Err("Unknown field")
    }
}
impl Compiler<'_> {
    pub(super) fn construct_record(&mut self, ty: Ty, depth: usize) -> Result<Value> {
        let id = ty.record.ok_or("Expected structure")?;
        let dst = self.alloc(ty)?;
        let mut start = dst.start;
        self.t.expect("(")?;
        for i in 0..self.records.types[id].fields.len() {
            if i > 0 {
                self.t.expect(",")?;
            }
            let field = self.records.types[id].fields[i].1;
            let arg = self.expr(1, depth + 1)?.value;
            self.copy(Value { start, ty: field }, arg)?;
            start += field.len();
        }
        self.t.expect(")")?;
        Ok(dst)
    }
}
