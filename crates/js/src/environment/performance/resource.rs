//! CSS resource tracking is activated by the first resource observer. Record
//! completion only once the network request settles, even on a failed fetch.
use super::*;

fn record(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let now = global(ctx, "performance")
        .and_then(|p| invoke(ctx, &p, "now", &[]))
        .ok()
        .and_then(|v| v.as_num_opt())
        .unwrap_or_default();
    let entry = construct(ctx, "PerformanceResourceTiming")?;
    let name = ctx.coerce_string(arg(args, 0))?;
    let ty = arg(args, 1);
    let initiator = if ty.boolean_value(ctx) {
        ty.clone()
    } else {
        Value::str("other")
    };
    common(ctx, &entry, Value::str(name), "resource", initiator)?;
    fields(ctx, &entry, NETWORK, now)?;
    fields(ctx, &entry, ["startTime", "responseEnd"], now)?;
    fields(
        ctx,
        &entry,
        ["secureConnectionStart", "redirectStart", "redirectEnd"],
        0.,
    )?;
    let list = global(ctx, "__resourceEntries")?;
    invoke(ctx, &list, "push", std::slice::from_ref(&entry))?;
    observer::notify(ctx, "resource", entry)?;
    Ok(Undefined)
}
fn fetch(ctx: &mut Ctx, raw: &str, cors: bool) -> Js<()> {
    if raw.is_empty() {
        return Ok(());
    }
    let doc = global(ctx, "document")?;
    let base = ctx.member_get(&doc, "baseURI")?;
    let ctor = global(ctx, "URL")?;
    let url = ctx
        .construct_value(ctor, &[Value::str(raw), base])
        .and_then(|o| field(ctx, &o, "href"))
        .unwrap_or_else(|_| raw.into());
    let seen = global(ctx, "__fetchedResources")?;
    if flag(ctx, &seen, &url)? {
        return Ok(());
    }
    ctx.member_set(&seen, &url, Bool(true))?;
    let headers = if cors {
        let origin = global(ctx, "origin")?;
        serde_json::json!({"Origin":origin.to_rust_string_lossy(ctx)}).to_string()
    } else {
        "{}".into()
    };
    let url = Value::str(url);
    let args = [url.clone(), Value::str("css")];
    let Ok(id) = call(
        ctx,
        "__startFetch",
        &[
            Value::str("GET"),
            url.clone(),
            Value::str(""),
            Value::str(headers),
        ],
    ) else {
        return record(ctx, Undefined, &args).map(drop);
    };
    let f = ctx.new_native_fn("", 0, Rc::new(record));
    let done = bind(ctx, f, &[Undefined, args[0].clone(), args[1].clone()])?;
    let pending = global(ctx, "__pendingFetches")?;
    let key = id.to_rust_string_lossy(ctx);
    let req = object(
        ctx,
        &[("url", url), ("resolve", done.clone()), ("reject", done)],
    )?;
    ctx.member_set(&pending, &key, req)
}
fn declarations(ctx: &mut Ctx, text: &str, font: bool) -> Js<()> {
    for decl in text.split(';') {
        let Some((prop, value)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let cors = if font {
            if prop != "src" {
                continue;
            }
            true
        } else {
            match prop.as_str() {
                "shape-outside" => true,
                "background"
                | "background-image"
                | "border-image"
                | "border-image-source"
                | "mask"
                | "mask-image"
                | "-webkit-mask"
                | "-webkit-mask-image"
                | "list-style-image"
                | "cursor"
                | "content" => false,
                _ => continue,
            }
        };
        for (i, _) in value.to_ascii_lowercase().match_indices("url(") {
            if let Some((raw, _)) = value[i + 4..].split_once(')') {
                fetch(ctx, raw.trim().trim_matches(['\'', '"']), cors)?;
            }
        }
    }
    Ok(())
}
fn element(ctx: &mut Ctx, el: &Value) -> Js<()> {
    if field(ctx, el, "tagName")?.eq_ignore_ascii_case("style") {
        let text = field(ctx, el, "textContent")?;
        let lower = text.to_ascii_lowercase();
        for (i, _) in lower.match_indices("@import") {
            let v = text[i + 7..].trim_start();
            let v = if v.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("url(")) {
                v[4..].trim_start()
            } else {
                v
            };
            let url = v
                .trim_start_matches(['\'', '"'])
                .split(['\'', '"', ')', ';', ' ', '\n', '\t', '\r'])
                .next()
                .unwrap_or("");
            fetch(ctx, url, false)?;
        }
        for (i, _) in lower.match_indices("@font-face") {
            if let Some((block, _)) = text[i + 10..]
                .trim_start()
                .strip_prefix('{')
                .and_then(|v| v.split_once('}'))
            {
                declarations(ctx, block, true)?;
            }
        }
    } else if let Value::Str(s) = invoke(ctx, el, "getAttribute", &[Value::str("style")])? {
        declarations(ctx, &s, false)?;
    }
    Ok(())
}
fn subtree(ctx: &mut Ctx, el: Value) -> Js<()> {
    let mut todo = vec![el];
    while let Some(el) = todo.pop() {
        if !el.boolean_value(ctx) || number(ctx, &el, "nodeType")? != 1. {
            continue;
        }
        let _ = element(ctx, &el);
        let children = ctx.member_get(&el, "children")?;
        todo.extend(items(ctx, &children)?.into_iter().rev());
    }
    Ok(())
}
fn changed(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    for rec in items(ctx, arg(args, 0))? {
        let target = ctx.member_get(&rec, "target")?;
        match &*field(ctx, &rec, "type")? {
            "attributes" => {
                let _ = element(ctx, &target);
            }
            "characterData" => {
                let p = ctx.member_get(&target, "parentNode")?;
                let _ = element(ctx, &p);
            }
            _ => {
                let added = ctx.member_get(&rec, "addedNodes")?;
                for el in items(ctx, &added)? {
                    subtree(ctx, el)?;
                }
            }
        }
    }
    Ok(Undefined)
}
pub(super) fn observe(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let doc = global(ctx, "document")?;
    if !flag(ctx, &g, "__resourceMOStarted")? {
        let ctor = global(ctx, "MutationObserver")?;
        let cb = ctx.new_native_fn("", 1, Rc::new(changed));
        let mo = ctx.construct_value(ctor, &[cb])?;
        let filter = ctx.make_array(vec![Value::str("style")]);
        let opts = object(
            ctx,
            &[
                ("childList", Bool(true)),
                ("subtree", Bool(true)),
                ("attributes", Bool(true)),
                ("attributeFilter", filter),
                ("characterData", Bool(true)),
            ],
        )?;
        invoke(ctx, &mo, "observe", &[doc.clone(), opts])?;
        ctx.member_set(&g, "__resourceMOStarted", Bool(true))?;
    }
    let root = ctx.member_get(&doc, "documentElement")?;
    subtree(ctx, root)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let seen = ctx.new_object_with_proto(&Null);
    ctx.member_set(g, "__fetchedResources", seen)?;
    let f = ctx.new_native_fn("__recordResourceTiming", 2, Rc::new(record));
    ctx.member_set(g, "__recordResourceTiming", f)
}
