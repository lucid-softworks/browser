//! Ordered form entries, successful HTML controls and multipart encoding.
use super::*;
use collections::root;

fn add(ctx: &mut Ctx, list: &Value, name: Value, value: Value) -> Js<()> {
    let pair = ctx.make_array(vec![name, value]);
    invoke(ctx, list, "push", &[pair])?;
    Ok(())
}

enum EntryKind {
    File,
    Checkable,
    Textarea,
    Other,
}

fn entry_control(ctx: &mut Ctx, id: dom::NodeId) -> Option<(Value, EntryKind)> {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let dom::NodeData::Element(control) = &doc.get(id).data else {
        return None;
    };
    let name = control.attrs.get("name").filter(|s| !s.is_empty())?;
    if control.attrs.contains_key("disabled") || doc.disabled_by_fieldset(id) {
        return None;
    }
    let kind = match control.tag.as_str() {
        "input" => match input::kind(control).as_str() {
            "file" => EntryKind::File,
            "checkbox" | "radio" => EntryKind::Checkable,
            "submit" | "button" | "reset" | "image" => return None,
            _ => EntryKind::Other,
        },
        "textarea" => EntryKind::Textarea,
        _ => EntryKind::Other,
    };
    Some((primitives::js_str(ctx, name), kind))
}

fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let list = ctx.make_array(vec![]);
    hidden(ctx, obj, "__entries", list.clone())?;
    hidden(ctx, obj, "__isFormData", Bool(true))?;
    let form = arg(args, 0);
    if form.as_obj().is_none() || !field(ctx, form, "tagName")?.eq_ignore_ascii_case("form") {
        return Ok(Undefined);
    }
    for el in activation::forms::form_controls(ctx, form, "input,select,textarea")? {
        let id = elements::controls::node(ctx, &el)?;
        let Some((name, kind)) = entry_control(ctx, id) else {
            continue;
        };
        // File entries come from the native selection, never the visible fake path.
        if matches!(kind, EntryKind::File) {
            if let Some(selection) = collections::files::selected_items(ctx, id)? {
                for file in items(ctx, &selection)? {
                    add(ctx, &list, name.clone(), file)?;
                }
            }
            continue;
        }
        let mut v = ctx.member_get(&el, "value")?;
        match kind {
            EntryKind::Checkable if !flag(ctx, &el, "checked")? => continue,
            EntryKind::Checkable if !v.boolean_value(ctx) => v = Value::str("on"),
            EntryKind::Textarea if !v.boolean_value(ctx) => {
                v = ctx.member_get(&el, "textContent")?
            }
            _ => {}
        }
        if matches!(v, Null | Undefined) {
            v = Value::str("");
        }
        add(ctx, &list, name, v)?;
    }
    Ok(Undefined)
}
fn pairs(ctx: &mut Ctx, form: &Value) -> Js<Vec<(Value, Value)>> {
    let list = ctx.member_get(form, "__entries")?;
    items(ctx, &list)?
        .into_iter()
        .map(|pair| Ok((ctx.member_get(&pair, "0")?, ctx.member_get(&pair, "1")?)))
        .collect()
}
pub(super) fn copy(ctx: &mut Ctx, form: &Value) -> Js {
    let out = create(ctx)?;
    let list = ctx.member_get(&out, "__entries")?;
    for (k, v) in pairs(ctx, form)? {
        add(ctx, &list, k, v)?;
    }
    Ok(out)
}
fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let list = ctx.member_get(&obj, "__entries")?;
    let first = arg(args, 0);
    if op == "forEach" {
        let mut i = 0;
        while i < number(ctx, &list, "length")? as usize {
            let pair = ctx.member_get(&list, &i.to_string())?;
            let v = ctx.member_get(&pair, "1")?;
            let k = ctx.member_get(&pair, "0")?;
            ctx.invoke(first.clone(), arg(args, 1).clone(), &[v, k, obj.clone()])?;
            i += 1;
        }
        return Ok(Undefined);
    }
    if matches!(op, "keys" | "values" | "entries") {
        let values = pairs(ctx, &obj)?
            .into_iter()
            .map(|(k, v)| match op {
                "keys" => k,
                "values" => v,
                _ => ctx.make_array(vec![k, v]),
            })
            .collect();
        let array = ctx.make_array(values);
        return invoke(ctx, &array, "values", &[]);
    }
    let key = Value::str(ctx.coerce_string(first)?);
    let mut result = vec![];
    if op != "append" {
        let mut remove = vec![];
        for (i, (k, v)) in pairs(ctx, &obj)?.into_iter().enumerate() {
            if !ctx.values_strict_equal(&k, &key) {
                continue;
            }
            match op {
                "has" => return Ok(Bool(true)),
                "get" => return Ok(v),
                "getAll" => result.push(v),
                _ => remove.push(i),
            }
        }
        for i in remove.into_iter().rev() {
            invoke(ctx, &list, "splice", &[Num(i as f64), Num(1.)])?;
        }
    }
    match op {
        "append" | "set" => add(ctx, &list, key, arg(args, 1).clone())?,
        "has" => return Ok(Bool(false)),
        "get" => return Ok(Null),
        "getAll" => return Ok(ctx.make_array(result)),
        _ => {}
    }
    Ok(Undefined)
}
pub(super) fn encoded(ctx: &mut Ctx, form: &Value) -> Js {
    let mut out = vec![];
    for (k, v) in pairs(ctx, form)? {
        let k = call(ctx, "encodeURIComponent", &[k])?.to_rust_string_lossy(ctx);
        let v = call(ctx, "encodeURIComponent", &[v])?.to_rust_string_lossy(ctx);
        out.push(format!("{k}={v}"));
    }
    Ok(Value::str(out.join("&")))
}
fn escape(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace(['\r', '\n'], "%0D%0A")
        .replace('"', "%22")
}
pub(super) fn multipart(ctx: &mut Ctx, form: &Value) -> Js<(String, String)> {
    use std::fmt::Write;
    let seq = root(ctx, "form.serial").as_num_opt().unwrap_or_default() as u64 + 1;
    ctx.set_realm_value_for_host(&ctx.global_this(), "form.serial", Num(seq as f64));
    let boundary = format!(
        "----formdataboundary{seq}x{}",
        seq.wrapping_mul(2654435761) % 100000000
    );
    let mut out = String::new();
    for (k, v) in pairs(ctx, form)? {
        let name = escape(&ctx.coerce_string(&k)?);
        let _ = write!(
            out,
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\""
        );
        if v.as_obj().is_some() && flag(ctx, &v, "__blobBytes")? {
            let filename = match ctx.member_get(&v, "name")? {
                Null | Undefined => "blob".into(),
                n => escape(&ctx.coerce_string(&n)?),
            };
            let ty = field(ctx, &v, "type")?;
            let ty = if ty.is_empty() {
                "application/octet-stream"
            } else {
                &ty
            };
            let _ = write!(
                out,
                "; filename=\"{filename}\"\r\nContent-Type: {ty}\r\n\r\n{}\r\n",
                blob::text(blob::bytes(ctx, &v)?)
            );
        } else {
            let _ = write!(out, "\r\n\r\n{}\r\n", ctx.coerce_string(&v)?);
        }
    }
    let _ = write!(out, "--{boundary}--\r\n");
    Ok((out, format!("multipart/form-data; boundary={boundary}")))
}
fn create(ctx: &mut Ctx) -> Js {
    let ctor = global(ctx, "FormData")?;
    ctx.construct_value(ctor, &[])
}
fn parameter<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    s.split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim_matches('"'))
}
fn invalid(ctx: &mut Ctx) -> Value {
    ctx.make_error("TypeError", "Failed to parse multipart/form-data body")
}
pub(super) fn parse(ctx: &mut Ctx, mut text: &str, ty: &str) -> Js {
    let form = create(ctx)?;
    let list = ctx.member_get(&form, "__entries")?;
    let lower = ty.to_ascii_lowercase();
    if lower.starts_with("application/x-www-form-urlencoded") {
        for (k, v) in crate::url::parse_pairs(text) {
            add(ctx, &list, Value::str(k), Value::str(v))?;
        }
        return Ok(form);
    }
    if !lower.starts_with("multipart/form-data") {
        return Err(ctx.make_error("TypeError", "Body cannot be parsed as FormData"));
    }
    let boundary = parameter(ty, "boundary")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ctx.make_error("TypeError", "Missing multipart/form-data boundary"))?;
    let dash = format!("--{boundary}");
    let marker = format!("\r\n{dash}");
    loop {
        text = text.strip_prefix(&dash).ok_or_else(|| invalid(ctx))?;
        if let Some(end) = text.strip_prefix("--") {
            let end = end.trim_start_matches([' ', '\t']);
            return if end.is_empty() || end.starts_with("\r\n") {
                Ok(form)
            } else {
                Err(invalid(ctx))
            };
        }
        text = text
            .trim_start_matches([' ', '\t'])
            .strip_prefix("\r\n")
            .ok_or_else(|| invalid(ctx))?;
        let (headers, body) = text.split_once("\r\n\r\n").ok_or_else(|| invalid(ctx))?;
        let mut disposition = "";
        let mut mime = "";
        for line in headers.split("\r\n") {
            if let Some((k, v)) = line.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "content-disposition" => disposition = v.trim(),
                    "content-type" => mime = v.trim(),
                    _ => {}
                }
            }
        }
        let name = parameter(disposition, "name").ok_or_else(|| invalid(ctx))?;
        let i = body.find(&marker).ok_or_else(|| invalid(ctx))?;
        text = &body[i + 2..];
        let mut value = Value::str(&body[..i]);
        if let Some(filename) = parameter(disposition, "filename") {
            let ctor = global(ctx, "File")?;
            let parts = ctx.make_array(vec![value]);
            let opts = object(ctx, &[("type", Value::str(mime))])?;
            value = ctx.construct_value(ctor, &[parts, Value::str(filename), opts])?;
        }
        add(ctx, &list, Value::str(name), value)?;
    }
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    ctx.set_realm_value_for_host(&g, "form.serial", Num(0.));
    let ctor = constructor(ctx, "FormData", 1, init)?;
    hidden(ctx, &g, "FormData", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &p,
        &[
            ("append", 2),
            ("set", 2),
            ("get", 1),
            ("getAll", 1),
            ("has", 1),
            ("delete", 1),
            ("forEach", 2),
            ("keys", 0),
            ("values", 0),
            ("entries", 0),
        ],
        operation,
    )?;
    iterator(ctx, &p, "entries")
}
