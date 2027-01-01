//! Small GLSL ES 1.00 subset. A shader consists of declarations and vec4
//! assignments. Reject unsupported syntax during compilation. In particular
//! do not pass untrusted source to a system graphics driver.
use super::{Color, MAX_ATTRIBUTES};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone, Copy)]
pub enum Input {
    Number(f32),
    Attribute(usize, usize),
    Varying(usize),
    Uniform(usize),
}
#[derive(Clone)]
pub struct Expr(pub(super) [Input; 4]);
impl Expr {
    pub fn eval(&self, attrs: &[Color; MAX_ATTRIBUTES], varying: Color, uniform: Color) -> Color {
        self.0.map(|input| match input {
            Input::Number(x) => x,
            Input::Attribute(i, c) => attrs[i][c],
            Input::Varying(c) => varying[c],
            Input::Uniform(c) => uniform[c],
        })
    }
}
#[derive(Clone)]
pub struct Shader {
    pub output: Expr,
    pub attributes: Vec<String>,
    pub varying: Option<String>,
    pub varying_out: Option<Expr>,
    pub uniform: Option<String>,
}
#[derive(Clone)]
pub struct Program {
    pub vertex: Shader,
    pub fragment: Shader,
    pub uniform: Color,
}
impl Program {
    pub fn link(vertex: Shader, fragment: Shader) -> Result<Self> {
        if fragment.varying.is_some()
            && (vertex.varying_out.is_none() || vertex.varying != fragment.varying)
        {
            return Err("Fragment varying has no matching vertex output");
        }
        Ok(Self {
            vertex,
            fragment,
            uniform: [0.; 4],
        })
    }
}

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
                let n = if n == 0 && !s.is_empty() { 1 } else { n };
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
    fn expr(&mut self, vars: &HashMap<&str, Vec<Input>>) -> Result<Expr> {
        let mut token = self.next()?;
        let constructor = token == "vec4";
        if constructor {
            self.expect("(")?;
            token = self.next()?;
        }
        let mut parts = Vec::new();
        loop {
            if let Some(value) = vars.get(token) {
                parts.extend_from_slice(value)
            } else if constructor {
                let sign = if token == "-" {
                    token = self.next()?;
                    -1.
                } else {
                    1.
                };
                let n = token
                    .parse::<f32>()
                    .map_err(|_| "Expected attribute or floating-point literal")?;
                if !n.is_finite() {
                    return Err("Invalid component");
                }
                parts.push(Input::Number(sign * n));
            } else {
                return Err("Expected a vec4 expression");
            }
            if parts.len() > 4 {
                return Err("Too many components");
            }
            if !constructor {
                break;
            }
            match self.next()? {
                ")" => break,
                "," => token = self.next()?,
                _ => return Err("Expected comma or closing parenthesis"),
            }
        }
        if constructor && parts.len() == 1 {
            parts.resize(4, parts[0]);
        }
        Ok(Expr(
            parts.try_into().map_err(|_| "Expected four components")?,
        ))
    }
}

pub fn compile(source: &str, vertex: bool) -> Result<Shader> {
    if !source.is_ascii() || source.len() > 64 * 1024 {
        return Err("Invalid shader source or shader too large");
    }
    let mut t = Tokens(source);
    let mut attributes = Vec::new();
    let mut vars = HashMap::new();
    let mut uniform = None;
    let mut varying = None;
    let mut precision = vertex;
    loop {
        let kind = t.next()?;
        if kind == "void" {
            break;
        }
        if kind == "precision" {
            if !matches!(t.next()?, "highp" | "mediump" | "lowp") {
                return Err("Invalid precision");
            }
            t.expect("float")?;
            t.expect(";")?;
            precision = true;
            continue;
        }
        let ty = t.next()?;
        let name = t.next()?;
        if name.is_empty()
            || name.starts_with("gl_")
            || name.len() > 256
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || name.as_bytes()[0].is_ascii_digit()
            || vars.contains_key(name)
            || varying.as_deref() == Some(name)
        {
            return Err("Invalid or duplicate identifier");
        }
        match kind {
            "attribute" if vertex && attributes.len() < MAX_ATTRIBUTES => {
                let len = match ty {
                    "vec2" => 2,
                    "vec3" => 3,
                    "vec4" => 4,
                    _ => return Err("Expected a vector attribute"),
                };
                vars.insert(
                    name,
                    (0..len)
                        .map(|i| Input::Attribute(attributes.len(), i))
                        .collect(),
                );
                attributes.push(name.to_owned());
            }
            "varying" if ty == "vec4" && varying.is_none() => {
                varying = Some(name.to_owned());
                if !vertex {
                    vars.insert(name, (0..4).map(Input::Varying).collect());
                }
            }
            "uniform" if !vertex && ty == "vec4" && uniform.is_none() => {
                uniform = Some(name.to_owned());
                vars.insert(name, (0..4).map(Input::Uniform).collect());
            }
            _ => return Err("Unsupported GLSL ES declaration"),
        }
        t.expect(";")?;
    }
    if !precision {
        return Err("Missing default precision for float");
    }
    t.expect("main")?;
    t.expect("(")?;
    match t.next()? {
        "void" => t.expect(")")?,
        ")" => (),
        _ => return Err("Invalid main signature"),
    }
    t.expect("{")?;
    let mut output = None;
    let mut varying_out = None;
    loop {
        let target = t.next()?;
        if target == "}" {
            break;
        }
        t.expect("=")?;
        let expr = t.expr(&vars)?;
        t.expect(";")?;
        if target
            == if vertex {
                "gl_Position"
            } else {
                "gl_FragColor"
            }
        {
            output = Some(expr);
        } else if vertex && Some(target) == varying.as_deref() {
            varying_out = Some(expr);
        } else {
            return Err("Unsupported assignment");
        }
    }
    t.expect("")?;
    Ok(Shader {
        output: output.ok_or("Missing shader output")?,
        attributes,
        varying,
        varying_out,
        uniform,
    })
}
