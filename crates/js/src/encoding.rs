//! Text codecs and BufferSource access shared with Web Crypto and WebGL.
use super::*;
use encoding_rs::{Decoder, Encoding, UTF_8};
use lumen::embed::WeakObject;
use Value::{Bool, Null, Num, Undefined};
type Js<T = Value> = Result<T, Value>;

fn intrinsic(ctx: &Ctx, name: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), name)
        .expect("encoding intrinsic")
}
pub(super) fn bytes(ctx: &mut Ctx, v: &Value) -> Result<Vec<u8>, Value> {
    if let Some(raw) = ctx.typed_array_bytes(v) {
        return Ok(raw);
    }
    let view = byte_view(ctx, v)?;
    ctx.typed_array_bytes(&view)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected a BufferSource"))
}

// Keep the view until the caller has checked its byte length against its budget.
fn byte_view(ctx: &mut Ctx, v: &Value) -> Js {
    let args = if ctx.is_array_buffer(v) {
        vec![v.clone()]
    } else {
        let mut fields = Vec::new();
        for name in ["buffers.buffer", "buffers.byteOffset", "buffers.byteLength"] {
            fields.push(ctx.invoke(intrinsic(ctx, name), v.clone(), &[])?);
        }
        fields
    };
    ctx.construct_value(intrinsic(ctx, "buffers.u8"), &args)
}
// WebGL accepts shared storage. Use captured getters for shared views, since
// they cannot expose a stable raw pointer. Fix the range before copying so a
// concurrent grow cannot bypass the caller's length check.
pub(super) fn upload_view(ctx: &mut Ctx, v: &Value) -> Js<(Value, usize)> {
    if let Some((_, len, _)) = ctx.typed_array_raw(v) {
        return Ok((v.clone(), len));
    }
    let view = if ctx.shared_buffer_handle(v).is_some() {
        ctx.construct_value(intrinsic(ctx, "buffers.u8"), std::slice::from_ref(v))?
    } else if ctx
        .invoke(intrinsic(ctx, "buffers.typed.buffer"), v.clone(), &[])
        .is_ok()
    {
        v.clone()
    } else {
        byte_view(ctx, v)?
    };
    if let Some((_, len, _)) = ctx.typed_array_raw(&view) {
        return Ok((view, len));
    }
    let len = ctx.invoke(
        intrinsic(ctx, "buffers.typed.byteLength"),
        view.clone(),
        &[],
    )?;
    let buffer = ctx.invoke(intrinsic(ctx, "buffers.typed.buffer"), view.clone(), &[])?;
    let offset = ctx.invoke(intrinsic(ctx, "buffers.typed.byteOffset"), view, &[])?;
    let n = len.as_num_opt().unwrap_or_default() as usize;
    let fixed = ctx.construct_value(intrinsic(ctx, "buffers.u8"), &[buffer, offset, len])?;
    Ok((fixed, n))
}
// A shared typed array has no stable raw pointer. Read its internal kind
// through the original typed-array getter, then pin the byte range (not the
// allocation) with a fixed-length view before reading or writing pixels.
pub(super) fn pixel_view(ctx: &mut Ctx, value: &Value) -> Js<Option<(Value, u8, usize)>> {
    if let Some((kind, len, _)) = ctx.typed_array_raw(value) {
        return Ok(Some((value.clone(), kind, len)));
    }
    let tag = ctx.invoke(intrinsic(ctx, "buffers.typed.tag"), value.clone(), &[])?;
    let kind = match ctx.coerce_string(&tag)?.as_ref() {
        "Uint8Array" => 1,
        "Uint8ClampedArray" => 2,
        "Uint16Array" => 4,
        "Float32Array" => 7,
        _ => return Ok(None),
    };
    let buffer = ctx.invoke(intrinsic(ctx, "buffers.typed.buffer"), value.clone(), &[])?;
    if ctx.shared_buffer_handle(&buffer).is_none() {
        return Ok(None);
    }
    let (fixed, len) = upload_view(ctx, value)?;
    Ok(Some((fixed, kind, len)))
}

