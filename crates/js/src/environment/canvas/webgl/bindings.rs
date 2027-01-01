use super::*;
macro_rules! constants {
    ($($k:ident=$v:expr),* $(,)?) => {
        $(pub(super) const $k:i32=$v;)*
        pub(super) const CONSTANTS:&[(&str,i32)]=&[$((stringify!($k),$k)),*];
    }
}
constants!(
    NO_ERROR = 0,
    CONTEXT_LOST_WEBGL = 0x9242,
    INVALID_ENUM = super::INVALID_ENUM,
    INVALID_OPERATION = super::INVALID_OPERATION,
    INVALID_VALUE = super::INVALID_VALUE,
    OUT_OF_MEMORY = super::OUT_OF_MEMORY,
    VERTEX_SHADER = 0x8b31,
    FRAGMENT_SHADER = 0x8b30,
    COMPILE_STATUS = 0x8b81,
    LINK_STATUS = 0x8b82,
    ARRAY_BUFFER = 0x8892,
    ELEMENT_ARRAY_BUFFER = 0x8893,
    UNSIGNED_SHORT = 0x1403,
    UNSIGNED_INT = 0x1405,
    FLOAT = 0x1406,
    STATIC_DRAW = 0x88e4,
    DYNAMIC_DRAW = 0x88e8,
    STREAM_DRAW = 0x88e0,
    TRIANGLES = 4,
    DEPTH_TEST = 0xb71,
    SCISSOR_TEST = 0xc11,
    COLOR_BUFFER_BIT = 0x4000,
    DEPTH_BUFFER_BIT = 0x100,
    STENCIL_BUFFER_BIT = 0x400,
    RGBA = 0x1908,
    UNSIGNED_BYTE = 0x1401,
    MAX_VERTEX_ATTRIBS = 0x8869,
    VERSION = 0x1f02,
    VENDOR = 0x1f00,
    RENDERER = 0x1f01,
    SHADING_LANGUAGE_VERSION = 0x8b8c,
    RED_BITS = 0xd52,
    GREEN_BITS = 0xd53,
    BLUE_BITS = 0xd54,
    ALPHA_BITS = 0xd55,
    DEPTH_BITS = 0xd56,
    STENCIL_BITS = 0xd57,
    VIEWPORT = 0xba2,
    SCISSOR_BOX = 0xc10,
);
pub(super) const METHODS: &[(&str, usize)] = &[
    ("drawingBufferWidth", 0),
    ("drawingBufferHeight", 0),
    ("__list", 0),
    ("getParameter", 1),
    ("getContextAttributes", 0),
    ("getError", 0),
    ("isContextLost", 0),
    ("clearColor", 4),
    ("clearDepth", 1),
    ("clear", 1),
    ("enable", 1),
    ("disable", 1),
    ("viewport", 4),
    ("scissor", 4),
    ("readPixels", 7),
    ("createShader", 1),
    ("shaderSource", 2),
    ("compileShader", 1),
    ("getShaderParameter", 2),
    ("getShaderInfoLog", 1),
    ("createProgram", 0),
    ("attachShader", 2),
    ("linkProgram", 1),
    ("getProgramParameter", 2),
    ("getProgramInfoLog", 1),
    ("useProgram", 1),
    ("getAttribLocation", 2),
    ("getUniformLocation", 2),
    ("uniform4f", 5),
    ("createBuffer", 0),
    ("bindBuffer", 2),
    ("bufferData", 3),
    ("vertexAttribPointer", 6),
    ("enableVertexAttribArray", 1),
    ("disableVertexAttribArray", 1),
    ("getExtension", 1),
    ("getSupportedExtensions", 0),
    ("drawElements", 4),
    ("drawArrays", 3),
];

