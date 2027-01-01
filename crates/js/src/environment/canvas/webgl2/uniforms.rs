//! Uniform locations identify a particular link generation and array element.
use super::*;
use shader::Kind;
type Location = (usize, u64, usize, usize);

// A location is a fresh wrapper on every lookup. Only the script needs to
// retain it. Reclaim expired records before enforcing the live handle limit.
#[derive(Default)]
pub(super) struct Locations(Vec<(WeakObject, Location)>);

impl Locations {
    pub(super) fn add(&mut self, ctx: &mut Ctx, data: Location, error: &mut i32) -> Js {
        if self.0.len() >= 8192 {
            self.0.retain(|(owner, _)| owner.upgrade().is_some());
            if self.0.len() >= 8192 {
                if *error == 0 {
                    *error = OUT_OF_MEMORY;
                }
                return Ok(Null);
            }
        }
        let wrapper = instance(ctx, "WebGLUniformLocation")?;
        if let Some(owner) = WeakObject::new(&wrapper) {
            self.0.push((owner, data));
        }
        Ok(wrapper)
    }
    fn find(&self, ctx: &Ctx, value: &Value) -> Option<Location> {
        value.as_obj()?;
        self.0.iter().rev().find_map(|(owner, data)| {
            ctx.values_strict_equal(&owner.upgrade()?, value)
                .then_some(*data)
        })
    }
}

