//! Streaming XML tokenizer. DTDs supply metadata only, never external resources.
use super::*;
use quick_xml::{events::Event, name::ResolveResult, NsReader, XmlVersion};

fn text(bytes: &[u8]) -> Js<&str> {
    std::str::from_utf8(bytes).map_err(|_| Undefined)
}
fn namespace(ns: ResolveResult<'_>) -> Js {
    match ns {
        ResolveResult::Bound(v) => Ok(Value::str(
            quick_xml::escape::unescape(text(v.as_ref())?)
                .map_err(|_| Undefined)?
                .as_ref(),
        )),
        ResolveResult::Unbound => Ok(Null),
        ResolveResult::Unknown(_) => Err(Undefined),
    }
}
fn doctype(ctx: &mut Ctx, doc: &Value, s: &str) -> Js {
    let name = s.split_whitespace().next().ok_or(Undefined)?;
    let mut rest = s[name.len()..].trim_start();
    let public = rest.starts_with("PUBLIC");
    let system = rest.starts_with("SYSTEM");
    let mut quoted = || {
        let start = rest.find(['\'', '"']).ok_or(Undefined)?;
        let quote = rest.as_bytes()[start] as char;
        rest = &rest[start + 1..];
        let (v, tail) = rest.split_once(quote).ok_or(Undefined)?;
        rest = tail;
        Ok(Value::str(v))
    };
    let public_id = if public { quoted()? } else { Value::str("") };
    let system_id = if public || system {
        quoted()?
    } else {
        Value::str("")
    };
    let api = ctx.member_get(doc, "implementation")?;
    invoke(
        ctx,
        &api,
        "createDocumentType",
        &[Value::str(name), public_id, system_id],
    )
}
pub(super) fn fill(ctx: &mut Ctx, doc: &Value, source: &str) -> Js<()> {
    let mut reader = NsReader::from_str(source);
    reader.config_mut().check_comments = true;
    let mut stack = vec![doc.clone()];
    let mut root = false;
    let mut content = String::new();
    loop {
        let event = reader.read_event().map_err(|_| Undefined)?;
        match &event {
            Event::Text(s) => {
                content.push_str(
                    &s.xml_content(XmlVersion::Implicit1_0)
                        .map_err(|_| Undefined)?,
                );
                continue;
            }
            Event::GeneralRef(s) => {
                let entity = format!("&{};", text(s)?);
                content.push_str(&quick_xml::escape::unescape(&entity).map_err(|_| Undefined)?);
                continue;
            }
            _ => {}
        }
        let parent = stack.last().ok_or(Undefined)?;
        if !content.is_empty() {
            if stack.len() > 1 {
                let node = invoke(ctx, doc, "createTextNode", &[Value::str(&content)])?;
                invoke(ctx, parent, "appendChild", &[node])?;
            } else if !content.trim().is_empty() {
                return Err(Undefined);
            }
            content.clear();
        }
        let open = matches!(event, Event::Start(_));
        let node = match event {
            Event::Start(el) | Event::Empty(el) => {
                if stack.len() == 1 && std::mem::replace(&mut root, true) {
                    return Err(Undefined);
                }
                let ns = namespace(reader.resolver().resolve_element(el.name()).0)?;
                let node = invoke(
                    ctx,
                    doc,
                    "createElementNS",
                    &[ns, Value::str(text(el.name().as_ref())?)],
                )?;
                for attr in el.attributes() {
                    let a = attr.map_err(|_| Undefined)?;
                    let key = text(a.key.as_ref())?;
                    let ns = if key == "xmlns" || key.starts_with("xmlns:") {
                        Value::str("http://www.w3.org/2000/xmlns/")
                    } else {
                        namespace(reader.resolver().resolve_attribute(a.key).0)?
                    };
                    let v = a
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(|_| Undefined)?;
                    invoke(
                        ctx,
                        &node,
                        "setAttributeNS",
                        &[ns, Value::str(key), Value::str(v.as_ref())],
                    )?;
                }
                node
            }
            Event::End(_) => {
                stack.pop();
                continue;
            }
            Event::CData(s) if stack.len() > 1 => {
                invoke(ctx, doc, "createCDATASection", &[Value::str(text(&s)?)])?
            }
            Event::Comment(s) => invoke(ctx, doc, "createComment", &[Value::str(text(&s)?)])?,
            Event::PI(pi) => invoke(
                ctx,
                doc,
                "createProcessingInstruction",
                &[
                    Value::str(text(pi.target())?),
                    Value::str(text(pi.content())?.trim_start()),
                ],
            )?,
            Event::DocType(s) if !root => doctype(ctx, doc, text(&s)?)?,
            Event::Decl(_) if !root => continue,
            Event::Eof if root && stack.len() == 1 => return Ok(()),
            _ => return Err(Undefined),
        };
        invoke(ctx, parent, "appendChild", std::slice::from_ref(&node))?;
        if open {
            stack.push(node)
        }
    }
}
