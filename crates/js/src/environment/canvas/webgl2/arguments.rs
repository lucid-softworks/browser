//! Web IDL argument conversion can invoke script, including nested calls
//! on the same context. Finish it in parameter order before borrowing GL.
use super::*;

// Float32List, Int32List and Uint32List are Web IDL unions. A matching
// typed array uses its internal view, even if script shadows length or
// Symbol.iterator. Other objects must supply an iterator.
pub(super) fn list_length(ctx: &mut Ctx, list: &Value) -> Js<usize> {
    // The raw view length is in bytes. Only 32-bit views reach this
    // path. Shared buffers use the intrinsic getter instead of a pointer.
    if let Some((_, bytes, _)) = ctx.typed_array_raw(list) {
        return Ok(bytes / 4);
    }
    if ctx
        .invoke(
            collections::root(ctx, "clone.view"),
            Undefined,
            std::slice::from_ref(list),
        )?
        .boolean_value(ctx)
    {
        return Ok(ctx
            .invoke(
                collections::root(ctx, "webgl.typed.length"),
                list.clone(),
                &[],
            )?
            .as_num_opt()
            .unwrap_or_default() as usize);
    }
    Ok(ctx
        .member_get(list, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize)
}

enum Sequence {
    String,
    Unsigned,
    Number,
}

#[derive(Clone, Copy)]
enum Parameter {
    Number,
    Text,
    Required(&'static str),
    Nullable(&'static str),
    Buffer,
    // Booleans and DOM image sources do not need numeric coercion.
    Pass,
    Names,
    Enums,
    List,
}

// Fixed numeric signatures use their registered arity. Mixed signatures
// also describe optional offsets so unused trailing arguments stay untouched.
fn parameters(name: &str, arity: usize, supplied: usize) -> &'static [Parameter] {
    use Parameter::*;
    match name {
        "getExtension" => &[Text],
        "bindAttribLocation" => &[Required("WebGLProgram"), Number, Text],
        "getAttribLocation"
        | "getUniformLocation"
        | "getFragDataLocation"
        | "getUniformBlockIndex" => &[Required("WebGLProgram"), Text],
        "shaderSource" => &[Required("WebGLShader"), Text],
        "drawBuffers" => &[Enums],
        "getUniformIndices" => &[Required("WebGLProgram"), Names],
        "transformFeedbackVaryings" => &[Required("WebGLProgram"), Names, Number],
        "getActiveUniforms" => &[Required("WebGLProgram"), Enums, Number],
        "invalidateFramebuffer" => &[Number, Enums],
        "invalidateSubFramebuffer" => &[Number, Enums, Number, Number, Number, Number],
        "vertexAttribPointer" => &[Number, Number, Number, Pass, Number, Number],
        "bindBuffer" => &[Number, Nullable("WebGLBuffer")],
        "bindFramebuffer" => &[Number, Nullable("WebGLFramebuffer")],
        "bindRenderbuffer" => &[Number, Nullable("WebGLRenderbuffer")],
        "bindTexture" => &[Number, Nullable("WebGLTexture")],
        "beginQuery" => &[Number, Required("WebGLQuery")],
        "bindSampler" => &[Number, Nullable("WebGLSampler")],
        "bindTransformFeedback" => &[Number, Nullable("WebGLTransformFeedback")],
        "sampleCoverage" => &[Number],
        "bindBufferBase" => &[Number, Number, Nullable("WebGLBuffer")],
        "framebufferRenderbuffer" => &[Number, Number, Number, Nullable("WebGLRenderbuffer")],
        "framebufferTexture2D" => &[Number, Number, Number, Nullable("WebGLTexture"), Number],
        "framebufferTextureLayer" => &[Number, Number, Nullable("WebGLTexture"), Number, Number],
        "bindBufferRange" => &[Number, Number, Nullable("WebGLBuffer"), Number, Number],
        "getBufferSubData" | "bufferSubData" => &[Number, Number, Buffer, Number, Number],
        "bufferData" => &[Number, Buffer, Number, Number, Number],
        "readPixels" => &[
            Number, Number, Number, Number, Number, Number, Buffer, Number,
        ],
        "texImage2D" | "texSubImage2D" if supplied < 9 => &[Number; 8][..arity - 1],
        "texImage2D" | "texSubImage2D" => &[
            Number, Number, Number, Number, Number, Number, Number, Number, Buffer, Number,
        ],
        "texImage3D" => &[
            Number, Number, Number, Number, Number, Number, Number, Number, Number, Buffer, Number,
        ],
        "texSubImage3D" => &[
            Number, Number, Number, Number, Number, Number, Number, Number, Number, Number, Buffer,
            Number,
        ],
        "compressedTexImage2D" => &[
            Number, Number, Number, Number, Number, Number, Buffer, Number, Number,
        ],
        "compressedTexImage3D" | "compressedTexSubImage2D" => &[
            Number, Number, Number, Number, Number, Number, Number, Buffer, Number, Number,
        ],
        "compressedTexSubImage3D" => &[
            Number, Number, Number, Number, Number, Number, Number, Number, Number, Buffer, Number,
            Number,
        ],
        "getActiveAttrib"
        | "getActiveUniform"
        | "getProgramParameter"
        | "getTransformFeedbackVarying"
        | "getActiveUniformBlockName" => &[Required("WebGLProgram"), Number],
        "getShaderParameter" => &[Required("WebGLShader"), Number],
        "getQueryParameter" => &[Required("WebGLQuery"), Number],
        "getSamplerParameter" => &[Required("WebGLSampler"), Number],
        "getSyncParameter" => &[Required("WebGLSync"), Number],
        "samplerParameteri" | "samplerParameterf" => &[Required("WebGLSampler"), Number, Number],
        "clientWaitSync" | "waitSync" => &[Required("WebGLSync"), Number, Number],
        "getActiveUniformBlockParameter" | "uniformBlockBinding" => {
            &[Required("WebGLProgram"), Number, Number]
        }
        "clearBufferfv" | "clearBufferiv" | "clearBufferuiv" => &[Number, Number, List, Number],
        _ if name.starts_with("uniformMatrix") => {
            &[Nullable("WebGLUniformLocation"), Pass, List, Number, Number]
        }
        _ if name.starts_with("uniform") && name.ends_with('v') => {
            &[Nullable("WebGLUniformLocation"), List, Number, Number]
        }
        _ if name.starts_with("uniform") => &[
            Nullable("WebGLUniformLocation"),
            Number,
            Number,
            Number,
            Number,
        ][..arity],
        _ if name.starts_with("vertexAttrib") && name.ends_with('v') => &[Number, List],
        "getUniform" => &[Required("WebGLProgram"), Required("WebGLUniformLocation")],
        "attachShader" | "detachShader" => &[Required("WebGLProgram"), Required("WebGLShader")],
        "compileShader" | "getShaderInfoLog" | "getShaderSource" => &[Required("WebGLShader")],
        "getAttachedShaders" | "getProgramInfoLog" | "linkProgram" | "validateProgram" => {
            &[Required("WebGLProgram")]
        }
        "deleteBuffer" | "isBuffer" => &[Nullable("WebGLBuffer")],
        "deleteFramebuffer" | "isFramebuffer" => &[Nullable("WebGLFramebuffer")],
        "deleteProgram" | "isProgram" | "useProgram" => &[Nullable("WebGLProgram")],
        "deleteRenderbuffer" | "isRenderbuffer" => &[Nullable("WebGLRenderbuffer")],
        "deleteShader" | "isShader" => &[Nullable("WebGLShader")],
        "deleteTexture" | "isTexture" => &[Nullable("WebGLTexture")],
        "deleteQuery" | "isQuery" => &[Nullable("WebGLQuery")],
        "deleteSampler" | "isSampler" => &[Nullable("WebGLSampler")],
        "deleteSync" | "isSync" => &[Nullable("WebGLSync")],
        "deleteTransformFeedback" | "isTransformFeedback" => &[Nullable("WebGLTransformFeedback")],
        "deleteVertexArray" | "isVertexArray" | "bindVertexArray" => {
            &[Nullable("WebGLVertexArrayObject")]
        }
        "colorMask" | "depthMask" => &[],
        _ => &[Number; 12][..arity],
    }
}

fn matching_view(ctx: &mut Ctx, name: &str, list: &Value) -> Js<bool> {
    let (kind, tag) = if name.ends_with("fv") {
        (7, "Float32Array")
    } else if name.ends_with("uiv") {
        (6, "Uint32Array")
    } else {
        (5, "Int32Array")
    };
    Ok(match ctx.typed_array_raw(list) {
        Some((code, _, _)) => code == kind,
        None => {
            let getter = collections::root(ctx, "webgl.typed.tag");
            matches!(ctx.invoke(getter, list.clone(), &[])?, Value::Str(actual) if &*actual == tag)
        }
    })
}

// Overload resolution depends on the number of supplied arguments. A
// trailing source offset can exclude the raw-buffer and numeric overloads.
// Validate the source before converting that offset, even for an invalid
// target or an incomplete framebuffer.
fn buffer_argument(
    ctx: &mut Ctx,
    name: &str,
    value: &Value,
    arity: usize,
    supplied: usize,
) -> Js<Option<Value>> {
    if version2::is_view(ctx, value)? {
        return Ok(None);
    }
    let nullable = matches!(value, Null | Undefined);
    match name {
        "bufferData" | "bufferSubData" if supplied == 3 => {
            if ctx.is_array_buffer(value) || ctx.shared_buffer_handle(value).is_some() {
                return Ok(None);
            }
            if name == "bufferData" {
                return Ok(Some(if nullable {
                    Null
                } else {
                    Num(ctx.coerce_number(value)?)
                }));
            }
        }
        "readPixels" if supplied == 7 => {
            return Ok(Some(if nullable {
                Null
            } else {
                Num(ctx.coerce_number(value)?)
            }));
        }
        "texImage2D" | "texSubImage2D" | "texImage3D" | "texSubImage3D" => {
            let count = if name.ends_with("2D") { 9 } else { arity };
            if nullable && (supplied == count || name == "texSubImage3D") {
                return Ok(Some(Null));
            }
            if supplied == count {
                // DOM texture sources are decoded and origin-checked by the image path.
                return if value.as_obj().is_some() {
                    Ok(None)
                } else {
                    Ok(Some(Num(ctx.coerce_number(value)?)))
                };
            }
        }
        _ if name.starts_with("compressedTex") && supplied == arity + 1 => {
            return Ok(Some(Num(ctx.coerce_number(value)?)));
        }
        _ => (),
    }
    Err(ctx.make_error("TypeError", "Expected an ArrayBufferView"))
}

pub(super) fn convert(
    ctx: &mut Ctx,
    name: &str,
    arity: usize,
    args: &[Value],
) -> Js<Option<Vec<Value>>> {
    use Parameter::*;
    let mut normalized = None;
    for (index, (param, value)) in parameters(name, arity, args.len())
        .iter()
        .zip(args)
        .enumerate()
    {
        let converted = match param {
            Pass => continue,
            Buffer => match buffer_argument(ctx, name, value, arity, args.len())? {
                Some(v) => v,
                None => continue,
            },
            Nullable(_) if matches!(value, Null) => continue,
            Nullable(_) if matches!(value, Undefined) => Null,
            Required(interface) | Nullable(interface) => {
                if !webgl::lifetime::has_interface(ctx, value, interface) {
                    return Err(
                        ctx.make_error("TypeError", format!("Expected a {interface} argument"))
                    );
                }
                continue;
            }
            Number if value.as_num_opt().is_some() => continue,
            Number => Num(ctx.coerce_number(value)?),
            Text if matches!(value, Value::Str(_)) => continue,
            Text => Value::str(&*ctx.coerce_string(value)?),
            Names => collect_sequence(ctx, value, Sequence::String)?,
            Enums => collect_sequence(ctx, value, Sequence::Unsigned)?,
            List if matching_view(ctx, name, value)? => continue,
            List => collect_sequence(ctx, value, Sequence::Number)?,
        };
        normalized.get_or_insert_with(|| args.to_vec())[index] = converted;
    }
    Ok(normalized)
}

fn collect_sequence(ctx: &mut Ctx, source: &Value, kind: Sequence) -> Js {
    let iter = crate::url::iterable(ctx, source)?
        .filter(|it| it.as_obj().is_some())
        .ok_or_else(|| ctx.make_error("TypeError", "Expected an iterable WebGL argument"))?;
    let next = ctx.member_get(&iter, "next")?;
    let mut items = Vec::new();
    let mut bytes = 0;
    loop {
        let step = ctx.invoke(next.clone(), iter.clone(), &[])?;
        if step.as_obj().is_none() {
            return Err(ctx.make_error("TypeError", "Expected an iterator result"));
        }
        if ctx.member_get(&step, "done")?.boolean_value(ctx) {
            break;
        }
        let item = ctx.member_get(&step, "value")?;
        let converted = match kind {
            Sequence::String => ctx.coerce_string(&item).map(|s| Value::str(&*s)),
            Sequence::Unsigned => ctx
                .coerce_number(&item)
                .map(|n| Num(f64::from(int(n) as u32))),
            Sequence::Number => ctx.coerce_number(&item).map(Num),
        };
        let converted = converted.and_then(|value| {
            bytes += std::mem::size_of::<Value>();
            if let Value::Str(text) = &value {
                bytes += text.len();
            }
            if bytes > MAX_BYTES {
                Err(ctx.make_error("RangeError", "WebGL sequence exceeds the allocation limit"))
            } else {
                Ok(value)
            }
        });
        match converted {
            Ok(value) => items.push(value),
            Err(err) => {
                // IteratorClose preserves the original conversion exception.
                if let Ok(close) = ctx.member_get(&iter, "return") {
                    if close.is_callable() {
                        let _ = ctx.invoke(close, iter, &[]);
                    }
                }
                return Err(err);
            }
        }
    }
    Ok(ctx.make_array(items))
}
