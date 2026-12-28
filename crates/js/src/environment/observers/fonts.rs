//! A face can finish loading before or after it is added. Only a loaded
//! member contributes to the document's font matching and measurement.
use super::*;
use crate::host_context::{font_action, FontAction, FontSource};

const STATES: &str = "fonts.faces";
const SET: &str = "fonts.document";

fn state(ctx: &mut Ctx, face: &Value) -> Js {
    let map = root(ctx, STATES);
    let data = invoke(ctx, &map, "get", std::slice::from_ref(face))?;
    if data.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a FontFace"));
    }
    Ok(data)
}

fn activate(ctx: &mut Ctx, data: &Value, active: bool) -> Js<()> {
    let id = number(ctx, data, "id")? as usize;
    font_action(FontAction::Activate { id, active });
    Ok(())
}

fn load(ctx: &mut Ctx, face: &Value) -> Js {
    let data = state(ctx, face)?;
    let loaded = ctx.member_get(&data, "loaded")?;
    if field(ctx, &data, "status")?.as_ref() != "unloaded" {
        return Ok(loaded);
    }
    ctx.member_set(&data, "status", Value::str("loading"))?;
    let family = field(ctx, face, "family")?.to_string();
    let weight = css::face_weight(&field(ctx, face, "weight")?).unwrap_or((400, 400));
    let id = number(ctx, &data, "id")? as usize;
    let input = ctx.member_get(&data, "source")?;
    let source = if let Value::Str(text) = input {
        let base = field(ctx, &data, "base")?;
        let urls = css::font_sources(&text)
            .into_iter()
            .filter_map(|href| wurl::resolve(&href, &base))
            .filter(|url| {
                url.starts_with("https:")
                    || url.starts_with("http:")
                    || url.starts_with("data:")
                    || location::file_document(ctx) && url.starts_with("file:")
            })
            .collect();
        FontSource::Urls(urls)
    } else {
        FontSource::Bytes(encoding::bytes(ctx, &input)?)
    };
    let success = font_action(FontAction::Load {
        id,
        family,
        weight,
        source,
    });
    ctx.member_set(
        &data,
        "status",
        Value::str(if success { "loaded" } else { "error" }),
    )?;
    let (op, result) = if success {
        let set = root(ctx, SET);
        if invoke(ctx, &set, "has", std::slice::from_ref(face))?.boolean_value(ctx) {
            activate(ctx, &data, true)?;
        }
        ("resolve", face.clone())
    } else {
        (
            "reject",
            exception(ctx, "NetworkError", "Unable to load the font face"),
        )
    };
    let settle = ctx.member_get(&data, op)?;
    ctx.invoke(settle, Undefined, &[result])?;
    Ok(loaded)
}

fn init(ctx: &mut Ctx, face: &Value, args: &[Value]) -> Js {
    if args.len() < 2 {
        return Err(ctx.make_error("TypeError", "FontFace requires a family and a source"));
    }
    let family = ctx.coerce_string(&args[0])?;
    ctx.member_set(face, "family", Value::str(family))?;
    let options = dictionary(ctx, arg(args, 2))?;
    for (key, default) in [
        ("weight", "normal"),
        ("style", "normal"),
        ("stretch", "normal"),
        ("display", "auto"),
        ("unicodeRange", "U+0-10FFFF"),
        ("featureSettings", "normal"),
        ("variationSettings", "normal"),
    ] {
        let v = ctx.member_get(&options, key)?;
        let v = if matches!(v, Undefined) {
            Value::str(default)
        } else {
            Value::str(ctx.coerce_string(&v)?)
        };
        ctx.member_set(face, key, v)?;
    }
    let source = &args[1];
    let binary =
        ctx.is_array_buffer(source) || source.as_obj().is_some() && flag(ctx, source, "buffer")?;
    let source = if binary {
        source.clone()
    } else {
        Value::str(ctx.coerce_string(source)?)
    };
    let doc = global(ctx, "document")?;
    let base = ctx.member_get(&doc, "baseURI")?;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = deferred(ctx)?;
    let data = object(
        ctx,
        &[
            ("status", Value::str("unloaded")),
            ("loaded", d.promise),
            ("resolve", d.resolve),
            ("reject", d.reject),
            ("source", source),
            ("base", base),
            ("id", Num(id as f64)),
        ],
    )?;
    let map = root(ctx, STATES);
    invoke(ctx, &map, "set", &[face.clone(), data])?;
    if binary {
        load(ctx, face)?;
    }
    Ok(Undefined)
}

