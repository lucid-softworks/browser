//! Compile functions once, then substitute the
//! argument expression at each call. Only previously defined functions
//! are visible, so recursive calls cannot expand the expression graph.
use super::*;

pub(super) struct Function {
    pub params: Vec<(Kind, usize, usize)>,
    pub output_kind: Option<Kind>,
    pub width: usize,
    pub result: Vec<Input>,
}

impl Input {
    pub(super) fn substitute(
        &mut self,
        arg: &[Input],
        budget: &mut usize,
        offset: usize,
    ) -> Result<()> {
        *budget = budget
            .checked_sub(1)
            .ok_or("Function expansion too large")?;
        match self {
            Self::Texel(i, _, _) => *i += offset,
            Self::Matrix(_, args) => {
                for v in args {
                    v.substitute(arg, budget, offset)?;
                }
            }
            Self::Math(_, args) => {
                for v in args.iter_mut() {
                    v.substitute(arg, budget, offset)?;
                }
            }
            Self::Parameter(i) => {
                let item = arg.get(*i).ok_or("Invalid function argument")?;
                *budget = budget
                    .checked_sub(item.cost())
                    .ok_or("Function expansion too large")?;
                *self = item.clone();
            }
            Self::Binary(_, pair) => {
                pair.0.substitute(arg, budget, offset)?;
                pair.1.substitute(arg, budget, offset)?;
            }
            Self::Select(branch) => {
                branch.0.substitute(arg, budget, offset)?;
                branch.1.substitute(arg, budget, offset)?;
                branch.2.substitute(arg, budget, offset)?;
            }
            Self::Integer(x, _) | Self::UniformElement(_, _, x) => {
                x.substitute(arg, budget, offset)?
            }
            _ => (),
        }
        Ok(())
    }
}

impl Tokens<'_> {
    pub(super) fn function_body(
        &mut self,
        shape: (usize, usize),
        vars: &mut HashMap<String, Vec<Input>>,
        uniforms: &[Uniform],
        state: &mut Lookups,
    ) -> Result<Vec<Input>> {
        let width = shape.0 * shape.1;
        let flatten = |mut value: Vec<Input>| -> Result<Vec<Input>> {
            if arithmetic::shape(&value) != shape {
                return Err("Invalid return shape");
            }
            if shape.0 > 1 {
                let Input::Matrix(_, entries) = value.remove(0) else {
                    unreachable!()
                };
                Ok(entries)
            } else {
                Ok(value)
            }
        };
        let mut local_cost = 0;
        while let Some(size) = arrays::width(self.peek()?) {
            let ty = self.next()?;
            let name = self.next()?;
            if !language_identifier(name, state.es3) || vars.contains_key(name) || vars.len() > 4096
            {
                return Err("Invalid helper local");
            }
            self.expect("=")?;
            let value = self.expression(vars, true, 0, 0, uniforms, state)?;
            compatible(operand_kind(ty), state.kind)?;
            local_cost += arithmetic::cost(&value);
            if value.len() != size || local_cost > 8192 {
                return Err("Invalid helper initializer");
            }
            self.expect(";")?;
            vars.insert(name.into(), value);
        }
        let mut branches = Vec::new();
        let mut wrapped = false;
        while self.peek()? == "if" {
            if branches.len() >= 8 {
                return Err("Too many conditional returns");
            }
            self.next()?;
            self.expect("(")?;
            let mut test = self.expression(vars, true, 0, 0, uniforms, state)?;
            if test.len() != 1 {
                return Err("Expected scalar condition");
            }
            self.expect(")")?;
            let braced = self.peek()? == "{";
            if braced {
                self.next()?;
            }
            self.expect("return")?;
            let value = flatten(self.operand(vars, true, 0, 0, uniforms, state)?)?;
            self.expect(";")?;
            if braced {
                self.expect("}")?;
            }
            branches.push((test.remove(0), value));
            if self.peek()? == "else" {
                self.next()?;
                if self.peek()? == "{" {
                    self.next()?;
                    wrapped = true;
                    break;
                }
                if self.peek()? != "if" {
                    return Err("Expected conditional return");
                }
            }
        }
        self.expect("return")?;
        let mut result = flatten(self.operand(vars, true, 0, 0, uniforms, state)?)?;
        self.expect(";")?;
        if wrapped {
            self.expect("}")?
        }
        self.expect("}")?;
        for (test, yes) in branches.into_iter().rev() {
            if (test.cost() + 1) * width + arithmetic::cost(&yes) + arithmetic::cost(&result) > 4096
            {
                return Err("Return expression too large");
            }
            result = yes
                .into_iter()
                .zip(result)
                .map(|(y, n)| Input::Select(Box::new((test.clone(), y, n))))
                .collect();
        }
        if shape.0 > 1 {
            Ok(vec![Input::Matrix(shape.0, result)])
        } else {
            Ok(result)
        }
    }
}

