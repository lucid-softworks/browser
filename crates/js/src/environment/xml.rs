//! DOM parsing and serialization share the detached-document factories.
use super::*;
mod parse;
mod serialize;
pub(crate) use serialize::serialize;

fn xml_document(ctx: &mut Ctx, mime: &str) -> Js {
    let doc = documents::bare(ctx, mime)?;
    let proto = prototype(ctx, "Document")?;
    collections::reflect(ctx, "setPrototypeOf", &[doc.clone(), proto])?;
    Ok(doc)
}
fn parse_string(ctx: &mut Ctx, parser: Value, args: &[Value]) -> Js {
    let source = ctx.coerce_string(arg(args, 0))?;
    let mime = ctx.coerce_string(arg(args, 1))?.to_ascii_lowercase();
    let main = global(ctx, "document")?;
    let url = ctx.member_get(&parser, "_creatorDocURL")?;
    let doc = if mime == "text/html" {
        let api = ctx.member_get(&main, "implementation")?;
        let doc = invoke(ctx, &api, "createHTMLDocument", &[])?;
        let head = ctx.member_get(&doc, "head")?;
        let body = ctx.member_get(&doc, "body")?;
        let h = ctx.member_get(&head, "__node")?;
        let b = ctx.member_get(&body, "__node")?;
        call(ctx, "__parseHtmlSections", &[h, b, Value::str(source)])?;
        doc
    } else if matches!(mime.as_str(), "text/xml" | "application/xml") || mime.ends_with("+xml") {
        let doc = xml_document(ctx, &mime)?;
        if parse::fill(ctx, &doc, &source).is_err() {
            let error = xml_document(ctx, &mime)?;
            let root = invoke(
                ctx,
                &error,
                "createElementNS",
                &[
                    Value::str("http://www.mozilla.org/newlayout/xml/parsererror.xml"),
                    Value::str("parsererror"),
                ],
            )?;
            ctx.member_set(&root, "textContent", Value::str("XML Parsing Error"))?;
            invoke(ctx, &error, "appendChild", &[root])?;
            error
        } else {
            doc
        }
    } else {
        return Ok(main);
    };
    for key in ["URL", "documentURI", "baseURI"] {
        wrappers::getter(ctx, &doc, key, url.clone());
    }
    wrappers::getter(ctx, &doc, "readyState", Value::str("complete"));
    Ok(doc)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    for (name, key, arity) in [
        ("DOMParser", "parseFromString", 2),
        ("XMLSerializer", "serializeToString", 1),
    ] {
        let ctor = constructor(ctx, name, 0, move |ctx, obj, _| {
            if name == "DOMParser" {
                let doc = global(ctx, "document")?;
                let url = ctx.member_get(&doc, "URL")?;
                hidden(ctx, obj, "_creatorDocURL", url)?;
            }
            Ok(Undefined)
        })?;
        let g = ctx.global_this();
        hidden(ctx, &g, name, ctor)?;
        let proto = prototype(ctx, name)?;
        methods(ctx, &proto, &[(key, arity)], |ctx, obj, key, args| {
            if key == "parseFromString" {
                parse_string(ctx, obj, args)
            } else {
                serialize::serialize(ctx, arg(args, 0))
            }
        })?;
    }
    Ok(())
}
