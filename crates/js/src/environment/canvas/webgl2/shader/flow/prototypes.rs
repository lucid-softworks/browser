//! Resolve declared functions to an acyclic call order. Each function
//! has a fixed register frame, so recursive calls must be rejected.
use super::*;
use std::collections::HashSet;

#[derive(PartialEq)]
struct Signature {
    result: Ty,
    params: Vec<(Ty, Mode, bool)>,
}
struct Definition<'a> {
    name: &'a str,
    result: Ty,
    source: &'a str,
    calls: HashSet<&'a str>,
}

fn qualifier(t: &mut Tokens<'_>) -> Result<(Mode, bool)> {
    let constant = t.peek()? == "const";
    if constant {
        t.next()?;
    }
    let mode = match t.peek()? {
        "in" => {
            t.next()?;
            Mode::In
        }
        "out" => {
            t.next()?;
            Mode::Out
        }
        "inout" => {
            t.next()?;
            Mode::InOut
        }
        _ => Mode::In,
    };
    if constant && mode != Mode::In {
        return Err("Invalid const parameter");
    }
    if matches!(t.peek()?, "lowp" | "mediump" | "highp") {
        t.next()?;
    }
    Ok((mode, constant))
}
// Look ahead without evaluating constants before the interface is known.
// Both return types and parameter dimensions can contain nested calls.
fn skip_group(t: &mut Tokens<'_>, open: &str, close: &str) -> Result<()> {
    t.expect(open)?;
    let mut depth = 1;
    while depth != 0 {
        let token = t.next()?;
        if token.is_empty() {
            return Err("Incomplete function signature");
        }
        if token == open {
            depth += 1;
        } else if token == close {
            depth -= 1;
        }
    }
    Ok(())
}

pub(in super::super) fn skip_array_size(t: &mut Tokens<'_>) -> Result<()> {
    if t.peek()? == "[" {
        skip_group(t, "[", "]")?;
    }
    Ok(())
}

pub(super) fn starts_with_prototype(mut t: Tokens<'_>) -> Result<bool> {
    t.next()?;
    skip_array_size(&mut t)?;
    if matches!(t.next()?, "main" | "") || t.peek()? != "(" {
        return Ok(false);
    }
    skip_group(&mut t, "(", ")")?;
    Ok(t.peek()? == ";")
}

impl<'a> Compiler<'a> {
    fn signature_extent(&mut self, ty: Ty) -> Result<Ty> {
        if self.es3 {
            self.array_extent(ty)
        } else {
            ty.array(&mut self.t)
        }
    }

    pub(super) fn signature_type(&mut self) -> Result<Ty> {
        let ty = self.records.named(self.t.next()?)?;
        self.signature_extent(ty)
    }

    pub(super) fn parameter(&mut self) -> Result<(&'a str, Ty, Mode, bool)> {
        let (mode, constant) = qualifier(&mut self.t)?;
        let ty = if let Some(gl_type) = super::super::sampler_type(self.t.peek()?, self.es3) {
            self.t.next()?;
            self.signature_extent(Ty {
                sampler: Some(gl_type),
                ..scalar(Kind::Sampler)
            })?
        } else {
            self.signature_type()?
        };
        if ty == VOID || self.records.opaque(ty) && mode != Mode::In {
            return Err("Invalid parameter type");
        }
        let name = if identifier(self.t.peek()?) {
            self.t.next()?
        } else {
            ""
        };
        Ok((name, self.signature_extent(ty)?, mode, constant))
    }

    pub(super) fn resolve(&mut self) -> Result<()> {
        let mut signatures: HashMap<&str, Vec<Signature>> = HashMap::new();
        let mut definitions = Vec::new();
        let mut main = None;
        let mut defined = HashSet::new();
        while !self.t.peek()?.is_empty() {
            if matches!(self.t.peek()?, "const" | "struct") {
                self.statement(0)?;
                continue;
            }
            let start = self.t.0;
            let result = self.signature_type()?;
            let name = self.t.next()?;
            if !identifier(name) {
                return Err("Invalid function name");
            }
            if self.t.peek()? != "(" {
                if signatures.contains_key(name) {
                    return Err("Name already declared as function");
                }
                self.declaration(result, name)?;
                self.t.expect(";")?;
                continue;
            }
            if name != "main" && self.invalid_function_name(name) {
                return Err("Invalid function name");
            }
            let source = self.t.0;
            self.t.expect("(")?;
            let mut params = Vec::new();
            if self.t.peek()? == "void" {
                self.t.next()?;
            } else {
                while self.t.peek()? != ")" {
                    if !params.is_empty() {
                        self.t.expect(",")?;
                    }
                    let (_, ty, mode, constant) = self.parameter()?;
                    params.push((ty, mode, constant));
                }
            }
            self.t.expect(")")?;
            let sig = Signature { result, params };
            let overloads = signatures.entry(name).or_default();
            let slot = if let Some(k) = overloads.iter().position(|s| {
                s.params
                    .iter()
                    .map(|p| p.0)
                    .eq(sig.params.iter().map(|p| p.0))
            }) {
                if overloads[k] != sig {
                    return Err("Function signature mismatch");
                }
                k
            } else {
                overloads.push(sig);
                overloads.len() - 1
            };
            if signatures.values().map(Vec::len).sum::<usize>() > 33 {
                return Err("Too many functions");
            }
            if self.t.peek()? == ";" {
                self.t.next()?;
                continue;
            }
            if !defined.insert((name, slot)) {
                return Err("Duplicate function definition");
            }
            self.t.expect("{")?;
            let mut depth = 1;
            let mut calls = HashSet::new();
            while depth != 0 {
                match self.t.next()? {
                    "" => return Err("Incomplete function"),
                    "{" => depth += 1,
                    "}" => depth -= 1,
                    id if signatures.contains_key(id) && self.t.peek()? == "(" => {
                        calls.insert(id);
                    }
                    _ => (),
                }
            }
            if name == "main" {
                main = Some(&start[..start.len() - self.t.0.len()]);
            } else {
                definitions.push(Definition {
                    name,
                    result,
                    source,
                    calls,
                });
            }
        }
        while !definitions.is_empty() {
            let Some(i) = definitions.iter().position(|f| {
                f.calls.iter().all(|name| {
                    (f.name == *name || !definitions.iter().any(|d| d.name == *name))
                        && self.functions.contains_key(name)
                })
            }) else {
                return Err("Recursive or undefined function");
            };
            let def = definitions.remove(i);
            self.t = Tokens(def.source);
            self.function(def.name, def.result)?;
        }
        self.t = Tokens(main.ok_or("Missing main")?);
        Ok(())
    }
}