impl Gl {
    pub(super) fn set_uniform(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        if op.ends_with('v')
            && arg(
                args,
                if op.starts_with("uniformMatrix") {
                    2
                } else {
                    1
                },
            )
            .as_obj()
            .is_none()
        {
            return Err(ctx.make_error("TypeError", "Expected a uniform data sequence"));
        }
        let location = arg(args, 0);
        if matches!(location, Null) {
            return Ok(Undefined);
        }
        let Some((i, generation, slot, index)) = self.locations.find(ctx, location) else {
            return self.fail(INVALID_OPERATION);
        };

        if self.current != Some(i) || self.programs[i].generation != generation {
            return self.fail(INVALID_OPERATION);
        }
        let Some(p) = self.programs[i].linked.as_mut().map(Rc::make_mut) else {
            return self.fail(INVALID_OPERATION);
        };
        let u = &mut p.uniforms[slot];
        // Only registered native method names reach this dispatcher.
        let matrix = op.starts_with("uniformMatrix");
        let (cols, rows) = if matrix {
            let shape = op
                .trim_start_matches("uniformMatrix")
                .trim_end_matches("fv")
                .as_bytes();
            (
                (shape[0] - b'0') as usize,
                (shape.last().unwrap() - b'0') as usize,
            )
        } else {
            (1, (op.as_bytes()[7] - b'0') as usize)
        };
        let kind = match op.trim_end_matches('v') {
            s if s.ends_with("ui") => Kind::Uint,
            s if s.ends_with('i') => Kind::Int,
            _ => Kind::Float,
        };
        if (cols, rows) != (u.cols, u.rows)
            || !(kind == u.kind
                || u.kind == Kind::Bool
                || u.kind == Kind::Sampler && kind == Kind::Int)
        {
            return self.fail(INVALID_OPERATION);
        }
        let width = u.width();
        // Scalar/vector overloads update at most four components. Keep
        // their scratch space on the stack even when switching samplers
        // on every draw. Array uploads still validate before committing.
        let mut scalar = [0.; 4];
        let mut sequence = Vec::new();
        let data = if op.ends_with('v') {
            let transpose = matrix && arg(args, 1).boolean_value(ctx);
            if transpose && self.v2.is_none() {
                return self.fail(INVALID_VALUE);
            }
            let k = if matrix { 2 } else { 1 };
            let src = arg(args, k);
            let length = list_length(ctx, src)?;
            let offset = version2::view_offset(ctx.coerce_number(arg(args, k + 1))?);
            let size = int(ctx.coerce_number(arg(args, k + 2))?) as u32 as usize;
            let Some(remaining) = length.checked_sub(offset) else {
                return self.fail(INVALID_VALUE);
            };
            let size = if size == 0 { remaining } else { size };
            if size > remaining || size == 0 || size % width != 0 {
                return self.fail(INVALID_VALUE);
            }
            if !u.array && size > width {
                return self.fail(INVALID_OPERATION);
            }
            for n in offset..offset + size.min((u.count - index) * width) {
                let value = ctx.member_get(src, &n.to_string())?;
                sequence.push(ctx.coerce_number(&value)?);
            }
            if transpose {
                // Each matrix in the selected range is supplied in row-major order.
                let mut row_major = [0.; 16];
                for matrix in sequence.chunks_exact_mut(width) {
                    row_major[..width].copy_from_slice(matrix);
                    for (i, component) in matrix.iter_mut().enumerate() {
                        *component = row_major[i % rows * cols + i / rows];
                    }
                }
            }
            sequence.as_mut_slice()
        } else {
            for (i, v) in scalar[..width].iter_mut().enumerate() {
                *v = ctx.coerce_number(arg(args, i + 1))?;
            }
            &mut scalar[..width]
        };
        for value in data.iter_mut() {
            *value = match kind {
                Kind::Int => int(*value) as f64,
                Kind::Uint => int(*value) as u32 as f64,
                _ => *value as f32 as f64,
            };
            if u.kind == Kind::Sampler && !(0.0..shader::COMBINED_UNITS as f64).contains(value) {
                return self.fail(INVALID_VALUE);
            }
            if u.kind == Kind::Bool {
                *value = f64::from(*value != 0.)
            }
        }
        let first = index * width;
        u.data[first..first + data.len()].copy_from_slice(data);
        Ok(Undefined)
    }
    pub(super) fn reflect(&mut self, ctx: &mut Ctx, op: &str, a: &Value, b: &Value) -> Js {
        let Some(i) = self.programs.find(ctx, a) else {
            return self.fail(INVALID_OPERATION);
        };
        if !self.program_live(i) {
            return self.fail(INVALID_VALUE);
        }
        let Some(p) = &self.programs[i].linked else {
            return self.fail(if matches!(op, "getActiveAttrib" | "getActiveUniform") {
                INVALID_VALUE
            } else {
                INVALID_OPERATION
            });
        };
        if op == "getFragDataLocation" {
            let name = ctx.coerce_string(b)?;
            return Ok(Num(p
                .fragment
                .fragment_names
                .iter()
                .position(|s| {
                    s.as_deref()
                        .is_some_and(|s| s == &*name || s.strip_suffix("[0]") == Some(&name))
                })
                .map_or(-1., |n| n as f64)));
        }
        if op == "getUniform" {
            let Some((program, generation, slot, index)) = self.locations.find(ctx, b) else {
                return self.fail(INVALID_OPERATION);
            };

            if i != program || self.programs[i].generation != generation {
                return self.fail(INVALID_OPERATION);
            }
            let u = &p.uniforms[slot];
            let data = &u.data[index * u.width()..(index + 1) * u.width()];
            if data.len() == 1 {
                return Ok(if u.kind == Kind::Bool {
                    Bool(data[0] != 0.)
                } else {
                    Num(data[0])
                });
            }
            let name = match u.kind {
                Kind::Bool => {
                    return Ok(ctx.make_array(data.iter().map(|&v| Bool(v != 0.)).collect()))
                }
                Kind::Float => "Float32Array",
                Kind::Uint => "Uint32Array",
                _ => "Int32Array",
            };
            let ctor = global(ctx, name)?;
            let values = array(ctx, data.iter().copied());
            return ctx.construct_value(ctor, &[values]);
        }
        let index = int(ctx.coerce_number(b)?) as usize;
        let (name, size, ty) = if op == "getActiveAttrib" {
            let Some((name, ty)) = p.vertex.reflected_attributes().nth(index) else {
                return self.fail(INVALID_VALUE);
            };
            (name.to_owned(), 1, ty)
        } else {
            let member = p.block_members().nth(index);
            if let Some((_, m)) = member {
                (m.name.clone(), m.count, m.gl_type)
            } else {
                let count = p.block_members().count();
                let Some(u) = p.reflected_uniform(index - count) else {
                    return self.fail(INVALID_VALUE);
                };
                (u.active_name(), u.count, u.gl_type)
            }
        };
        active_info(ctx, &name, size, ty)
    }
}