impl Function {
    pub(super) fn apply(&self, arg: &[Input]) -> Result<Vec<Input>> {
        if self.width != arg.len() || arithmetic::shape(arg).0 != 1 {
            return Err("Incorrect argument shape");
        }
        let mut result = self.result.clone();
        let mut budget = 4096;
        for component in &mut result {
            component.substitute(arg, &mut budget, 0)?
        }
        Ok(result)
    }
}

// GLSL modf writes the integral part as a float, rounded towards zero.
pub(super) fn integral(v: Vec<Input>) -> Result<Vec<Input>> {
    if arithmetic::shape(&v).0 != 1 {
        return Err("Expected scalar or vector");
    }
    Ok(v.into_iter()
        .map(|x| Input::Binary(b't', Box::new((x, Input::Number(0.)))))
        .collect())
}

impl Tokens<'_> {
    // Record the final parameter value for copy-out at the call site.
    pub(super) fn procedure_body(
        &mut self,
        param: &str,
        mut scope: HashMap<String, Vec<Input>>,
        uniforms: &[Uniform],
        state: &mut Lookups,
    ) -> Result<Vec<Input>> {
        let mut budget = 4096usize;
        loop {
            let target = self.next()?;
            let integral_part = target == "modf";
            let (name, width) = if integral_part {
                self.expect("(")?;
                (param, None)
            } else if target == param {
                self.expect("=")?;
                (param, None)
            } else {
                let width = arrays::width(target).ok_or("Expected local declaration")?;
                let name = self.next()?;
                if !language_identifier(name, state.es3) || scope.contains_key(name) {
                    return Err("Invalid local name");
                }
                self.expect("=")?;
                (name, Some(width))
            };
            let mut value = self.expression(&scope, true, 0, 0, uniforms, state)?;
            if integral_part {
                self.expect(",")?;
                self.expect(param)?;
                self.expect(")")?;
                value = integral(value)?;
            }
            self.expect(";")?;
            budget = budget
                .checked_sub(arithmetic::cost(&value))
                .ok_or("Procedure too large")?;
            let Some(width) = width else {
                self.expect("}")?;
                return Ok(value);
            };
            if arithmetic::shape(&value) != (1, width) {
                return Err("Invalid procedure local");
            }
            scope.insert(name.into(), value);
        }
    }
}

// A sampler parameter denotes an opaque binding. Keep its lookups local
// until a call supplies the uniform and (for arrays) the element.
pub(super) struct SamplerHelper {
    pub ty: i32,
    pub kind: Kind,
    pub placeholder: usize,
    pub entries: Vec<Lookup>,
    pub result: Vec<Input>,
}

impl SamplerHelper {
    pub(super) fn call(
        &self,
        tokens: &mut Tokens<'_>,
        uniforms: &[Uniform],
        entries: &mut Vec<Lookup>,
    ) -> Result<Vec<Input>> {
        tokens.expect("(")?;
        let name = tokens.next()?;
        let slot = uniforms
            .iter()
            .position(|u| u.name == name && u.gl_type == self.ty)
            .ok_or("Sampler argument mismatch")?;
        let element = if uniforms[slot].array {
            tokens.index()?
        } else {
            0
        };
        tokens.expect(")")?;
        if element >= uniforms[slot].count || entries.len() + self.entries.len() > MAX_LOOKUPS {
            return Err("Invalid sampler argument or lookup limit");
        }
        let offset = entries.len();
        let mut budget = 4096;
        for mut lookup in self.entries.iter().cloned() {
            if lookup.slot == self.placeholder {
                lookup.slot = slot;
                lookup.element = element;
            }
            for value in lookup.coord.0.iter_mut().chain([&mut lookup.lod]).chain(
                lookup
                    .gradients
                    .iter_mut()
                    .flatten()
                    .flat_map(|g| g.0.iter_mut()),
            ) {
                value.substitute(&[], &mut budget, offset)?;
            }
            entries.push(lookup);
        }
        let mut values = self.result.clone();
        for value in &mut values {
            value.substitute(&[], &mut budget, offset)?;
        }
        Ok(values)
    }
}
