//! Shadow roots use an arena subtree. A marked style element mirrors the
//! sheets adopted by each root into the document cascade.
use super::*;
mod adopted;

fn attach(ctx: &mut Ctx, host: Value, args: &[Value]) -> Js {
    let existing = ctx.member_get(&host, "__shadow")?;
    if existing.as_obj().is_some() {
        return Ok(existing);
    }
    let doc = global(ctx, "document")?;
    let root = invoke(ctx, &doc, "createElement", &[Value::str("div")])?;
    let frag = prototype(ctx, "DocumentFragment")?;
    let lookup = ctx.member_get(&frag, "getElementById")?;
    hidden(ctx, &root, "getElementById", lookup)?;
    let g = ctx.global_this();
    let mut ids = global(ctx, "__shadowRootIds")?;
    if ids.as_obj().is_none() {
        ids = ctx.new_object_with_proto(&Null);
        hidden(ctx, &g, "__shadowRootIds", ids.clone())?;
    }
    let raw = ctx.member_get(&root, "__node")?;
    let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
    ctx.member_set(&ids, &id.0.to_string(), Bool(true))?;
    let parent = ctx.member_get(&host, "__node")?;
    call(ctx, "__appendChild", &[parent, raw])?;
    hidden(ctx, &root, "host", host.clone())?;
    let init = dictionary(ctx, arg(args, 0))?;
    let mode = ctx.member_get(&init, "mode")?;
    let has_mode = mode.boolean_value(ctx);
    hidden(
        ctx,
        &root,
        "mode",
        if has_mode { mode } else { Value::str("open") },
    )?;
    let seq = global(ctx, "__shadowHostSeq")?
        .as_num_opt()
        .unwrap_or_default()
        + 1.;
    hidden(ctx, &g, "__shadowHostSeq", Num(seq))?;
    invoke(
        ctx,
        &host,
        "setAttribute",
        &[
            Value::str("data-wpt-shadow-host"),
            Value::str(seq.to_string()),
        ],
    )?;
    hidden(
        ctx,
        &root,
        "__hostSel",
        Value::str(format!("[data-wpt-shadow-host=\"{seq}\"]")),
    )?;
    adopted::install(ctx, &root)?;
    let sheets = collections::queries::shadow_sheets(ctx, id)?;
    hidden(ctx, &root, "styleSheets", sheets)?;
    hidden(ctx, &host, "__shadow", root.clone())?;
    Ok(root)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let doc = global(ctx, "document")?;
    adopted::install(ctx, &doc)?;
    for name in ["Document", "ShadowRoot"] {
        let proto = prototype(ctx, name)?;
        adopted::accessors(ctx, &proto);
    }
    let proto = prototype(ctx, "Element")?;
    let f = ctx.new_native_fn("attachShadow", 1, Rc::new(attach));
    hidden(ctx, &proto, "attachShadow", f)?;
    let get = ctx.new_native_fn(
        "get shadowRoot",
        0,
        Rc::new(|ctx, el, _| {
            let root = ctx.member_get(&el, "__shadow")?;
            Ok(
                if root.as_obj().is_some() && field(ctx, &root, "mode")?.as_ref() == "open" {
                    root
                } else {
                    Null
                },
            )
        }),
    );
    ctx.define_accessor_value(&proto, "shadowRoot", Some(get), None, true);
    Ok(())
}
fn scoped(css: &str, host: &str) -> String {
    let mut result = String::new();
    let mut rest = css;
    while let Some(i) = rest.find('{') {
        let selector = rest[..i].trim();
        let mut depth = 0;
        let mut end = rest.len();
        let mut quote = None;
        let mut escaped = false;
        for (j, c) in rest[i..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if let Some(q) = quote {
                if c == q {
                    quote = None
                }
                continue;
            }
            match c {
                '\'' | '"' => quote = Some(c),
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + j + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        if selector.starts_with('@') {
            result.push_str(selector)
        } else {
            for (j, sel) in selector.split(',').map(str::trim).enumerate() {
                if j > 0 {
                    result.push_str(", ")
                }
                result.push_str(host);
                if let Some(tail) = sel
                    .strip_prefix(":host")
                    .filter(|t| !t.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
                {
                    if let Some((inner, after)) =
                        tail.strip_prefix('(').and_then(|s| s.split_once(')'))
                    {
                        result.push_str(inner);
                        result.push_str(after);
                    } else {
                        result.push_str(tail)
                    }
                } else {
                    result.push(' ');
                    result.push_str(sel)
                }
            }
        }
        result.push(' ');
        result.push_str(&rest[i..end]);
        result.push('\n');
        rest = &rest[end..];
    }
    result
}
