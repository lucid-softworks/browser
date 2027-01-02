//! Blob parts are copied into a contiguous byte view at construction. Slices
//! and reads always get independent storage, including subranges of views.
use super::*;

pub(super) fn view(ctx: &mut Ctx, data: &[u8]) -> Js {
    let a = ctx.construct_value(
        collections::root(ctx, "buffers.u8"),
        &[Num(data.len() as f64)],
    )?;
    ctx.typed_array_set_bytes(&a, data);
    Ok(a)
}
pub(crate) fn buffer(ctx: &mut Ctx, data: &[u8]) -> Js {
    let a = view(ctx, data)?;
    ctx.member_get(&a, "buffer")
}
pub(super) fn bytes(ctx: &mut Ctx, blob: &Value) -> Js<Vec<u8>> {
    let data = ctx.member_get(blob, "__blobBytes")?;
    if let Some(v) = ctx.typed_array_bytes(&data) {
        return Ok(v);
    }
    items(ctx, &data)?
        .into_iter()
        .map(|v| ctx.coerce_number(&v).map(|n| n as u8))
        .collect()
}
pub(super) fn text(data: Vec<u8>) -> String {
    String::from_utf8(data).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}
fn parts(ctx: &mut Ctx, list: &Value) -> Js<Vec<u8>> {
    let mut out = vec![];
    if matches!(list, Null | Undefined) {
        return Ok(out);
    }
    for part in items(ctx, list)? {
        match part {
            Null | Undefined => continue,
            Value::Str(s) => out.extend(primitives::decode_lumen_string(&s).as_bytes()),
            _ if part.as_obj().is_some() && flag(ctx, &part, "__blobBytes")? => {
                out.extend(bytes(ctx, &part)?)
            }
            _ if ctx.is_array_buffer(&part)
                || part.as_obj().is_some() && flag(ctx, &part, "buffer")? =>
            {
                out.extend(encoding::bytes(ctx, &part)?)
            }
            _ => out.extend(ctx.coerce_string(&part)?.as_bytes()),
        }
    }
    Ok(out)
}
pub(super) fn make(ctx: &mut Ctx, data: &[u8], mime: Value) -> Js {
    let blob = instance(ctx, "Blob")?;
    init(ctx, &blob, data, mime)?;
    Ok(blob)
}
fn init(ctx: &mut Ctx, obj: &Value, data: &[u8], mime: Value) -> Js<()> {
    let a = view(ctx, data)?;
    hidden(ctx, obj, "__blobBytes", a)?;
    readonly(ctx, obj, "size", Num(data.len() as f64))?;
    readonly(ctx, obj, "type", mime)
}
pub(crate) fn native_file(ctx: &mut Ctx, name: String, mime: String, bytes: &[u8]) -> Js {
    let file = ctx.new_object_with_proto(&collections::root(ctx, "blob.filePrototype"));
    init(ctx, &file, bytes, Value::str(mime))?;
    let name = js_str(ctx, &name);
    collections::files::remember_name(ctx, &file, &name)?;
    readonly(ctx, &file, "name", name)?;
    readonly(ctx, &file, "lastModified", Num(0.))?;
    Ok(file)
}

