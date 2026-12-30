use super::*;

fn query(s: &str) -> String {
    let compact = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let parts = syntax::words(&compact);
    if parts.is_empty() {
        return String::new();
    }
    if !css::valid_media_query_structure(&compact) {
        return "not all".into();
    }
    let mut it = parts.iter().copied().peekable();
    let neg = it.next_if(|s| s.eq_ignore_ascii_case("not")).is_some();
    let only = it.next_if(|s| s.eq_ignore_ascii_case("only")).is_some();
    let medium = it
        .next_if(|s| !s.starts_with('('))
        .map(str::to_ascii_lowercase);
    let mut out: Vec<_> = it
        .filter(|t| t.starts_with('('))
        .map(|t| {
            let inner = t[1..t.len() - 1].trim();
            match inner.split_once(':') {
                Some((f, v)) => format!("({}: {})", f.trim().to_ascii_lowercase(), v.trim()),
                None => format!("({})", inner.to_ascii_lowercase()),
            }
        })
        .collect();
    let kind = medium.as_deref().unwrap_or("all");
    if neg && medium.is_none() {
        return format!("not {}", out.join(" and "));
    } else if only {
        out.insert(0, format!("only {kind}"))
    } else if neg {
        out.insert(0, format!("not {kind}"))
    } else if kind != "all" || out.is_empty() {
        out.insert(0, kind.to_string())
    }
    out.join(if parts.iter().any(|s| s.eq_ignore_ascii_case("or")) {
        " or "
    } else {
        " and "
    })
}
fn list(ctx: &mut Ctx, obj: &Value) -> Js<Vec<String>> {
    let owner = ctx.member_get(obj, "__mediaOwner")?;
    let v = if owner.as_obj().is_some() {
        activation::attr(ctx, &owner, "media")?
    } else {
        ctx.member_get(obj, "__text")?
    };
    Ok(syntax::split(&string(ctx, &v)?, |c| c == ',')
        .into_iter()
        .filter(|q| !q.is_empty())
        .map(query)
        .collect())
}
fn write(ctx: &mut Ctx, obj: &Value, text: &str) -> Js {
    let owner = ctx.member_get(obj, "__mediaOwner")?;
    if owner.as_obj().is_some() {
        invoke(
            ctx,
            &owner,
            "setAttribute",
            &[Value::str("media"), Value::str(text)],
        )?;
    } else {
        hidden(ctx, obj, "__text", Value::str(text))?;
        let sheet = ctx.member_get(obj, "__sheet")?;
        if sheet.as_obj().is_some() {
            sheet::dirty(ctx, &sheet)?;
        }
    }
    Ok(Undefined)
}
fn operation(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let mut entries = list(ctx, &obj)?;
    match op {
        "toString" => return Ok(Value::str(entries.join(", "))),
        "item" => {
            return Ok(entries
                .get(index(ctx, arg(args, 0))?)
                .map_or(Null, |s| Value::str(s.as_str())))
        }
        _ => {}
    }
    let input = args
        .first()
        .ok_or_else(|| ctx.make_error("TypeError", "Expected a media query"))?;
    let q = query(&ctx.coerce_string(input)?);
    if op == "appendMedium" {
        if !entries.contains(&q) {
            entries.push(q)
        }
    } else if let Some(i) = entries.iter().position(|t| *t == q) {
        entries.remove(i);
    } else {
        return Err(exception(ctx, "NotFoundError", "Medium not found"));
    }
    write(ctx, &obj, &entries.join(", "))
}
pub(super) fn make(ctx: &mut Ctx, owner: &Value, sheet: &Value, text: &str) -> Js {
    let obj = instance(ctx, "MediaList")?;
    hidden(ctx, &obj, "__mediaOwner", owner.clone())?;
    hidden(ctx, &obj, "__sheet", sheet.clone())?;
    hidden(ctx, &obj, "__text", Value::str(text))?;
    methods(
        ctx,
        &obj,
        &[
            ("item", 1),
            ("appendMedium", 1),
            ("deleteMedium", 1),
            ("toString", 0),
        ],
        operation,
    )?;
    properties(
        ctx,
        &obj,
        &["length", "mediaText"],
        &["mediaText"],
        |ctx, obj, key, value| {
            if let Some(v) = value {
                let text = string(ctx, v)?;
                return write(ctx, &obj, &text);
            }
            let entries = list(ctx, &obj)?;
            Ok(if key == "length" {
                Num(entries.len() as f64)
            } else {
                Value::str(entries.join(", "))
            })
        },
    );
    let handler = ctx.new_object_with_proto(&Null);
    methods(ctx, &handler, &[("get", 3)], |ctx, _, _, args| {
        if let Some(Value::Str(k)) = args.get(1) {
            if let Ok(i) = k.parse::<usize>() {
                return Ok(list(ctx, &args[0])?
                    .get(i)
                    .map_or(Undefined, |s| Value::str(s.as_str())));
            }
        }
        collections::reflect(ctx, "get", &args[..2])
    })?;
    ctx.construct_value(collections::root(ctx, "computed.proxy"), &[obj, handler])
}