pub(super) fn is_view(ctx: &mut Ctx, v: &Value) -> Js<bool> {
    if ctx.typed_array_raw(v).is_some() {
        return Ok(true);
    }
    let is_view = intrinsic(ctx, "buffers.isView");
    Ok(ctx
        .invoke(is_view, Undefined, std::slice::from_ref(v))?
        .boolean_value(ctx))
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let array_buffer = ctx.member_get(&g, "ArrayBuffer")?;
    let is_view = ctx.member_get(&array_buffer, "isView")?;
    ctx.set_realm_value_for_host(&g, "buffers.isView", is_view);
    let ctor = ctx.member_get(&g, "DataView")?;
    let data_view = ctx.member_get(&ctor, "prototype")?;
    let u8 = ctx.member_get(&g, "Uint8Array")?;
    let u8_proto = ctx.member_get(&u8, "prototype")?;
    ctx.set_realm_value_for_host(&g, "buffers.u8", u8);
    let object = ctx.member_get(&g, "Object")?;
    let descriptor = ctx.member_get(&object, "getOwnPropertyDescriptor")?;
    let get_proto = ctx.member_get(&object, "getPrototypeOf")?;
    let typed = ctx.invoke(get_proto, object.clone(), &[u8_proto])?;
    let symbol = ctx.member_get(&g, "Symbol")?;
    let tag = ctx.member_get(&symbol, "toStringTag")?;
    let desc = ctx.invoke(descriptor.clone(), object.clone(), &[typed.clone(), tag])?;
    let getter = ctx.member_get(&desc, "get")?;
    ctx.set_realm_value_for_host(&g, "buffers.typed.tag", getter);
    for (key, typed_key, name) in [
        ("buffers.buffer", "buffers.typed.buffer", "buffer"),
        (
            "buffers.byteOffset",
            "buffers.typed.byteOffset",
            "byteOffset",
        ),
        (
            "buffers.byteLength",
            "buffers.typed.byteLength",
            "byteLength",
        ),
    ] {
        let desc = ctx.invoke(
            descriptor.clone(),
            object.clone(),
            &[data_view.clone(), Value::str(name)],
        )?;
        let getter = ctx.member_get(&desc, "get")?;
        ctx.set_realm_value_for_host(&g, key, getter);
        let desc = ctx.invoke(
            descriptor.clone(),
            object.clone(),
            &[typed.clone(), Value::str(name)],
        )?;
        let getter = ctx.member_get(&desc, "get")?;
        ctx.set_realm_value_for_host(&g, typed_key, getter);
    }
    ctx.set_realm_resource_for_host(&g, Rc::new(Codecs::default()));
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, decoder) in [("TextEncoder", false), ("TextDecoder", true)] {
        let p = Value::Obj(ctx.new_object());
        ctx.set_realm_value_for_host(&g, name, p.clone());
        let ctor = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |ctx, _, args| {
                if !ctx.is_constructing() {
                    return Err(ctx.make_error("TypeError", "Constructor requires new"));
                }
                // Convert the label before reading the options dictionary. The
                // constructor checks it after all Web IDL conversions.
                let label = match args.first() {
                    None | Some(Undefined) => None,
                    Some(v) if decoder => Some(ctx.coerce_string(v)?),
                    _ => None,
                };
                let fatal = decoder && option(ctx, args, "fatal")?;
                let ignore_bom = decoder && option(ctx, args, "ignoreBOM")?;
                // The WHATWG lookup folds ASCII case and trims only the five
                // ASCII whitespace characters. Do not use Unicode trim here.
                let encoding = match label {
                    None => UTF_8,
                    Some(label) => Encoding::for_label_no_replacement(label.as_bytes())
                        .ok_or_else(|| ctx.make_error("RangeError", "Invalid encoding label"))?,
                };
                let obj = ctx.new_object_with_proto(&intrinsic(ctx, name));
                let codec = Codec {
                    owner: WeakObject::new(&obj).unwrap(),
                    decoder,
                    encoding,
                    fatal,
                    ignore_bom,
                    stream: RefCell::default(),
                };
                let codecs = registry(ctx);
                let mut map = codecs.0.borrow_mut();
                if map.len() >= map.capacity() {
                    map.retain(|_, c| c.owner.upgrade().is_some());
                }
                map.insert(ctx.object_addr(&obj).unwrap(), Rc::new(codec));
                Ok(obj)
            }),
        );
        ctx.set_constructor_prototype(&ctor, &p);
        api.builtin(ctx, &g, name, ctor)?;
        api.define(ctx, name, None, false)?;
        for key in ["encoding", "fatal", "ignoreBOM"] {
            if !decoder && key != "encoding" {
                continue;
            }
            let get = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, obj, _| {
                    let c = codec(ctx, &obj, decoder)?;
                    Ok(match key {
                        "fatal" => Bool(c.fatal),
                        "ignoreBOM" => Bool(c.ignore_bom),
                        _ => Value::str(c.encoding.name().to_ascii_lowercase()),
                    })
                }),
            );
            ctx.define_accessor_value(&p, key, Some(get), None, true);
        }
        let methods: &[(&str, usize)] = if decoder {
            &[("decode", 0)]
        } else {
            &[("encode", 0), ("encodeInto", 2)]
        };
        for &(key, n) in methods {
            let f = ctx.new_native_fn(
                key,
                n,
                Rc::new(move |ctx, obj, args| {
                    let c = codec(ctx, &obj, decoder)?;
                    if decoder {
                        decode(ctx, &c, args)
                    } else {
                        encode(ctx, args, key == "encodeInto")
                    }
                }),
            );
            wrappers::hidden(ctx, &p, key, f)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Codecs(RefCell<HashMap<usize, Rc<Codec>>>);
struct Codec {
    owner: WeakObject,
    decoder: bool,
    encoding: &'static Encoding,
    fatal: bool,
    ignore_bom: bool,
    stream: RefCell<Option<Decoder>>,
}
fn registry(ctx: &Ctx) -> Rc<Codecs> {
    ctx.realm_resource_for_host(&ctx.global_this()).unwrap()
}
fn codec(ctx: &mut Ctx, obj: &Value, decoder: bool) -> Js<Rc<Codec>> {
    let codecs = registry(ctx);
    let map = codecs.0.borrow();
    ctx.object_addr(obj)
        .and_then(|a| map.get(&a))
        .filter(|c| c.decoder == decoder && c.owner.upgrade().is_some())
        .cloned()
        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))
}
fn option(ctx: &mut Ctx, args: &[Value], key: &str) -> Js<bool> {
    match args.get(1) {
        None | Some(Null | Undefined) => Ok(false),
        Some(v) => Ok(ctx.member_get(v, key)?.boolean_value(ctx)),
    }
}
fn encode(ctx: &mut Ctx, args: &[Value], into: bool) -> Js {
    let text = match args.first() {
        None | Some(Undefined) => String::new(),
        Some(v) => primitives::decode_lumen_string(&ctx.coerce_string(v)?),
    };
    if !into {
        let array = ctx.construct_value(intrinsic(ctx, "buffers.u8"), &[Num(text.len() as f64)])?;
        ctx.typed_array_set_bytes(&array, text.as_bytes());
        return Ok(array);
    }
    let dest = args.get(1).unwrap_or(&Undefined);
    let Some(cap) = ctx.uint8array_bytes(dest).map(|bytes| bytes.len()) else {
        return Err(ctx.make_error("TypeError", "Expected a Uint8Array"));
    };
    let mut end = cap.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    ctx.typed_array_set_bytes(dest, &text.as_bytes()[..end]);
    let counts = Value::Obj(ctx.new_object());
    ctx.member_set(
        &counts,
        "read",
        Num(text[..end].encode_utf16().count() as f64),
    )?;
    ctx.member_set(&counts, "written", Num(end as f64))?;
    Ok(counts)
}

fn decode(ctx: &mut Ctx, c: &Codec, args: &[Value]) -> Js {
    let streaming = option(ctx, args, "stream")?;
    let data = match args.first() {
        None | Some(Undefined | Null) => Vec::new(),
        Some(v) => bytes(ctx, v)?,
    };
    // Take state only after all JS conversions. A fatal error resets the stream.
    let mut stream = c.stream.take().unwrap_or_else(|| {
        if c.ignore_bom {
            c.encoding.new_decoder_without_bom_handling()
        } else {
            c.encoding.new_decoder_with_bom_removal()
        }
    });
    let capacity = stream
        .max_utf8_buffer_length(data.len())
        .ok_or_else(|| ctx.make_error("RangeError", "Decoded string too large"))?;
    let mut out = String::new();
    out.try_reserve(capacity)
        .map_err(|_| ctx.make_error("RangeError", "Decoded string too large"))?;
    let (_, read, malformed) = stream.decode_to_string(&data, &mut out, !streaming);
    debug_assert_eq!(read, data.len());
    if c.fatal && malformed {
        return Err(ctx.make_error("TypeError", "The encoded data was not valid."));
    }
    if streaming {
        c.stream.replace(Some(stream));
    }
    Ok(primitives::js_str(ctx, &out))
}