fn read(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let data = bytes(ctx, &obj)?;
    if op == "slice" {
        let bound = |ctx: &mut Ctx, i: usize, default: usize| -> Js<usize> {
            if matches!(arg(args, i), Undefined | Null) {
                return Ok(default);
            }
            let n = ctx.coerce_number(arg(args, i))?.trunc();
            Ok(if n < 0. {
                (n + data.len() as f64) as usize
            } else {
                (n as usize).min(data.len())
            })
        };
        let start = bound(ctx, 0, 0)?;
        let end = bound(ctx, 1, data.len())?.max(start);
        let ty = arg(args, 2);
        let mime = if ty.boolean_value(ctx) {
            ty.clone()
        } else {
            ctx.member_get(&obj, "type")?
        };
        return make(ctx, &data[start..end], mime);
    }
    let v = if op == "text" {
        Value::str(text(data))
    } else {
        buffer(ctx, &data)?
    };
    promise(ctx, Ok(v))
}
fn reader(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let blob = arg(args, 0);
    let method = if op == "readAsText" {
        "text"
    } else {
        "arrayBuffer"
    };
    let p = if blob.boolean_value(ctx) && ctx.member_get(blob, method)?.is_callable() {
        invoke(ctx, blob, method, &[])?
    } else {
        let empty = if method == "text" {
            Value::str("")
        } else {
            buffer(ctx, &[])?
        };
        promise(ctx, Ok(empty))?
    };
    let url = op == "readAsDataURL";
    let mime = if url && blob.boolean_value(ctx) && flag(ctx, blob, "type")? {
        field(ctx, blob, "type")?
    } else {
        "application/octet-stream".into()
    };
    let done = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, obj, args| {
            let result = if url {
                let data = encoding::bytes(ctx, arg(args, 0))?;
                Value::str(format!(
                    "data:{mime};base64,{}",
                    primitives::base64_encode(&data)
                ))
            } else {
                arg(args, 0).clone()
            };
            ctx.member_set(&obj, "result", result)?;
            ctx.member_set(&obj, "readyState", Num(2.))?;
            for ty in ["load", "loadend"] {
                let ev = event(ctx, "Event", ty, &[])?;
                invoke(ctx, &obj, "dispatchEvent", &[ev])?;
            }
            Ok(Undefined)
        }),
    );
    let done = bind(ctx, done, &[obj])?;
    invoke(ctx, &p, "then", &[done])?;
    Ok(Undefined)
}
// File-backed transfer items share their backing collection with the FileList
// assigned to an input. Only page-provided File objects enter this list.
fn transfer(ctx: &mut Ctx, obj: &Value, _: &[Value]) -> Js {
    let items = ctx.make_array(vec![]);
    let files = ctx.make_array(vec![]);
    hidden(ctx, &items, "__files", files.clone())?;
    methods(
        ctx,
        &items,
        &[("add", 1), ("clear", 0), ("remove", 1)],
        |ctx, items, op, args| {
            let files = ctx.member_get(&items, "__files")?;
            match op {
                "add" => {
                    let file = arg(args, 0);
                    let ctor = global(ctx, "File")?;
                    if !ctx.instance_of_value(file, &ctor)? {
                        return Err(ctx.make_error("TypeError", "Expected a File"));
                    }
                    let kind = ctx.member_get(file, "type")?;
                    let item = object(ctx, &[("kind", Value::str("file")), ("type", kind)])?;
                    hidden(ctx, &item, "__file", file.clone())?;
                    methods(ctx, &item, &[("getAsFile", 0)], |ctx, item, _, _| {
                        ctx.member_get(&item, "__file")
                    })?;
                    invoke(ctx, &items, "push", std::slice::from_ref(&item))?;
                    invoke(ctx, &files, "push", std::slice::from_ref(file))?;
                    Ok(item)
                }
                "clear" => {
                    ctx.member_set(&items, "length", Num(0.))?;
                    ctx.member_set(&files, "length", Num(0.))?;
                    Ok(Undefined)
                }
                _ => {
                    let index = ctx.coerce_number(arg(args, 0))? as u32;
                    for array in [&items, &files] {
                        invoke(ctx, array, "splice", &[Num(index as f64), Num(1.)])?;
                    }
                    Ok(Undefined)
                }
            }
        },
    )?;
    let list = collections::files::file_list(ctx, files)?;
    readonly(ctx, obj, "files", list)?;
    readonly(ctx, obj, "items", items)?;
    Ok(Undefined)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, file) in [("Blob", false), ("File", true)] {
        let ctor = constructor(
            ctx,
            name,
            if file { 3 } else { 2 },
            move |ctx, obj, args| {
                let data = parts(ctx, arg(args, 0))?;
                let opts = arg(args, if file { 2 } else { 1 });
                let ty = if opts.boolean_value(ctx) && flag(ctx, opts, "type")? {
                    ctx.member_get(opts, "type")?
                } else {
                    Value::str("")
                };
                init(ctx, obj, &data, ty)?;
                if file {
                    let name = arg(args, 1);
                    let name = if name.boolean_value(ctx) {
                        Value::str(ctx.coerce_string(name)?)
                    } else {
                        Value::str("")
                    };
                    collections::files::remember_name(ctx, obj, &name)?;
                    ctx.member_set(obj, "name", name)?;
                    ctx.member_set(obj, "lastModified", Num(0.))?;
                }
                Ok(Undefined)
            },
        )?;
        hidden(ctx, &g, name, ctor.clone())?;
        api.install(ctx, name, file.then_some("Blob"), false)?;
        let p = ctx.member_get(&ctor, "prototype")?;
        if file {
            ctx.set_realm_value_for_host(&g, "blob.filePrototype", p);
        } else {
            methods(
                ctx,
                &p,
                &[("slice", 3), ("text", 0), ("arrayBuffer", 0)],
                read,
            )?;
        }
    }
    let transfer = constructor(ctx, "DataTransfer", 0, transfer)?;
    hidden(ctx, &g, "DataTransfer", transfer)?;
    let ctor = constructor(ctx, "FileReader", 0, |ctx, obj, _| {
        ctx.member_set(obj, "readyState", Num(0.))?;
        events::handlers::target(ctx, obj)?;
        for k in [
            "result",
            "error",
            "onload",
            "onloadend",
            "onerror",
            "onprogress",
        ] {
            ctx.member_set(obj, k, Null)?;
        }
        Ok(Undefined)
    })?;
    hidden(ctx, &g, "FileReader", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    noop(ctx, &p, "abort")?;
    methods(
        ctx,
        &p,
        &[
            ("readAsText", 1),
            ("readAsDataURL", 1),
            ("readAsArrayBuffer", 1),
        ],
        reader,
    )
}