impl Gl {
    fn parameter(&mut self, ctx: &mut Ctx, key: i32) -> Js {
        Ok(match key {
            VERSION => Value::str("WebGL 1.0 (Browser experimental subset)"),
            SHADING_LANGUAGE_VERSION => {
                Value::str("WebGL GLSL ES 1.0 (Browser experimental subset)")
            }
            VENDOR => Value::str("Lucid Softworks"),
            RENDERER if self.surface.gpu.is_some() => Value::str("Browser GPU rasterizer"),
            RENDERER => Value::str("Browser CPU rasterizer"),
            MAX_VERTEX_ATTRIBS => Num(MAX_ATTRIBUTES as f64),
            RED_BITS | GREEN_BITS | BLUE_BITS | ALPHA_BITS => Num(8.),
            STENCIL_BITS => Num(0.),
            DEPTH_BITS => Num(32.),
            DEPTH_TEST => Bool(self.surface.depth_test),
            SCISSOR_TEST => Bool(self.surface.scissor.is_some()),
            VIEWPORT | SCISSOR_BOX => {
                let ctor = global(ctx, "Int32Array")?;
                let rect = if key == VIEWPORT {
                    self.surface.viewport
                } else {
                    self.scissor
                };
                let values = array(ctx, rect.map(f64::from));
                ctx.construct_value(ctor, &[values])?
            }
            _ => {
                self.fail(INVALID_ENUM)?;
                Null
            }
        })
    }
    pub(super) fn call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let b = arg(args, 1);
        let number = |ctx: &mut Ctx, v: &Value| ctx.coerce_number(v).map(int);
        match op {
            "getSupportedExtensions" => {
                return Ok(ctx.make_array(vec![Value::str("OES_element_index_uint")]))
            }
            "isContextLost" => return Ok(Bool(false)),
            "getError" => return Ok(Num(std::mem::take(&mut self.error).into())),
            "getParameter" => {
                let key = number(ctx, a)?;
                return self.parameter(ctx, key);
            }
            "getContextAttributes" => {
                return object(
                    ctx,
                    &[
                        ("alpha", Bool(true)),
                        ("depth", Bool(true)),
                        ("antialias", Bool(false)),
                        ("stencil", Bool(false)),
                        ("premultipliedAlpha", Bool(false)),
                        ("preserveDrawingBuffer", Bool(true)),
                    ],
                )
            }
            "clearColor" => {
                self.surface.clear_color = values(ctx, args)?.map(|v| v.clamp(0., 1.) as f32)
            }
            "clearDepth" => self.surface.clear_depth = ctx.coerce_number(a)?.clamp(0., 1.) as f32,
            "clear" => {
                let mask = number(ctx, a)?;
                if mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) != 0 {
                    return self.fail(INVALID_VALUE);
                }
                self.surface
                    .clear(mask & COLOR_BUFFER_BIT != 0, mask & DEPTH_BUFFER_BIT != 0);
            }
            "enable" | "disable" => {
                let on = op == "enable";
                match number(ctx, a)? {
                    DEPTH_TEST => self.surface.depth_test = on,
                    SCISSOR_TEST => self.surface.scissor = on.then_some(self.scissor),
                    _ => return self.fail(INVALID_ENUM),
                }
            }
            "viewport" | "scissor" => {
                let rect: Rect = values(ctx, args)?.map(int);
                if rect[2] < 0 || rect[3] < 0 {
                    return self.fail(INVALID_VALUE);
                }
                if op == "viewport" {
                    self.surface.viewport = rect
                } else {
                    self.scissor = rect;
                    if self.surface.scissor.is_some() {
                        self.surface.scissor = Some(rect)
                    }
                }
            }
            "readPixels" => {
                let [x, y, w, h, format, ty] = values(ctx, args)?.map(int);
                if format != RGBA || ty != UNSIGNED_BYTE {
                    return self.fail(INVALID_ENUM);
                }
                if w < 0 || h < 0 {
                    return self.fail(INVALID_VALUE);
                }
                let len = w as u64 * h as u64 * 4;
                let dest = arg(args, 6);
                if len > MAX_BYTES as u64
                    || ctx
                        .typed_array_raw(dest)
                        .is_none_or(|(_, n, _)| n > MAX_BYTES)
                    || ctx
                        .uint8array_bytes(dest)
                        .is_none_or(|v| v.len() < len as usize)
                {
                    return self.fail(INVALID_OPERATION);
                }
                let mut out = vec![0; len as usize];
                if !self.surface.sync() {
                    self.lose();
                    return Ok(Undefined);
                }
                self.surface.read([x, y, w, h], &mut out);
                if !ctx.typed_array_set_bytes(dest, &out) {
                    return self.fail(INVALID_OPERATION);
                }
            }
            "createShader" => {
                let vertex = match number(ctx, a)? {
                    VERTEX_SHADER => true,
                    FRAGMENT_SHADER => false,
                    _ => {
                        self.fail(INVALID_ENUM)?;
                        return Ok(Null);
                    }
                };
                return self.shaders.add(
                    ctx,
                    "WebGLShader",
                    Shader {
                        vertex,
                        ..Default::default()
                    },
                    &mut self.error,
                );
            }
            "shaderSource" | "compileShader" | "getShaderParameter" | "getShaderInfoLog" => {
                let Some(i) = self.shaders.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                if op == "shaderSource" {
                    let src = ctx.coerce_string(b)?;
                    if src.len() > 65536 {
                        return self.fail(INVALID_VALUE);
                    }
                    let used = self
                        .shaders
                        .0
                        .iter()
                        .map(|(_, s)| s.source.len())
                        .sum::<usize>()
                        - self.shaders[i].source.len();
                    if src.len() + used > 1 << 20 {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    self.shaders[i].source = src.to_string();
                    return Ok(Undefined);
                }
                let s = &mut self.shaders[i];
                match op {
                    "compileShader" => match shader::compile(&s.source, s.vertex) {
                        Ok(compiled) => {
                            s.compiled = Some(compiled);
                            s.log = "";
                        }
                        Err(log) => {
                            s.compiled = None;
                            s.log = log;
                        }
                    },
                    "getShaderParameter" if number(ctx, b)? == COMPILE_STATUS => {
                        return Ok(Bool(s.compiled.is_some()))
                    }
                    "getShaderInfoLog" => return Ok(Value::str(s.log)),
                    _ => return self.fail(INVALID_ENUM),
                }
            }
            "createProgram" => {
                return self
                    .programs
                    .add(ctx, "WebGLProgram", Program::default(), &mut self.error)
            }
            "useProgram" if matches!(a, Null) => self.current = None,
            "attachShader"
            | "linkProgram"
            | "getProgramParameter"
            | "getProgramInfoLog"
            | "useProgram"
            | "getAttribLocation"
            | "getUniformLocation" => {
                let Some(i) = self.programs.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                let p = &mut self.programs[i];
                match op {
                    "attachShader" => {
                        let Some(j) = self.shaders.find(ctx, b) else {
                            return self.fail(INVALID_OPERATION);
                        };
                        let stage = &mut p.stages[usize::from(!self.shaders[j].vertex)];
                        if stage.is_some() {
                            return self.fail(INVALID_OPERATION);
                        }
                        *stage = Some(j);
                    }
                    "linkProgram" => self.link(i),
                    "getProgramParameter" if number(ctx, b)? == LINK_STATUS => {
                        return Ok(Bool(p.linked.is_some()))
                    }
                    "getProgramParameter" => return self.fail(INVALID_ENUM),
                    "getProgramInfoLog" => return Ok(Value::str(p.log)),
                    _ => {
                        let Some(linked) = &p.linked else {
                            return self.fail(INVALID_OPERATION);
                        };
                        if op == "useProgram" {
                            self.current = Some(i)
                        } else {
                            let key = ctx.coerce_string(b)?;
                            if op == "getAttribLocation" {
                                return Ok(Num(linked
                                    .vertex
                                    .attributes
                                    .iter()
                                    .position(|name| name.as_str() == &*key)
                                    .map_or(-1., |n| n as f64)));
                            }
                            if linked.fragment.uniform.as_deref() != Some(&key) {
                                return Ok(Null);
                            }
                            return self.locations.add(
                                ctx,
                                "WebGLUniformLocation",
                                (i, p.generation),
                                &mut self.error,
                            );
                        }
                    }
                }
            }
            "uniform4f" => {
                if matches!(a, Null) {
                    return Ok(Undefined);
                }
                let Some(j) = self.locations.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                let (i, generation) = self.locations[j];
                if Some(i) != self.current || self.programs[i].generation != generation {
                    return self.fail(INVALID_OPERATION);
                }
                let Some(p) = self.programs[i].linked.as_mut() else {
                    return self.fail(INVALID_OPERATION);
                };
                p.uniform = values(ctx, &args[1..])?.map(|v| v as f32);
            }
            "createBuffer" => {
                return self
                    .buffers
                    .add(ctx, "WebGLBuffer", Buffer::default(), &mut self.error)
            }
            "bindBuffer" | "bufferData" => {
                let target = number(ctx, a)?;
                let binding = match target {
                    ARRAY_BUFFER => &mut self.array,
                    ELEMENT_ARRAY_BUFFER => &mut self.element,
                    _ => return self.fail(INVALID_ENUM),
                };
                if op == "bindBuffer" {
                    if matches!(b, Null) {
                        *binding = None
                    } else if let Some(i) = self.buffers.find(ctx, b) {
                        if self.buffers[i].target.is_some_and(|other| other != target) {
                            return self.fail(INVALID_OPERATION);
                        }
                        self.buffers[i].target = Some(target);
                        *binding = Some(i)
                    } else {
                        return self.fail(INVALID_OPERATION);
                    }
                } else {
                    if !matches!(
                        number(ctx, arg(args, 2))?,
                        STATIC_DRAW | DYNAMIC_DRAW | STREAM_DRAW
                    ) {
                        return self.fail(INVALID_ENUM);
                    }
                    let Some(i) = *binding else {
                        return self.fail(INVALID_OPERATION);
                    };
                    // Check the native view length before taking a snapshot.
                    // A script can shadow byteLength with an arbitrary value.
                    let Some((_, len, _)) = ctx.typed_array_raw(b) else {
                        return self.fail(INVALID_VALUE);
                    };
                    let total = self
                        .buffers
                        .0
                        .iter()
                        .map(|(_, v)| v.bytes.len())
                        .sum::<usize>()
                        - self.buffers[i].bytes.len();
                    if len > MAX_BYTES - total {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    let Some(bytes) = ctx.typed_array_bytes(b) else {
                        return self.fail(INVALID_VALUE);
                    };
                    self.buffers[i].bytes = bytes;
                }
            }
            "enableVertexAttribArray" | "disableVertexAttribArray" | "vertexAttribPointer" => {
                let Some(attr) = self.attrs.get_mut(number(ctx, a)? as usize) else {
                    return self.fail(INVALID_VALUE);
                };
                if op == "vertexAttribPointer" {
                    let n = number(ctx, b)?;
                    if number(ctx, arg(args, 2))? != FLOAT {
                        return self.fail(INVALID_ENUM);
                    }
                    let stride = number(ctx, arg(args, 4))?;
                    // GLintptr is wider than the 32-bit enum arguments. An
                    // oversized byte offset must never wrap back into the buffer.
                    let Ok(offset) = i32::try_from(ctx.coerce_number(arg(args, 5))? as i64) else {
                        return self.fail(INVALID_VALUE);
                    };
                    if !(1..=4).contains(&n) || !(0..=255).contains(&stride) || offset < 0 {
                        return self.fail(INVALID_VALUE);
                    }
                    if stride % 4 != 0 || offset % 4 != 0 || self.array.is_none() {
                        return self.fail(INVALID_OPERATION);
                    }
                    attr.buffer = self.array;
                    attr.components = n as usize;
                    attr.stride = if stride == 0 { 4 * n } else { stride } as usize;
                    attr.offset = offset as usize;
                } else {
                    attr.enabled = op == "enableVertexAttribArray"
                }
            }
            "drawElements" => {
                let [mode, count, ty] = values(ctx, args)?.map(int);
                let Ok(offset) = i32::try_from(ctx.coerce_number(arg(args, 3))? as i64) else {
                    return self.fail(INVALID_VALUE);
                };
                if mode != TRIANGLES {
                    return self.fail(INVALID_ENUM);
                }
                let width = match ty {
                    UNSIGNED_BYTE => 1,
                    UNSIGNED_SHORT => 2,
                    UNSIGNED_INT if self.uint_indices => 4,
                    _ => return self.fail(INVALID_ENUM),
                };
                return self.draw(offset, count, Some(width));
            }
            "drawArrays" => {
                let [mode, first, count] = values(ctx, args)?.map(int);
                if mode != TRIANGLES {
                    return self.fail(INVALID_ENUM);
                }
                return self.draw(first, count, None);
            }
            _ => unreachable!(),
        }
        Ok(Undefined)
    }
}
