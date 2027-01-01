use super::*;
pub(super) fn valid_string(s: &str) -> bool {
    s.bytes().all(|c| {
        matches!(c,9..=13|32..=126) && !matches!(c, b'"' | b'$' | b'\'' | b'@' | b'\\' | b'`')
    })
}

impl Gl {
    fn parameter(&mut self, ctx: &mut Ctx, key: i32) -> Js {
        Ok(match key {
            vertex_array::BINDING if self.vao_enabled => self.vaos.object(self.vao),
            VERSION => Value::str("WebGL 1.0 (Browser)"),
            SHADING_LANGUAGE_VERSION => Value::str("WebGL GLSL ES 1.0 (Browser)"),
            VENDOR => Value::str("Lucid Softworks"),
            #[cfg(feature = "experimental-webgl")]
            RENDERER if self.gpu.as_ref().is_some_and(|gpu| gpu.active) => {
                Value::str("Browser GPU rasterizer")
            }
            RENDERER => Value::str("Browser CPU rasterizer"),
            MAX_VERTEX_ATTRIBS => Num(MAX_ATTRIBUTES as f64),
            RED_BITS..=STENCIL_BITS => {
                Num(self.framebuffer_bits()[(key - RED_BITS) as usize].into())
            }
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
            _ => return self.state_parameter(ctx, key),
        })
    }
    pub(super) fn call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let b = arg(args, 1);
        let number = |ctx: &mut Ctx, v: &Value| ctx.coerce_number(v).map(int);
        match op {
            "isContextLost" => return Ok(Bool(false)),
            "getSupportedExtensions" => {
                return Ok(ctx.make_array(vec![
                    Value::str("OES_element_index_uint"),
                    Value::str("OES_vertex_array_object"),
                    Value::str("OES_texture_float"),
                    Value::str("WEBGL_lose_context"),
                ]))
            }
            "getError" => return Ok(Num(std::mem::take(&mut self.error).into())),
            "getParameter" => {
                let key = number(ctx, a)?;
                return self.parameter(ctx, key);
            }
            "getContextAttributes" => {
                return object(
                    ctx,
                    &[
                        ("alpha", Bool(self.options.alpha)),
                        ("depth", Bool(self.options.depth)),
                        ("antialias", Bool(false)),
                        ("powerPreference", Value::str("default")),
                        ("desynchronized", Bool(false)),
                        ("failIfMajorPerformanceCaveat", Bool(false)),
                        ("stencil", Bool(self.options.stencil)),
                        ("premultipliedAlpha", Bool(self.options.premultiplied)),
                        ("preserveDrawingBuffer", Bool(self.options.preserve)),
                    ],
                )
            }
            "drawingBufferStorage" => {
                let format = number(ctx, a)?;
                let [w, h] = [number(ctx, b)?, number(ctx, &args[2])?];
                if !self.options.alpha {
                    return self.reject(op, INVALID_OPERATION);
                }
                if format != RGBA8 {
                    return self.reject(op, INVALID_ENUM);
                }
                if !(0..=4096).contains(&w) || !(0..=4096).contains(&h) {
                    return self.reject(op, INVALID_VALUE);
                }
                self.reset_buffer(drawing_size(w.max(1).into(), h.max(1).into()))
            }
            "clearColor" => {
                self.surface.clear_color = values(ctx, args)?.map(|v| v.clamp(0., 1.) as f32)
            }
            "clearDepth" => self.surface.clear_depth = ctx.coerce_number(a)?.clamp(0., 1.) as f32,
            "clear" => {
                let mask = number(ctx, a)?;
                if mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) != 0 {
                    return self.reject(op, INVALID_VALUE);
                }
                if self.frames.current.is_none() && mask != 0 {
                    self.presented = None;
                    #[cfg(feature = "experimental-webgl")]
                    if let Some(gpu) = self.gpu.as_mut().filter(|gpu| gpu.active) {
                        if self.surface.mask == [true; 4] {
                            gpu.clear(
                                self.surface.bounds(),
                                (mask & COLOR_BUFFER_BIT != 0).then_some(self.surface.clear_color),
                                (mask & DEPTH_BUFFER_BIT != 0
                                    && self.surface.has_depth
                                    && self.surface.depth_mask)
                                    .then_some(self.surface.clear_depth),
                            );
                        } else if !gpu.fallback(&mut self.surface) {
                            return Ok(Undefined);
                        }
                    }
                }
                self.surface
                    .clear(mask & COLOR_BUFFER_BIT != 0, mask & DEPTH_BUFFER_BIT != 0);
                if mask & STENCIL_BUFFER_BIT != 0 {
                    self.surface.clear_stencil(
                        self.state.clear_stencil as u8,
                        self.state.stencil[0].write as u8,
                    )
                }
            }
            "viewport" | "scissor" => {
                let rect: Rect = values(ctx, args)?.map(int);
                if rect[2] < 0 || rect[3] < 0 {
                    return self.reject(op, INVALID_VALUE);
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
                    return self.reject(op, INVALID_ENUM);
                }
                if w < 0 || h < 0 {
                    return self.reject(op, INVALID_VALUE);
                }
                let row = w as u64 * 4;
                let stride = row.next_multiple_of(self.textures.pack as u64);
                let len = if h == 0 {
                    0
                } else {
                    stride * (h as u64 - 1) + row
                };
                let dest = arg(args, 6);
                if matches!(dest, Null | Undefined) {
                    return self.reject(op, INVALID_VALUE);
                }
                let Some((dest, kind, n)) = crate::encoding::pixel_view(ctx, dest)? else {
                    return self.reject(op, INVALID_OPERATION);
                };
                if len > MAX_BYTES as u64
                    || !matches!(kind, 1 | 2)
                    || n > MAX_BYTES
                    || n < len as usize
                {
                    return self.reject(op, INVALID_OPERATION);
                }
                if len == 0 {
                    return Ok(Undefined);
                }
                let [width, height] = self.surface.size;
                let covered = x >= 0
                    && y >= 0
                    && x.saturating_add(w) <= width as i32
                    && y.saturating_add(h) <= height as i32;
                let mut out = if covered && (stride == row || h == 1) {
                    vec![0; len as usize]
                } else {
                    let Some(mut bytes) = ctx.typed_array_bytes(&dest) else {
                        return self.reject(op, INVALID_OPERATION);
                    };
                    bytes.truncate(len as usize);
                    bytes
                };
                self.surface
                    .read_strided([x, y, w, h], stride as usize, &mut out);
                if !ctx.typed_array_set_bytes(&dest, &out) {
                    return self.reject(op, INVALID_OPERATION);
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
            "getShaderSource" | "shaderSource" | "compileShader" | "getShaderParameter"
            | "getShaderInfoLog" => {
                let Some(i) = self.shaders.find(ctx, a) else {
                    let error = if self.shaders.deleted(ctx, a) {
                        INVALID_VALUE
                    } else {
                        INVALID_OPERATION
                    };
                    return self.reject(op, error);
                };
                if op == "shaderSource" {
                    let src = ctx.coerce_string(b)?;
                    if src.len() > 1 << 20 {
                        return self.reject(op, INVALID_VALUE);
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
                    "getShaderSource" => return Ok(Value::str(&s.source)),
                    "getShaderParameter" => {
                        return Ok(match number(ctx, b)? {
                            COMPILE_STATUS => Bool(s.compiled.is_some()),
                            DELETE_STATUS => Bool(s.deleted),
                            SHADER_TYPE => Num(if s.vertex {
                                VERTEX_SHADER
                            } else {
                                FRAGMENT_SHADER
                            } as f64),
                            _ => return self.reject(op, INVALID_ENUM),
                        })
                    }
                    "getShaderInfoLog" => return Ok(Value::str(s.log)),
                    _ => return self.reject(op, INVALID_ENUM),
                }
            }
            "createProgram" => {
                return self
                    .programs
                    .add(ctx, "WebGLProgram", Program::default(), &mut self.error)
            }
            "useProgram" if matches!(a, Null | Undefined) => self.switch(None),
            "detachShader"
            | "getAttachedShaders"
            | "getActiveUniform"
            | "getActiveAttrib"
            | "validateProgram"
            | "bindAttribLocation"
            | "getUniform"
            | "attachShader"
            | "linkProgram"
            | "getProgramParameter"
            | "getProgramInfoLog"
            | "useProgram"
            | "getAttribLocation"
            | "getUniformLocation" => {
                let Some(i) = self.programs.find(ctx, a) else {
                    let error = if self.programs.deleted(ctx, a) {
                        INVALID_VALUE
                    } else {
                        INVALID_OPERATION
                    };
                    return self.reject(op, error);
                };
                let p = &mut self.programs[i];
                match op {
                    "getAttachedShaders" => {
                        return Ok(ctx.make_array(
                            p.stages
                                .iter()
                                .flatten()
                                .map(|i| self.shaders.object(Some(*i)))
                                .collect(),
                        ))
                    }
                    "validateProgram" => p.validated = p.linked.is_some(),
                    "bindAttribLocation" => {
                        let index = number(ctx, b)? as usize;
                        if index >= MAX_ATTRIBUTES {
                            return self.reject(op, INVALID_VALUE);
                        }
                        let name = ctx.coerce_string(arg(args, 2))?.to_string();
                        if name.starts_with("gl_")
                            || name.starts_with("webgl_")
                            || name.starts_with("_webgl_")
                        {
                            return self.reject(op, INVALID_OPERATION);
                        }
                        if !valid_string(&name) || name.len() > 256 || p.bindings.len() >= 256 {
                            return self.reject(op, INVALID_VALUE);
                        }
                        p.bindings.insert(name, index);
                    }
                    "detachShader" | "attachShader" => {
                        let Some(j) = self.shaders.find(ctx, b) else {
                            return self.reject(op, INVALID_OPERATION);
                        };
                        let stage = &mut p.stages[usize::from(!self.shaders[j].vertex)];
                        if op == "detachShader" {
                            if *stage != Some(j) {
                                return self.reject(op, INVALID_OPERATION);
                            }
                            *stage = None;
                            self.release_shaders();
                            return Ok(Undefined);
                        }
                        if stage.is_some() {
                            return self.reject(op, INVALID_OPERATION);
                        }
                        *stage = Some(j);
                    }
                    "linkProgram" => self.link(i),
                    "getProgramParameter" => {
                        return Ok(match number(ctx, b)? {
                            LINK_STATUS => Bool(p.linked.is_some()),
                            VALIDATE_STATUS => Bool(p.validated),
                            DELETE_STATUS => Bool(p.deleted),
                            ATTACHED_SHADERS => Num(p.stages.iter().flatten().count() as f64),
                            ACTIVE_ATTRIBUTES => {
                                Num(p.linked.as_ref().map_or(0, |p| p.vertex.attributes.len())
                                    as f64)
                            }
                            ACTIVE_UNIFORMS => {
                                Num(p.linked.as_ref().map_or(0, |p| {
                                    p.uniforms.iter().filter(|v| v.element == 0).count()
                                }) as f64)
                            }
                            _ => return self.reject(op, INVALID_ENUM),
                        })
                    }
                    "getProgramInfoLog" => return Ok(Value::str(p.log)),
                    _ => {
                        let Some(linked) = &p.linked else {
                            return self.reject(
                                op,
                                if matches!(op, "getActiveAttrib" | "getActiveUniform") {
                                    INVALID_VALUE
                                } else {
                                    INVALID_OPERATION
                                },
                            );
                        };
                        if op == "useProgram" {
                            self.switch(Some(i))
                        } else {
                            if op == "getUniform" {
                                let Some(j) = lifetime::uniform_index(ctx, b, a, p.generation)
                                else {
                                    return self.reject(op, INVALID_OPERATION);
                                };
                                let ty = linked.uniforms[j].ty;
                                let data = &linked.data[j][..shader::width(ty)];
                                if ty == BOOL {
                                    return Ok(Bool(data[0] != 0.));
                                }
                                if (BOOL_VEC2..=BOOL_VEC4).contains(&ty) {
                                    return Ok(ctx.make_array(
                                        data.iter().map(|v| Bool(*v != 0.)).collect(),
                                    ));
                                }
                                if data.len() == 1 {
                                    return Ok(Num(data[0].into()));
                                }
                                return typed(
                                    ctx,
                                    if (INT_VEC2..=INT_VEC4).contains(&ty) {
                                        "Int32Array"
                                    } else {
                                        "Float32Array"
                                    },
                                    data.iter().map(|v| *v as f64),
                                );
                            }
                            if matches!(op, "getActiveAttrib" | "getActiveUniform") {
                                let vars = if op == "getActiveAttrib" {
                                    &linked.vertex.attributes
                                } else {
                                    &linked.uniforms
                                };
                                let Some(v) = vars
                                    .iter()
                                    .filter(|v| v.element == 0)
                                    .nth(number(ctx, b)? as usize)
                                else {
                                    self.fail(INVALID_VALUE)?;
                                    return Ok(Null);
                                };
                                let info = instance(ctx, "WebGLActiveInfo")?;
                                readonly(ctx, &info, "name", Value::str(&v.name))?;
                                readonly(ctx, &info, "type", Num(v.ty.into()))?;
                                readonly(ctx, &info, "size", Num(v.count as f64))?;
                                return Ok(info);
                            }
                            let key = ctx.coerce_string(b)?;
                            if key.len() > 256 || !valid_string(&key) {
                                return self.reject(op, INVALID_VALUE);
                            }
                            if op == "getAttribLocation" {
                                return Ok(Num(linked
                                    .vertex
                                    .attributes
                                    .iter()
                                    .find(|a| a.name == *key)
                                    .map_or(-1., |a| a.slot as f64)));
                            }
                            if key.starts_with("gl_") {
                                return Ok(Null);
                            }
                            let Some(j) = linked.uniforms.iter().position(|u| {
                                u.name == *key
                                    || u.array && u.name.strip_suffix("[0]") == Some(&*key)
                            }) else {
                                return Ok(Null);
                            };
                            return lifetime::location(ctx, a, p.generation, j);
                        }
                    }
                }
            }
            op if op.starts_with("uniform") => {
                if matches!(a, Null | Undefined) {
                    return Ok(Undefined);
                }
                let Some(i) = self.current else {
                    return self.reject(op, INVALID_OPERATION);
                };
                let program = self.programs.object(Some(i));
                let Some(j) =
                    lifetime::uniform_index(ctx, a, &program, self.programs[i].generation)
                else {
                    return self.reject(op, INVALID_OPERATION);
                };
                let Some(p) = self.programs[i].linked.as_mut() else {
                    return self.reject(op, INVALID_OPERATION);
                };
                let ty = p.uniforms[j].ty;
                let n = shader::width(ty);
                let matrix = op.starts_with("uniformMatrix");
                let integer = op.ends_with('i') || op.ends_with("iv");
                let count = op.bytes().find(u8::is_ascii_digit).unwrap() as usize - 48;
                if integer
                    != matches!(
                        ty,
                        INT | INT_VEC2 | INT_VEC3 | INT_VEC4 | SAMPLER_2D | SAMPLER_CUBE
                    )
                    && !(BOOL..=BOOL_VEC4).contains(&ty)
                    || matrix != (FLOAT_MAT2..=FLOAT_MAT4).contains(&ty)
                    || n != if matrix { count * count } else { count }
                {
                    return self.reject(op, INVALID_OPERATION);
                }
                if matrix && b.boolean_value(ctx) {
                    return self.reject(op, INVALID_VALUE);
                }
                let view = arg(args, if matrix { 2 } else { 1 });
                let u = &p.uniforms[j];
                let vector = op.ends_with('v');
                let len = if vector {
                    if let Some((kind, _, _)) = ctx.typed_array_raw(view) {
                        if kind != if integer { 5 } else { 7 } {
                            return Err(ctx.make_error("TypeError", "Invalid uniform array type"));
                        }
                    }
                    super::number(ctx, view, "length")? as usize
                } else {
                    n
                };
                if len < n || !len.is_multiple_of(n) {
                    return self.reject(op, INVALID_VALUE);
                }
                if !u.array && len > n {
                    return self.reject(op, INVALID_OPERATION);
                }
                let count = (len / n).min(u.count - u.element);
                let mut updates = Vec::with_capacity(count);
                for element in 0..count {
                    let mut data = [0.; 16];
                    for (k, v) in data.iter_mut().take(n).enumerate() {
                        let x = if vector {
                            super::number(ctx, view, &(element * n + k).to_string())?
                        } else {
                            ctx.coerce_number(&args[k + 1])?
                        };
                        *v = if integer { int(x) as f32 } else { x as f32 };
                    }
                    if matches!(ty, SAMPLER_2D | SAMPLER_CUBE) && !(0.0..8.0).contains(&data[0]) {
                        return self.reject(op, INVALID_VALUE);
                    }
                    updates.push(data);
                }
                p.data[j..j + count].copy_from_slice(&updates);
            }
            "createBuffer" => {
                return self.buffers.add(
                    ctx,
                    "WebGLBuffer",
                    Buffer {
                        usage: STATIC_DRAW,
                        ..Buffer::default()
                    },
                    &mut self.error,
                )
            }
            "getBufferParameter" | "bufferSubData" | "bindBuffer" | "bufferData" => {
                let target = number(ctx, a)?;
                let binding = match target {
                    ARRAY_BUFFER => &mut self.array,
                    ELEMENT_ARRAY_BUFFER => &mut self.element,
                    _ => return self.reject(op, INVALID_ENUM),
                };
                if op == "bindBuffer" {
                    if matches!(b, Null | Undefined) {
                        *binding = None
                    } else if let Some(i) = self.buffers.find(ctx, b) {
                        if self.buffers[i].deleted
                            || self.buffers[i].target.is_some_and(|other| other != target)
                        {
                            return self.reject(op, INVALID_OPERATION);
                        }
                        self.buffers[i].target = Some(target);
                        *binding = Some(i)
                    } else {
                        return self.reject(op, INVALID_OPERATION);
                    }
                } else {
                    let Some(i) = *binding else {
                        return self.reject(op, INVALID_OPERATION);
                    };
                    if op == "getBufferParameter" {
                        return Ok(match number(ctx, b)? {
                            BUFFER_SIZE => Num(self.buffers[i].bytes.len() as f64),
                            BUFFER_USAGE => Num(self.buffers[i].usage.into()),
                            _ => return self.reject(op, INVALID_ENUM),
                        });
                    }
                    let sub = op == "bufferSubData";
                    let usage = if sub {
                        self.buffers[i].usage
                    } else {
                        number(ctx, arg(args, 2))?
                    };
                    if !matches!(usage, STATIC_DRAW | DYNAMIC_DRAW | STREAM_DRAW) {
                        return self.reject(op, INVALID_ENUM);
                    }
                    let src = if sub { arg(args, 2) } else { b };
                    let offset = if sub {
                        let offset = ctx.coerce_number(b)?;
                        if offset.is_finite() {
                            offset as i64
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    let (view, len) = match crate::encoding::upload_view(ctx, src) {
                        Ok((view, len)) => (Some(view), len),
                        Err(error) if sub => return Err(error),
                        Err(_) if matches!(src, Null | Undefined) => {
                            return self.reject(op, INVALID_VALUE)
                        }
                        Err(_) => {
                            let size = ctx.coerce_number(src)?.trunc();
                            if size < 0. {
                                return self.reject(op, INVALID_VALUE);
                            }
                            (None, if size.is_finite() { size as usize } else { 0 })
                        }
                    };
                    if sub {
                        let view = view.unwrap();
                        let buf = &mut self.buffers[i].bytes;
                        if offset < 0 || len > buf.len() || (offset as usize) > buf.len() - len {
                            return self.reject(op, INVALID_VALUE);
                        }
                        let Some(bytes) = ctx.typed_array_bytes(&view) else {
                            return self.reject(op, INVALID_VALUE);
                        };
                        buf[offset as usize..][..len].copy_from_slice(&bytes);
                        return Ok(Undefined);
                    }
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
                    let bytes = if let Some(view) = view {
                        let Some(bytes) = ctx.typed_array_bytes(&view) else {
                            return self.reject(op, INVALID_VALUE);
                        };
                        bytes
                    } else {
                        vec![0; len]
                    };
                    self.buffers[i].usage = usage;
                    self.buffers[i].bytes = bytes;
                }
            }
            "enableVertexAttribArray" | "disableVertexAttribArray" | "vertexAttribPointer" => {
                let Some(attr) = self.attrs.get_mut(number(ctx, a)? as usize) else {
                    return self.reject(op, INVALID_VALUE);
                };
                if op == "vertexAttribPointer" {
                    let n = number(ctx, b)?;
                    let ty = number(ctx, arg(args, 2))?;
                    let bytes = match ty {
                        FLOAT => 4,
                        BYTE | UNSIGNED_BYTE => 1,
                        SHORT | UNSIGNED_SHORT => 2,
                        _ => return self.reject(op, INVALID_ENUM),
                    };
                    let stride = number(ctx, arg(args, 4))?;
                    // GLintptr is wider than the 32-bit enum arguments. An
                    // oversized byte offset must never wrap back into the buffer.
                    let Ok(offset) = i32::try_from(ctx.coerce_number(arg(args, 5))? as i64) else {
                        return self.reject(op, INVALID_VALUE);
                    };
                    if !(1..=4).contains(&n) || !(0..=255).contains(&stride) || offset < 0 {
                        return self.reject(op, INVALID_VALUE);
                    }
                    if stride % bytes != 0
                        || offset % bytes != 0
                        || (self.array.is_none() && offset != 0)
                    {
                        return self.reject(op, INVALID_OPERATION);
                    }
                    attr.ty = ty;
                    attr.normalized = args[3].boolean_value(ctx);
                    attr.bytes = bytes as usize;
                    attr.raw_stride = stride;
                    attr.buffer = self.array;
                    attr.components = n as usize;
                    attr.stride = if stride == 0 { bytes * n } else { stride } as usize;
                    attr.offset = offset as usize;
                } else {
                    attr.enabled = op == "enableVertexAttribArray"
                }
            }
            "drawElements" => {
                let [mode, count, ty] = values(ctx, args)?.map(int);
                let offset = ctx.coerce_number(arg(args, 3))? as i64;
                if !(POINTS..=TRIANGLE_FAN).contains(&mode) {
                    return self.reject(op, INVALID_ENUM);
                }
                let width = match ty {
                    UNSIGNED_BYTE => 1,
                    UNSIGNED_SHORT => 2,
                    UNSIGNED_INT if self.uint_indices => 4,
                    _ => return self.reject(op, INVALID_ENUM),
                };
                return self.draw(mode, offset, count, Some(width));
            }
            "drawArrays" => {
                let [mode, first, count] = values(ctx, args)?.map(int);
                if !(POINTS..=TRIANGLE_FAN).contains(&mode) {
                    return self.reject(op, INVALID_ENUM);
                }
                return self.draw(mode, first.into(), count, None);
            }
            op if op.starts_with("delete") || op.starts_with("is") && op != "isEnabled" => {
                return self.resource(ctx, op, a)
            }
            op if op.contains("Framebuffer")
                || op.contains("Renderbuffer")
                || op.starts_with("framebuffer")
                || op == "renderbufferStorage" =>
            {
                return self.framebuffer(ctx, op, args)
            }
            op if op.contains("Tex")
                || op.starts_with("tex")
                || matches!(op, "generateMipmap" | "pixelStorei") =>
            {
                return self.texture(ctx, op, args)
            }
            _ => return self.state_call(ctx, op, args),
        }
        Ok(Undefined)
    }
}
