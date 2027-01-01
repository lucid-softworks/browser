use super::*;
macro_rules! constants {
    ($($k:ident=$v:expr),* $(,)?) => {
        $(pub(super) const $k:i32=$v;)*
        pub(super) const CONSTANTS:&[(&str,i32)]=&[$((stringify!($k),$k)),*];
    }
}
constants!(
    NO_ERROR = 0,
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
    POINTS = 0,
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

const PACKED_SIGNED: i32 = 0x8D9F;
fn packed(format: i32) -> bool {
    matches!(
        format,
        PACKED_SIGNED | version2::UNSIGNED_INT_2_10_10_10_REV
    )
}
impl Attribute {
    pub(super) fn byte_size(&self) -> usize {
        if packed(self.format) {
            4
        } else {
            self.components * self.width()
        }
    }
    pub(super) fn read(&self, bytes: &[u8]) -> [f64; 4] {
        if packed(self.format) {
            let word = u32::from_ne_bytes(bytes[..4].try_into().unwrap());
            return std::array::from_fn(|i| {
                let bits = if i == 3 { 2 } else { 10 };
                let field = word >> (10 * i);
                let (value, max) = if self.format == PACKED_SIGNED {
                    (
                        ((field << (32 - bits)) as i32 >> (32 - bits)) as f64,
                        ((1 << (bits - 1)) - 1) as f64,
                    )
                } else {
                    let mask = (1 << bits) - 1;
                    ((field & mask) as f64, mask as f64)
                };
                if self.normalized {
                    (value / max).max(-1.)
                } else {
                    value
                }
            });
        }
        let mut result = [0., 0., 0., 1.];
        for (value, part) in result[..self.components]
            .iter_mut()
            .zip(bytes.chunks_exact(self.width()))
        {
            *value = self.decode(part);
        }
        result
    }

    pub(super) fn width(&self) -> usize {
        match self.format {
            version2::BYTE | UNSIGNED_BYTE => 1,
            version2::SHORT | UNSIGNED_SHORT | version2::HALF_FLOAT => 2,
            _ => 4,
        }
    }
    pub(super) fn decode(&self, bytes: &[u8]) -> f64 {
        let (value, max) = match self.format {
            version2::HALF_FLOAT => {
                return version2::formats::half_attribute(bytes.try_into().unwrap())
            }
            version2::BYTE => (bytes[0] as i8 as f64, i8::MAX as f64),
            UNSIGNED_BYTE => (bytes[0] as f64, u8::MAX as f64),
            version2::SHORT => (
                i16::from_ne_bytes(bytes.try_into().unwrap()) as f64,
                i16::MAX as f64,
            ),
            UNSIGNED_SHORT => (
                u16::from_ne_bytes(bytes.try_into().unwrap()) as f64,
                u16::MAX as f64,
            ),
            version2::INT => (
                i32::from_ne_bytes(bytes.try_into().unwrap()) as f64,
                i32::MAX as f64,
            ),
            UNSIGNED_INT => (
                u32::from_ne_bytes(bytes.try_into().unwrap()) as f64,
                u32::MAX as f64,
            ),
            _ => return f64::from(f32::from_ne_bytes(bytes.try_into().unwrap())),
        };
        if self.normalized {
            (value / max).max(-1.)
        } else {
            value
        }
    }
}
impl Gl {
    fn parameter(&mut self, ctx: &mut Ctx, key: i32) -> Js {
        Ok(match key {
            VERSION if self.v2.is_some() => Value::str("WebGL 2.0 (Browser experimental subset)"),
            SHADING_LANGUAGE_VERSION if self.v2.is_some() => {
                Value::str("WebGL GLSL ES 3.00 (Browser experimental subset)")
            }
            VERSION => Value::str("WebGL 1.0 (Browser experimental subset)"),
            SHADING_LANGUAGE_VERSION => {
                Value::str("WebGL GLSL ES 1.0 (Browser experimental subset)")
            }
            VENDOR => Value::str("Lucid Softworks"),
            RENDERER => Value::str("Browser CPU rasterizer"),
            MAX_VERTEX_ATTRIBS => Num(self.attribute_limit() as f64),
            RED_BITS | GREEN_BITS | BLUE_BITS | ALPHA_BITS => {
                Num(self.color_bits((key - RED_BITS) as usize).into())
            }
            STENCIL_BITS => Num(self.attachment_bits()[1].into()),
            DEPTH_BITS => Num(self.attachment_bits()[0].into()),
            DEPTH_TEST => Bool(self.surface.depth_test),
            SCISSOR_TEST => Bool(self.surface.scissor.is_some()),
            version2::COLOR_WRITEMASK if self.v2.is_some() => {
                ctx.make_array(self.surface.tests.color_mask.map(Bool).to_vec())
            }
            0x86a3 | 0x846e | 0x846d if self.v2.is_some() => {
                let ctor = global(
                    ctx,
                    if key == 0x86a3 {
                        "Uint32Array"
                    } else {
                        "Float32Array"
                    },
                )?;
                let data = if key == 0x86a3 {
                    self.v2.as_ref().unwrap().compressed_formats(ctx)
                } else {
                    array(
                        ctx,
                        [
                            1.,
                            if key == 0x846d {
                                f64::from(MAX_POINT_SIZE)
                            } else {
                                1.
                            },
                        ],
                    )
                };
                ctx.construct_value(ctor, &[data])?
            }
            version2::DEPTH_RANGE if self.v2.is_some() => {
                let ctor = global(ctx, "Float32Array")?;
                let data = array(ctx, self.surface.tests.range.map(f64::from));
                ctx.construct_value(ctor, &[data])?
            }
            version2::COLOR_CLEAR_VALUE if self.v2.is_some() => {
                let ctor = global(ctx, "Float32Array")?;
                let data = array(ctx, self.surface.clear_color.map(f64::from));
                ctx.construct_value(ctor, &[data])?
            }
            version2::BLEND_COLOR if self.v2.is_some() => {
                let ctor = global(ctx, "Float32Array")?;
                let data = array(ctx, self.surface.blend.constant.map(f64::from));
                ctx.construct_value(ctor, &[data])?
            }
            0x0d50 if self.v2.is_some() => Num(4.),
            0x0d3a if self.v2.is_some() => {
                let ctor = global(ctx, "Int32Array")?;
                let dims = array(ctx, [4096., 4096.]);
                ctx.construct_value(ctor, &[dims])?
            }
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
            _ if self.v2.is_some() => return self.parameter2(key),
            _ => {
                self.fail(INVALID_ENUM)?;
                Null
            }
        })
    }
    pub(super) fn call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        if self.v2.is_some()
            && op.starts_with("delete")
            && matches!(args.first(), Some(Null | Undefined))
        {
            return Ok(Undefined);
        }
        let result = self.dispatch(ctx, op, args)?;
        if self.v2.is_none() || !matches!(result, Undefined) {
            return Ok(result);
        }
        // Validation errors still return the Web IDL result type. Void
        // commands such as getBufferSubData keep their undefined result.
        Ok(match op {
            "getUniformBlockIndex" => Num(u32::MAX as f64),
            "getFragDataLocation" => Num(-1.),
            "checkFramebufferStatus" | "getVertexAttribOffset" => Num(0.),
            "getBufferParameter"
            | "getProgramInfoLog"
            | "getShaderInfoLog"
            | "getShaderSource"
            | "getShaderPrecisionFormat"
            | "getFramebufferAttachmentParameter"
            | "getRenderbufferParameter"
            | "getProgramParameter"
            | "getShaderParameter"
            | "getTexParameter"
            | "getUniform"
            | "getActiveUniform"
            | "getActiveAttrib"
            | "getVertexAttrib"
            | "getSamplerParameter"
            | "getQueryParameter"
            | "getSyncParameter"
            | "getIndexedParameter"
            | "getInternalformatParameter"
            | "getActiveUniforms"
            | "getUniformIndices"
            | "getActiveUniformBlockParameter"
            | "getActiveUniformBlockName"
            | "getAttachedShaders"
            | "getUniformLocation"
            | "getTransformFeedbackVarying"
            | "getQuery" => Null,
            _ => Undefined,
        })
    }
    fn dispatch(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let b = arg(args, 1);
        let number = |ctx: &mut Ctx, v: &Value| ctx.coerce_number(v).map(int);
        if matches!(
            op,
            "clear"
                | "readPixels"
                | "drawArrays"
                | "drawElements"
                | "drawArraysInstanced"
                | "drawElementsInstanced"
                | "clearBufferfv"
                | "clearBufferfi"
                | "clearBufferiv"
                | "clearBufferuiv"
                | "drawRangeElements"
        ) && !self.complete(op == "readPixels")
        {
            return self.fail(version2::INVALID_FRAMEBUFFER_OPERATION);
        }
        match op {
            "getSupportedExtensions" if self.v2.is_some() => return Ok(version2::supported(ctx)),
            "getSupportedExtensions" => {
                return Ok(ctx.make_array(vec![Value::str("OES_element_index_uint")]))
            }
            "getError" => return Ok(Num(std::mem::take(&mut self.error).into())),
            "getParameter" => {
                let key = number(ctx, a)?;
                return self.parameter(ctx, key);
            }
            "getContextAttributes" => {
                let attributes = object(
                    ctx,
                    &[
                        ("alpha", Bool(self.surface.channels == 4)),
                        ("depth", Bool(self.surface.planes.bits[0] != 0)),
                        ("antialias", Bool(!self.surface.extra.is_empty())),
                        ("stencil", Bool(self.surface.planes.bits[1] != 0)),
                        ("premultipliedAlpha", Bool(self.surface.premultiplied)),
                        ("preserveDrawingBuffer", Bool(self.preserve)),
                    ],
                )?;
                if self.v2.is_some() {
                    ctx.member_set(&attributes, "desynchronized", Bool(false))?;
                    ctx.member_set(&attributes, "failIfMajorPerformanceCaveat", Bool(false))?;
                    ctx.member_set(&attributes, "powerPreference", Value::str("default"))?;
                }
                return Ok(attributes);
            }
            "clearColor" => {
                let float = self.v2.as_ref().is_some_and(|v| v.float_color());
                self.surface.clear_color = values(ctx, args)?.map(|v| {
                    if float {
                        v as f32
                    } else {
                        v.clamp(0., 1.) as f32
                    }
                })
            }
            "clearDepth" => self.surface.clear_depth = ctx.coerce_number(a)?.clamp(0., 1.) as f32,
            "clear" => {
                let mask = number(ctx, a)?;
                if mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) != 0 {
                    return self.fail(INVALID_VALUE);
                }
                if mask & COLOR_BUFFER_BIT != 0 {
                    if (0..4).any(|i| self.draw_surface(i).is_some_and(|s| s.class.integer())) {
                        return self.fail(INVALID_OPERATION);
                    }
                    if self.v2.as_ref().is_some_and(|v| v.discard()) {
                        return Ok(Undefined);
                    }
                    for index in 0..4 {
                        if let Some(dst) = self.draw_surface(index) {
                            dst.clear(true, false)
                        }
                    }
                }
                self.clear_planes(
                    (mask & DEPTH_BUFFER_BIT != 0).then_some(self.surface.clear_depth),
                    (mask & STENCIL_BUFFER_BIT != 0).then_some(self.surface.tests.clear),
                );
            }
            "enable" | "disable" => {
                let on = op == "enable";
                match number(ctx, a)? {
                    0x8c89 if self.v2.is_some() => self.v2.as_mut().unwrap().set_discard(on),
                    0x0bd0 if self.v2.is_some() => self.surface.tests.dither = on,
                    0x809e if self.v2.is_some() => self.surface.tests.alpha_coverage = on,
                    0x80a0 if self.v2.is_some() => self.surface.tests.coverage_enabled = on,
                    0x8037 if self.v2.is_some() => self.surface.tests.offset_enabled = on,
                    version2::CULL_FACE if self.v2.is_some() => self.surface.tests.cull = on,
                    version2::STENCIL_TEST if self.v2.is_some() => self.surface.tests.stencil = on,
                    version2::BLEND if self.v2.is_some() => self.surface.blend.enabled = on,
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
                if self
                    .read_surface()
                    .is_some_and(|s| !std::ptr::eq(s, &self.surface) && !s.extra.is_empty())
                {
                    return self.fail(INVALID_OPERATION);
                }
                let [x, y, w, h, format, ty] = values(ctx, args)?.map(int);
                let Some(src) = self.read_surface() else {
                    return self.fail(INVALID_OPERATION);
                };
                let integer = src.class.integer();
                let expected = if integer {
                    version2::RGBA_INTEGER
                } else {
                    RGBA
                };
                let packed = src.bits == [10, 10, 10, 2]
                    && !integer
                    && ty == version2::UNSIGNED_INT_2_10_10_10_REV;
                if format != expected || !packed && ty != src.class.read_type() {
                    if self.v2.is_some() && version2::color_read_enums(format, ty) {
                        return self.fail(INVALID_OPERATION);
                    }
                    return self.fail(INVALID_ENUM);
                }
                let element = if integer || packed || ty == FLOAT {
                    4
                } else {
                    1
                };
                let bpp = if packed { 4 } else { 4 * element };
                if w < 0 || h < 0 {
                    return self.fail(INVALID_VALUE);
                }
                let store = self.v2.as_ref().map(|v| v.pack_params).unwrap_or_default();
                let Some((first, stride, len)) = store.layout([w as usize, h as usize], bpp) else {
                    return self.fail(INVALID_OPERATION);
                };
                // Validate against the entire requested rectangle, but leave
                // pixels outside the framebuffer untouched. Compute bounds in
                // i64 so a minimum GLint origin can be negated safely.
                let clip = |origin: i32, length: i32, edge: usize| {
                    let relative =
                        |v: i64| (v - i64::from(origin)).clamp(0, i64::from(length)) as usize;
                    let skip = relative(0);
                    (skip, relative(edge as i64) - skip)
                };
                let (left, cols) = clip(x, w, src.size[0]);
                let (bottom, rows) = clip(y, h, src.size[1]);
                let row_bytes = cols * bpp;
                let first = first + bottom * stride + left * bpp;
                let x = x.max(0);
                let y = y.max(0);
                let copy_rows = |src: &Surface, bytes: &mut [u8], pitch: usize| {
                    if rows == 0 || cols == 0 {
                        return;
                    }
                    for (row, out) in bytes.chunks_mut(pitch).take(rows).enumerate() {
                        let y = y + row as i32;
                        let line = &mut out[..row_bytes];
                        if element == 4 {
                            for (k, pixel) in line.chunks_exact_mut(bpp).enumerate() {
                                let x = x as usize + k;
                                let value = src.resolved_words(
                                    (src.size[1] - 1 - y as usize) * src.size[0] + x,
                                );
                                if packed {
                                    let mut raw = 0u32;
                                    for (c, v) in value.into_iter().enumerate() {
                                        let scale = if c == 3 { 3. } else { 1023. };
                                        raw |= ((f32::from_bits(v) * scale).round() as u32)
                                            << (10 * c);
                                    }
                                    pixel.copy_from_slice(&raw.to_ne_bytes());
                                    continue;
                                }
                                for (dst, word) in
                                    pixel.as_chunks_mut::<4>().0.iter_mut().zip(value)
                                {
                                    dst.copy_from_slice(&word.to_ne_bytes())
                                }
                            }
                        } else {
                            src.read([x, y, cols as i32, 1], line)
                        }
                    }
                };
                let dest = arg(args, 6);
                if let Some(buffer) = self.v2.as_ref().and_then(|v| v.pack()) {
                    if self.locked_buffer(buffer) {
                        return self.fail(INVALID_OPERATION);
                    }
                    let Some(offset) = dest.as_num_opt() else {
                        return self.fail(INVALID_OPERATION);
                    };
                    if offset < 0. || offset > MAX_BYTES as f64 {
                        return self.fail(INVALID_VALUE);
                    }
                    let start = offset as usize;
                    if !start.is_multiple_of(element)
                        || start + len > self.buffers[buffer].bytes.len()
                    {
                        return self.fail(INVALID_OPERATION);
                    }
                    let Some(src) = self.read_surface() else {
                        return self.fail(INVALID_OPERATION);
                    };
                    if rows != 0 && cols != 0 {
                        let mut out =
                            self.buffers[buffer].bytes[start + first..start + len].to_vec();
                        copy_rows(src, &mut out, stride);
                        self.buffers[buffer].bytes[start + first..start + len]
                            .copy_from_slice(&out);
                    }
                    return Ok(Undefined);
                }
                if self.v2.is_some() && matches!(dest, Null) {
                    return self.fail(INVALID_VALUE);
                }
                let start = if self.v2.is_some() && args.len() > 7 {
                    version2::view_offset(ctx.coerce_number(arg(args, 7))?)
                } else {
                    0
                };
                let kind = match ty {
                    FLOAT => 7,
                    version2::INT => 5,
                    UNSIGNED_INT | version2::UNSIGNED_INT_2_10_10_10_REV => 6,
                    _ => 1,
                };
                let view = if self.v2.is_some() {
                    version2::pixel_view(ctx, dest)?
                } else {
                    ctx.typed_array_raw(dest).map(|(k, n, _)| (k, n))
                };
                let Some((_, capacity)) = view.filter(|&(k, n)| {
                    (self.v2.is_some() || n <= MAX_BYTES) && (k == kind || kind == 1 && k == 2)
                }) else {
                    return self.fail(INVALID_OPERATION);
                };
                let Some(start) = start.checked_mul(element).filter(|&v| v <= capacity) else {
                    return self.fail(INVALID_VALUE);
                };
                if len > capacity - start {
                    return self.fail(INVALID_OPERATION);
                }
                if rows == 0 || cols == 0 {
                    return Ok(Undefined);
                }
                let mut out = vec![0; row_bytes * rows];
                copy_rows(src, &mut out, row_bytes);
                if stride == row_bytes {
                    if !version2::write_view(ctx, dest, start + first, &out)? {
                        return self.fail(INVALID_OPERATION);
                    }
                } else {
                    // Pack padding can be live shared memory. Only write pixels.
                    for (row, bytes) in out.chunks_exact(row_bytes).enumerate() {
                        if !version2::write_view(ctx, dest, start + first + row * stride, bytes)? {
                            return self.fail(INVALID_OPERATION);
                        }
                    }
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
                return self.new_shader(ctx, vertex);
            }
            "shaderSource" | "compileShader" | "getShaderParameter" | "getShaderInfoLog" => {
                let Some(i) = self.shaders.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                if !self.shader_live(i) {
                    return self.fail(INVALID_VALUE);
                }
                if op == "shaderSource" {
                    let src = ctx.coerce_string(b)?;
                    if src.len() > 65536 && self.v2.is_none() {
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
                    "compileShader" => {
                        match shader::compile(&s.source, s.vertex, self.v2.is_some()) {
                            Ok(compiled) => {
                                s.compiled = Some(compiled);
                                s.log = "";
                            }
                            Err(log) => {
                                s.compiled = None;
                                s.log = log;
                            }
                        }
                    }
                    "getShaderParameter" if number(ctx, b)? == COMPILE_STATUS => {
                        return Ok(Bool(s.compiled.is_some()))
                    }
                    "getShaderParameter" if self.v2.is_some() => {
                        return match number(ctx, b)? {
                            version2::SHADER_TYPE => Ok(Num(if s.vertex {
                                VERTEX_SHADER
                            } else {
                                FRAGMENT_SHADER
                            } as f64)),
                            version2::DELETE_STATUS => Ok(Bool(s.deleted)),
                            _ => self.fail(INVALID_ENUM),
                        }
                    }
                    "getShaderInfoLog" => return Ok(Value::str(s.log)),
                    _ => return self.fail(INVALID_ENUM),
                }
            }
            "createProgram" => return self.new_program(ctx),
            "useProgram" if self.capturing() => return self.fail(INVALID_OPERATION),
            "useProgram" if matches!(a, Null) => self.switch_program(None),
            "attachShader"
            | "detachShader"
            | "validateProgram"
            | "getAttachedShaders"
            | "linkProgram"
            | "getProgramParameter"
            | "getProgramInfoLog"
            | "useProgram"
            | "getAttribLocation"
            | "getUniformLocation" => {
                let invalid = |gl: &mut Self, error| {
                    gl.fail(error)?;
                    Ok(match op {
                        "getAttribLocation" => Num(-1.),
                        "getUniformLocation" => Null,
                        _ => Undefined,
                    })
                };
                let Some(i) = self.programs.find(ctx, a) else {
                    if op == "getAttachedShaders" {
                        // The Web IDL parameter is non-nullable. A program
                        // created in another context passes the type check
                        // but fails WebGL's ownership check.
                        let foreign = ctx
                            .realm_resource_for_host::<Contexts>(&ctx.global_this())
                            .is_some_and(|contexts| {
                                contexts.entries.borrow().iter().any(|entry| {
                                    entry.state.upgrade().is_some_and(|gl| {
                                        gl.try_borrow()
                                            .is_ok_and(|s| s.programs.find(ctx, a).is_some())
                                    })
                                })
                            });
                        if !foreign {
                            return Err(ctx.make_error("TypeError", "Expected a WebGLProgram"));
                        }
                    }
                    return invalid(self, INVALID_OPERATION);
                };
                if !self.program_live(i) {
                    return invalid(self, INVALID_VALUE);
                }
                if matches!(op, "attachShader" | "detachShader") {
                    let Some(j) = self.shaders.find(ctx, b) else {
                        return self.fail(INVALID_OPERATION);
                    };
                    if !self.shader_live(j) {
                        return self.fail(INVALID_VALUE);
                    }
                    let stage = &mut self.programs[i].stages[usize::from(!self.shaders[j].vertex)];
                    if op == "attachShader" && stage.is_none() {
                        *stage = Some(j)
                    } else if op == "detachShader" && *stage == Some(j) {
                        *stage = None;
                        self.release_shader(j)
                    } else {
                        return self.fail(INVALID_OPERATION);
                    }
                    return Ok(Undefined);
                }
                if op == "linkProgram" && self.program_captured(i) {
                    return self.fail(INVALID_OPERATION);
                }
                let p = &mut self.programs[i];
                match op {
                    "getAttachedShaders" => {
                        return Ok(ctx.make_array(
                            p.stages
                                .iter()
                                .flatten()
                                .map(|&j| self.shaders.value(Some(j)))
                                .collect(),
                        ))
                    }
                    "validateProgram" => {
                        p.validated = false;
                        if let Some(linked) = &p.linked {
                            match linked.sampler_types() {
                                Ok(_) => {
                                    p.validated = true;
                                    p.log = "";
                                }
                                Err(reason) => p.log = reason,
                            }
                        }
                    }
                    "linkProgram" => self.link(i),
                    "getProgramParameter" if number(ctx, b)? == LINK_STATUS => {
                        return Ok(Bool(p.linked.is_some()))
                    }
                    "getProgramParameter"
                        if self.v2.is_some()
                            && number(ctx, b)? == version2::ACTIVE_UNIFORM_BLOCKS =>
                    {
                        return Ok(Num(p.linked.as_ref().map_or(0, |p| p.blocks.len()) as f64))
                    }
                    "getProgramParameter" if self.v2.is_some() => {
                        return match number(ctx, b)? {
                            0x8c83 => {
                                Ok(Num(p.linked.as_ref().map_or(0, |p| p.feedback.len()) as f64))
                            }
                            0x8c7f => Ok(Num(if p.linked.as_ref().is_some_and(|p| p.separate) {
                                0x8c8d
                            } else {
                                0x8c8c
                            } as f64)),
                            version2::DELETE_STATUS => Ok(Bool(p.deleted)),
                            version2::VALIDATE_STATUS => Ok(Bool(p.validated)),
                            version2::ATTACHED_SHADERS => {
                                Ok(Num(p.stages.iter().flatten().count() as f64))
                            }
                            version2::ACTIVE_ATTRIBUTES => Ok(Num(p
                                .linked
                                .as_ref()
                                .map_or(0, |v| v.vertex.reflected_attributes().count())
                                as f64)),
                            version2::ACTIVE_UNIFORMS => Ok(Num(p.linked.as_ref().map_or(0, |v| {
                                v.block_members().count() + v.reflected_uniforms().count()
                            })
                                as f64)),
                            _ => self.fail(INVALID_ENUM),
                        }
                    }
                    "getProgramParameter" => return self.fail(INVALID_ENUM),
                    "getProgramInfoLog" => return Ok(Value::str(p.log)),
                    _ => {
                        let Some(linked) = &p.linked else {
                            return invalid(self, INVALID_OPERATION);
                        };
                        if op == "useProgram" {
                            self.switch_program(Some(i))
                        } else {
                            let key = ctx.coerce_string(b)?;
                            if self.v2.is_some() && !valid_glsl_name(&key) {
                                self.fail(INVALID_VALUE)?;
                                return Ok(if op == "getAttribLocation" {
                                    Num(-1.)
                                } else {
                                    Null
                                });
                            }
                            if op == "getAttribLocation" {
                                return Ok(Num(linked
                                    .vertex
                                    .attributes
                                    .iter()
                                    .position(|name| !name.is_empty() && name.as_str() == &*key)
                                    .map_or(-1., |n| linked.locations[n] as f64)));
                            }
                            if key.starts_with("gl_") {
                                return Ok(Null);
                            }
                            let Some((slot, index)) = linked
                                .uniforms
                                .iter()
                                .enumerate()
                                .find_map(|(j, u)| u.element(&key).map(|k| (j, k)))
                            else {
                                return Ok(Null);
                            };
                            return self.locations.add(
                                ctx,
                                (i, p.generation, slot, index),
                                &mut self.error,
                            );
                        }
                    }
                }
            }
            op if op.starts_with("uniform") && op != "uniformBlockBinding" => {
                return self.set_uniform(ctx, op, args)
            }
            "getUniform" | "getActiveUniform" | "getActiveAttrib" | "getFragDataLocation" => {
                return self.reflect(ctx, op, a, b)
            }
            "createBuffer" => return self.create_buffer(ctx),
            "bindBuffer" | "bufferData" | "getBufferParameter" => {
                let target = number(ctx, a)?;
                let legacy = self.v2.is_none();
                let binding = match target {
                    ARRAY_BUFFER => &mut self.array,
                    ELEMENT_ARRAY_BUFFER => &mut self.element,
                    _ => match self.v2.as_mut().and_then(|v| v.binding(target)) {
                        Some(slot) => slot,
                        None => return self.fail(INVALID_ENUM),
                    },
                };
                if op == "bindBuffer" {
                    if matches!(b, Null) {
                        *binding = None
                    } else if let Some(i) = self.buffers.locate(ctx, b) {
                        if self.buffers[i].deleted
                            || self.buffers[i].target.is_some_and(|other| {
                                other != target
                                    && !matches!(
                                        target,
                                        version2::COPY_READ_BUFFER | version2::COPY_WRITE_BUFFER
                                    )
                                    && (legacy
                                        || other == ELEMENT_ARRAY_BUFFER
                                        || target == ELEMENT_ARRAY_BUFFER)
                            })
                        {
                            return self.fail(INVALID_OPERATION);
                        }
                        self.buffers[i].target.get_or_insert(target);
                        *binding = Some(i)
                    } else {
                        return self.fail(INVALID_OPERATION);
                    }
                } else {
                    if op == "getBufferParameter" {
                        let Some(i) = *binding else {
                            return self.fail(INVALID_OPERATION);
                        };
                        return match number(ctx, b)? {
                            0x8764 => Ok(Num(self.buffers[i].bytes.len() as f64)),
                            0x8765 => Ok(Num(match self.buffers[i].usage {
                                0 => STATIC_DRAW,
                                v => v,
                            } as f64)),
                            _ => self.fail(INVALID_ENUM),
                        };
                    }
                    let usage = number(ctx, arg(args, 2))?;
                    if !matches!(usage, STATIC_DRAW | DYNAMIC_DRAW | STREAM_DRAW)
                        && (legacy
                            || !matches!(
                                usage,
                                0x88e1 | 0x88e2 | 0x88e5 | 0x88e6 | 0x88e9 | 0x88ea
                            ))
                    {
                        return self.fail(INVALID_ENUM);
                    }
                    let Some(i) = *binding else {
                        return self.fail(INVALID_OPERATION);
                    };
                    if self.locked_buffer(i) {
                        return self.fail(INVALID_OPERATION);
                    }
                    // Check the native view length before taking a snapshot.
                    // A script can shadow byteLength with an arbitrary value.
                    let view = if legacy {
                        None
                    } else {
                        version2::buffer_view(ctx, b, args.len() == 3)?
                    };
                    let allocation = if !legacy
                        && view.is_none()
                        && !matches!(b, Null | Undefined)
                        && args.len() == 3
                    {
                        Some(ctx.coerce_number(b)?.trunc())
                    } else {
                        None
                    };
                    let b = view.as_ref().unwrap_or(b);
                    let range = if view.is_some() {
                        let Some(range) = version2::view_range(ctx, b, &args[3..])? else {
                            return self.fail(INVALID_VALUE);
                        };
                        Some(range)
                    } else {
                        None
                    };
                    let len = if let Some(range) = &range {
                        range.len()
                    } else if let Some(size) = allocation {
                        if size < 0. {
                            return self.fail(INVALID_VALUE);
                        }
                        size as usize
                    } else if let Some((_, len, _)) = ctx.typed_array_raw(b) {
                        len
                    } else {
                        return self.fail(INVALID_VALUE);
                    };
                    // A VAO may have released the last native reference since
                    // createBuffer. Recheck the budget before rejecting a resize.
                    let available = |gl: &Gl| {
                        MAX_BYTES
                            - gl.buffers
                                .0
                                .iter()
                                .map(|(_, v)| v.bytes.len())
                                .sum::<usize>()
                            + gl.buffers[i].bytes.len()
                    };
                    if len > available(self) {
                        if legacy || len > MAX_BYTES {
                            return self.fail(OUT_OF_MEMORY);
                        }
                        self.collect_buffers();
                        if len > available(self) {
                            return self.fail(OUT_OF_MEMORY);
                        }
                    }
                    let bytes = if allocation.is_some() {
                        vec![0; len]
                    } else if let Some(range) = range {
                        let Some(bytes) = version2::read_view(ctx, b, range)? else {
                            return self.fail(INVALID_VALUE);
                        };
                        bytes
                    } else if let Some(bytes) = ctx.typed_array_bytes(b) {
                        bytes
                    } else {
                        return self.fail(INVALID_VALUE);
                    };
                    self.buffers[i].usage = usage;
                    self.buffers[i].bytes = bytes;
                }
            }
            "enableVertexAttribArray"
            | "disableVertexAttribArray"
            | "vertexAttribPointer"
            | "vertexAttribIPointer" => {
                let limit = self.attribute_limit();
                let Some(attr) = self.attrs[..limit].get_mut(number(ctx, a)? as usize) else {
                    return self.fail(INVALID_VALUE);
                };
                if matches!(op, "vertexAttribPointer" | "vertexAttribIPointer") {
                    let integer = op == "vertexAttribIPointer";
                    let n = number(ctx, b)?;
                    let format = number(ctx, arg(args, 2))?;
                    let integral = matches!(
                        format,
                        version2::BYTE
                            | UNSIGNED_BYTE
                            | version2::SHORT
                            | UNSIGNED_SHORT
                            | version2::INT
                            | UNSIGNED_INT
                    );
                    let valid = if self.v2.is_none() {
                        format == FLOAT
                    } else {
                        integral
                            || !integer
                                && (matches!(format, FLOAT | version2::HALF_FLOAT)
                                    || packed(format))
                    };
                    if !valid {
                        return self.fail(INVALID_ENUM);
                    }
                    if packed(format) && n != 4 {
                        return self.fail(INVALID_OPERATION);
                    }
                    let stride = number(ctx, arg(args, if integer { 3 } else { 4 }))?;
                    // GLintptr is wider than the 32-bit enum arguments. An
                    // oversized byte offset must never wrap back into the buffer.
                    let Ok(offset) = i32::try_from(
                        ctx.coerce_number(arg(args, if integer { 4 } else { 5 }))? as i64,
                    ) else {
                        return self.fail(INVALID_VALUE);
                    };
                    if !(1..=4).contains(&n) || !(0..=255).contains(&stride) || offset < 0 {
                        return self.fail(INVALID_VALUE);
                    }
                    let width = Attribute {
                        format,
                        ..Default::default()
                    }
                    .width() as i32;
                    if stride % width != 0
                        || offset % width != 0
                        || self.array.is_none() && (offset != 0 || self.v2.is_none())
                    {
                        return self.fail(INVALID_OPERATION);
                    }
                    attr.format = format;
                    attr.integer = integer.then_some(matches!(
                        format,
                        UNSIGNED_BYTE | UNSIGNED_SHORT | UNSIGNED_INT
                    ));
                    attr.normalized = !integer && arg(args, 3).boolean_value(ctx);
                    attr.raw_stride = stride;
                    attr.buffer = self.array;
                    attr.components = n as usize;
                    attr.stride = if stride == 0 {
                        attr.byte_size()
                    } else {
                        stride as usize
                    };
                    attr.offset = offset as usize;
                } else {
                    attr.enabled = op == "enableVertexAttribArray"
                }
            }
            "drawElements" | "drawElementsInstanced" => {
                let [mode, count, ty] = values(ctx, args)?.map(int);
                let raw_offset = ctx.coerce_number(arg(args, 3))? as i64;
                let Ok(offset) = i32::try_from(raw_offset) else {
                    return self.fail(if self.v2.is_some() && raw_offset > 0 {
                        INVALID_OPERATION
                    } else {
                        INVALID_VALUE
                    });
                };
                if mode != TRIANGLES && (self.v2.is_none() || !(0..=6).contains(&mode)) {
                    return self.fail(INVALID_ENUM);
                }
                let width = match ty {
                    UNSIGNED_BYTE => 1,
                    UNSIGNED_SHORT => 2,
                    UNSIGNED_INT if self.uint_indices => 4,
                    _ => return self.fail(INVALID_ENUM),
                };
                return self.draw(
                    mode,
                    offset,
                    count,
                    Some(width),
                    if op == "drawElements" {
                        1
                    } else {
                        number(ctx, arg(args, 4))?
                    },
                );
            }
            "drawArrays" | "drawArraysInstanced" => {
                let [mode, first, count] = values(ctx, args)?.map(int);
                if mode != TRIANGLES && (self.v2.is_none() || !(0..=6).contains(&mode)) {
                    return self.fail(INVALID_ENUM);
                }
                return self.draw(
                    mode,
                    first,
                    count,
                    None,
                    if op == "drawArrays" {
                        1
                    } else {
                        number(ctx, arg(args, 3))?
                    },
                );
            }
            _ => return self.call2(ctx, op, args),
        }
        Ok(Undefined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl2_half_and_packed_vertex_components() {
        let mut a = Attribute {
            format: version2::HALF_FLOAT,
            components: 2,
            ..Default::default()
        };
        let half = [0x3800_u16, 0xc000].map(u16::to_ne_bytes).concat();
        assert_eq!(a.byte_size(), 4);
        assert_eq!(a.read(&half), [0.5, -2., 0., 1.]);
        a.format = PACKED_SIGNED;
        a.components = 4;
        let data = (512u32 | (511 << 10) | (1023 << 20) | (2 << 30)).to_ne_bytes();
        assert_eq!(a.byte_size(), 4);
        assert_eq!(a.read(&data), [-512., 511., -1., -2.]);
        a.normalized = true;
        assert_eq!(a.read(&data), [-1., 1., -1. / 511., -1.]);
        a.format = version2::UNSIGNED_INT_2_10_10_10_REV;
        assert_eq!(a.read(&data), [512. / 1023., 511. / 1023., 1., 2. / 3.]);
    }
}
