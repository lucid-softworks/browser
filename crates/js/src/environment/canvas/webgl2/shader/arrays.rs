//! Fixed-size local arrays are lowered to the same indexed names as
//! uniform arrays. Each element holds a scalar or vector expression.
use super::*;

pub(super) fn width(ty: &str) -> Option<usize> {
    Some(match ty {
        "float" | "int" | "uint" | "bool" => 1,
        "vec2" | "ivec2" | "uvec2" | "bvec2" => 2,
        "vec3" | "ivec3" | "uvec3" | "bvec3" => 3,
        "vec4" | "ivec4" | "uvec4" | "bvec4" => 4,
        _ => return None,
    })
}
impl Tokens<'_> {
    pub(super) fn extent(&mut self, constants: &HashMap<String, usize>) -> Result<usize> {
        self.expect("[")?;
        let token = self.next()?;
        self.expect("]")?;
        token
            .parse()
            .ok()
            .or_else(|| constants.get(token).copied())
            .ok_or("Expected constant extent")
    }
    pub(super) fn index(&mut self) -> Result<usize> {
        self.expect("[")?;
        let n = self
            .next()?
            .parse()
            .map_err(|_| "Expected constant index")?;
        self.expect("]")?;
        Ok(n)
    }
    pub(super) fn array_values(
        &mut self,
        ty: &str,
        count: usize,
        vars: &HashMap<String, Vec<Input>>,
        uniforms: &[Uniform],
        state: &mut Lookups,
    ) -> Result<Vec<Vec<Input>>> {
        let width = state.element_width(ty)?;
        let name = self.next()?;
        let mut values = Vec::new();
        if name == ty {
            self.expect("[")?;
            if self.peek()? != "]" && self.next()?.parse::<usize>() != Ok(count) {
                return Err("Array length mismatch");
            }
            self.expect("]")?;
            self.expect("(")?;
            for i in 0..count {
                if i != 0 {
                    self.expect(",")?
                }
                let v = if let Some(fields) = state.fields.get(ty) {
                    let widths: Vec<_> = fields.iter().map(|f| f.1).collect();
                    self.expect(ty)?;
                    self.expect("(")?;
                    let mut record = Vec::new();
                    for (j, n) in widths.into_iter().enumerate() {
                        if j != 0 {
                            self.expect(",")?
                        }
                        let field = self.expression(vars, true, 0, 0, uniforms, state)?;
                        if field.len() != n {
                            return Err("Invalid record field");
                        }
                        record.extend(field);
                    }
                    self.expect(")")?;
                    record
                } else {
                    self.expression(vars, true, 0, 0, uniforms, state)?
                };
                if v.len() != width {
                    return Err("Array element width mismatch");
                }
                values.push(v)
            }
            self.expect(")")?;
        } else {
            if state
                .arrays
                .get(name)
                .is_none_or(|(t, n)| t != ty || *n != count)
            {
                return Err("Array type mismatch");
            }
            for i in 0..count {
                values.push(state.read_element(vars, &format!("{name}[{i}]"), ty)?);
            }
        }
        let cost = values.iter().flatten().map(Input::cost).sum::<usize>();
        state.array_cost += cost;
        if state.array_cost > 8192 {
            return Err("Array expressions too large");
        }
        Ok(values)
    }
    pub(super) fn declare_array(
        &mut self,
        ty: &str,
        name: &str,
        vars: &mut HashMap<String, Vec<Input>>,
        uniforms: &[Uniform],
        state: &mut Lookups,
        constant: bool,
    ) -> Result<()> {
        let width = state.element_width(ty)?;
        let count = self.index()?;
        if count == 0
            || count > 1024
            || vars.len() + count * width > 4096
            || state.arrays.contains_key(name)
            || !language_identifier(name, state.es3)
        {
            return Err("Invalid array declaration");
        }
        let values = if constant || self.peek()? == "=" {
            self.expect("=")?;
            self.array_values(ty, count, vars, uniforms, state)?
        } else {
            vec![vec![Input::Number(0.); width]; count]
        };
        self.expect(";")?;
        for (i, v) in values.into_iter().enumerate() {
            state.store_element(vars, &format!("{name}[{i}]"), ty, v)?;
        }
        state.arrays.insert(name.to_owned(), (ty.to_owned(), count));
        Ok(())
    }
}

// Local records use the same flattened field names as block members.
// Copy every leaf before replacing any destination field.
impl Lookups {
    pub(super) fn element_width(&self, ty: &str) -> Result<usize> {
        if let Some(fields) = self.fields.get(ty) {
            Ok(fields.iter().map(|v| v.1).sum())
        } else {
            width(ty).ok_or("Invalid element type")
        }
    }

    pub(super) fn read_element(
        &self,
        vars: &HashMap<String, Vec<Input>>,
        name: &str,
        ty: &str,
    ) -> Result<Vec<Input>> {
        if let Some(fields) = self.fields.get(ty) {
            let mut record = Vec::new();
            for (field, _) in fields {
                record.extend_from_slice(
                    vars.get(&format!("{name}.{field}"))
                        .ok_or("Missing structure field")?,
                );
            }
            Ok(record)
        } else {
            let value = vars.get(name).ok_or("Missing element")?;
            Ok(match value.as_slice() {
                [Input::Matrix(_, entries)] => entries.clone(),
                _ => value.clone(),
            })
        }
    }

    pub(super) fn store_element(
        &self,
        vars: &mut HashMap<String, Vec<Input>>,
        name: &str,
        ty: &str,
        value: Vec<Input>,
    ) -> Result<()> {
        if self.element_width(ty)? != value.len() {
            return Err("Element width mismatch");
        }
        if let Some(fields) = self.fields.get(ty) {
            let mut items = value.into_iter();
            for (field, n) in fields {
                vars.insert(format!("{name}.{field}"), items.by_ref().take(*n).collect());
            }
        } else {
            vars.insert(name.into(), value);
        }
        Ok(())
    }
}