fn members(ctx: &mut Ctx, set: &Value) -> Js<Vec<Value>> {
    let array = global(ctx, "Array")?;
    let values = invoke(ctx, &array, "from", std::slice::from_ref(set))?;
    items(ctx, &values)
}

fn operation(ctx: &mut Ctx, set: Value, op: &'static str, args: &[Value]) -> Js {
    match op {
        "add" | "delete" => {
            let face = arg(args, 0);
            let data = state(ctx, face)?;
            let proto = prototype(ctx, "Set")?;
            let f = ctx.member_get(&proto, op)?;
            let result = ctx.invoke(f, set, std::slice::from_ref(face))?;
            if field(ctx, &data, "status")?.as_ref() == "loaded" {
                activate(ctx, &data, op == "add")?;
            }
            Ok(result)
        }
        "clear" => {
            for face in members(ctx, &set)? {
                let data = state(ctx, &face)?;
                activate(ctx, &data, false)?;
            }
            let proto = prototype(ctx, "Set")?;
            let f = ctx.member_get(&proto, "clear")?;
            ctx.invoke(f, set, &[])
        }
        "load" | "check" => {
            let font = ctx.coerce_string(arg(args, 0))?;
            let names = style::parse_font_shorthand(&font)
                .map(|f| f.family)
                .unwrap_or_default();
            let mut matches = vec![];
            for face in members(ctx, &set)? {
                let family = field(ctx, &face, "family")?;
                if !names.split(',').any(|n| {
                    n.trim()
                        .trim_matches(['"', '\''])
                        .eq_ignore_ascii_case(family.trim_matches(['"', '\'']))
                }) {
                    continue;
                }
                if op == "check" {
                    if field(ctx, &face, "status")?.as_ref() != "loaded" {
                        return Ok(Bool(false));
                    }
                } else {
                    matches.push(load(ctx, &face)?);
                }
            }
            if op == "check" {
                return Ok(Bool(true));
            }
            let p = global(ctx, "Promise")?;
            let matches = ctx.make_array(matches);
            invoke(ctx, &p, "all", &[matches])
        }
        _ => Ok(Bool(true)),
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, STATES, map);
    let ctor = constructor(ctx, "FontFace", 2, init)?;
    hidden(ctx, &g, "FontFace", ctor.clone())?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    for key in ["loaded", "status"] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, face, _| {
                let data = state(ctx, &face)?;
                ctx.member_get(&data, key)
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    methods(ctx, &proto, &[("load", 0)], |ctx, face, _, _| {
        load(ctx, &face)
    })?;
    let doc = global(ctx, "document")?;
    let set = global(ctx, "Set")?;
    let fonts = ctx.construct_value(set, &[])?;
    ctx.set_realm_value_for_host(&g, SET, fonts.clone());
    let ready = promise(ctx, Ok(fonts.clone()))?;
    ctx.member_set(&fonts, "ready", ready)?;
    ctx.member_set(&fonts, "status", Value::str("loaded"))?;
    for key in ["onloading", "onloadingdone", "onloadingerror"] {
        ctx.member_set(&fonts, key, Null)?;
    }
    noop(ctx, &fonts, "addEventListener removeEventListener")?;
    methods(
        ctx,
        &fonts,
        &[
            ("load", 1),
            ("check", 1),
            ("add", 1),
            ("delete", 1),
            ("clear", 0),
            ("dispatchEvent", 1),
        ],
        operation,
    )?;
    hidden(ctx, &doc, "fonts", fonts)
}
