//! GLSL ES sampler overloads. Project coordinates before computing implicit
//! derivatives. Explicit gradients refer to the already projected coordinates.
use super::*;

pub(super) fn builtin(name: &str) -> bool {
    matches!(
        name,
        "texture"
            | "textureOffset"
            | "textureLod"
            | "textureLodOffset"
            | "textureProj"
            | "textureProjOffset"
            | "textureProjLod"
            | "textureProjLodOffset"
            | "textureGrad"
            | "textureGradOffset"
            | "textureProjGrad"
            | "textureProjGradOffset"
            | "textureSize"
            | "texelFetch"
            | "texelFetchOffset"
            | "texture2D"
            | "texture2DProj"
            | "texture2DLod"
            | "texture2DProjLod"
            | "textureCube"
            | "textureCubeLod"
    )
}
impl Tokens<'_> {
    pub(super) fn texture_call(
        &mut self,
        token: &str,
        vars: &HashMap<String, Vec<Input>>,
        depth: u8,
        uniforms: &[Uniform],
        lookups: &mut Lookups,
    ) -> Result<Vec<Input>> {
        self.expect("(")?;
        let name = self.next()?;
        let slot = uniforms
            .iter()
            .position(|u| u.name == name && u.kind == Kind::Sampler)
            .ok_or("Expected sampler")?;
        let element = if uniforms[slot].array {
            let index = self.index()?;
            if index >= uniforms[slot].count {
                return Err("Sampler array index out of range");
            }
            index
        } else {
            0
        };
        let ty = uniforms[slot].gl_type;
        let shadow = matches!(ty, 0x8b62 | 0x8dc4 | 0x8dc5);
        let cube = matches!(ty, 0x8b60 | 0x8dcc | 0x8dd4 | 0x8dc5);
        let dim = if matches!(ty, 0x8b5e | 0x8dca | 0x8dd2 | 0x8b62) {
            2
        } else {
            3
        };
        let legacy = token.starts_with("texture2D") || token.starts_with("textureCube");
        let projected = token.contains("Proj");
        let explicit = token.contains("Lod") || token.starts_with("texelFetch");
        let grad = token.contains("Grad");
        let array = matches!(ty, 0x8dc1 | 0x8dcf | 0x8dd7 | 0x8dc4);
        if lookups.es3 == legacy
            || legacy && explicit && !lookups.vertex
            || token.starts_with("texture2D") && dim != 2
            || token.starts_with("textureCube") && !cube
            || projected && (cube || array)
            || array && shadow && token == "textureOffset"
            || shadow && (token.starts_with("texelFetch") || (explicit && (cube || array)))
            || cube && (token.ends_with("Offset") || token.starts_with("texelFetch"))
        {
            return Err("Invalid texture operation");
        }
        self.expect(",")?;
        let mut coord = vec![];
        if token != "textureSize" {
            coord = self.expression(vars, true, 0, depth + 1, uniforms, lookups)?;
            let components = dim + usize::from(shadow);
            if projected {
                if coord.len() <= components || coord.len() > 4 {
                    return Err("Invalid projective coordinate");
                }
                let divisor = coord.pop().unwrap();
                coord.truncate(components);
                for value in &mut coord {
                    *value = Input::Binary(b'/', Box::new((value.clone(), divisor.clone())));
                }
            }
            if coord.len() != components {
                return Err("Incorrect texture coordinate width");
            }
            if explicit {
                self.expect(",")?
            }
        }
        let gradients = if grad {
            let mut derivative = || -> Result<Expr> {
                self.expect(",")?;
                let mut v = self.expression(vars, true, 0, depth + 1, uniforms, lookups)?;
                if v.len() != if array { 2 } else { dim } {
                    return Err("Invalid texture gradient");
                }
                v.resize(4, Input::Number(0.));
                Ok(Expr(v.try_into().map_err(|_| "Invalid derivative")?))
            };
            Some([derivative()?, derivative()?])
        } else {
            None
        };
        let mut lod = if token == "textureSize" || explicit {
            let mut v = self.expression(vars, true, 0, depth + 1, uniforms, lookups)?;
            if v.len() != 1 {
                return Err("Expected scalar level");
            }
            v.remove(0)
        } else {
            Input::Number(0.)
        };
        let mut values = [0; 3];
        if token.ends_with("Offset") {
            self.expect(",")?;
            let start = self.0;
            let offset = self.expression(vars, true, 0, depth + 1, uniforms, lookups)?;
            // Folding a mutable local's initializer does not make the
            // identifier a constant expression in the source language.
            let mut scan = Tokens(&start[..start.len() - self.0.len()]);
            loop {
                let token = scan.next()?;
                if token.is_empty() {
                    break;
                }
                let name = token.split('.').next().unwrap();
                if lookups.local_kinds.contains_key(name) && !lookups.local_constants.contains(name)
                {
                    return Err("Expected constant texture offset");
                }
            }
            compatible(lookups.kind, Some(Kind::Int))?;
            let n = if matches!(ty, 0x8b5f | 0x8dcb | 0x8dd3) {
                3
            } else {
                2
            };
            if offset.len() != n {
                return Err("Texture offset width mismatch");
            }

            for (i, v) in offset.iter().enumerate() {
                let val = v.constant().ok_or("Expected constant texture offset")?;
                if val.fract() != 0. || !(-8.0..=7.0).contains(&val) {
                    return Err("Texture offset out of range");
                }
                values[i] = val as i32;
            }
        }
        let bias_allowed =
            !(lookups.vertex || array && shadow || grad || explicit || token == "textureSize");
        if bias_allowed && self.peek()? == "," {
            self.next()?;
            let mut bias = self.expression(vars, true, 0, depth + 1, uniforms, lookups)?;
            if bias.len() != 1 {
                return Err("Expected scalar texture bias");
            }
            lod = bias.remove(0);
        }
        let op = match token {
            "textureSize" => LookupOp::Size,
            "texelFetch" | "texelFetchOffset" => LookupOp::Fetch(values),
            _ if explicit => LookupOp::Sample(values),
            _ => LookupOp::Implicit([[0.; 4]; 2], values),
        };
        coord.resize(4, Input::Number(0.));
        self.expect(")")?;
        let i = lookups.entries.len();
        if i >= MAX_LOOKUPS {
            return Err("Too many texture operations");
        }
        lookups.entries.push(Lookup {
            slot,
            element,
            op,
            coord: Expr(coord.try_into().map_err(|_| "Expected coordinates")?),
            lod,
            gradients,
        });
        let width = if token == "textureSize" {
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
        Ok((0..width)
            .map(|c| Input::Texel(i, c, matches!(ty, 0x8dca..=0x8dcf)))
            .collect())
    }
}
