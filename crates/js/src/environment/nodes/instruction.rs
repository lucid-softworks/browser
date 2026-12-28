//! Processing instructions expose XML pseudo-attributes backed by CharacterData.
use super::*;

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "ProcessingInstruction")?;
    methods(
        ctx,
        &proto,
        &[
            ("getAttribute", 1),
            ("hasAttribute", 1),
            ("hasAttributes", 0),
            ("getAttributeNames", 0),
            ("setAttribute", 2),
            ("removeAttribute", 1),
            ("toggleAttribute", 1),
        ],
        attribute,
    )
}

// XML 1.0 Name, which allows colons independently of namespace conventions.
fn valid_name(name: &str) -> bool {
    let start = |c: char| {
        matches!(c as u32,
        0x3a | 0x41..=0x5a | 0x5f | 0x61..=0x7a |
        0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x2ff | 0x370..=0x37d |
        0x37f..=0x1fff | 0x200c..=0x200d | 0x2070..=0x218f | 0x2c00..=0x2fef |
        0x3001..=0xd7ff | 0xf900..=0xfdcf | 0xfdf0..=0xfffd | 0x10000..=0xeffff)
    };
    let mut chars = name.chars();
    chars.next().is_some_and(start) && chars.all(|c| start(c) ||
        matches!(c as u32, 0x2d..=0x2e | 0x30..=0x39 | 0xb7 | 0x300..=0x36f | 0x203f..=0x2040))
}

fn xml_char(c: char) -> bool {
    matches!(c as u32, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
}

fn reference(s: &str) -> Option<char> {
    match s {
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "gt" => Some('>'),
        "lt" => Some('<'),
        _ => {
            let digits = s.strip_prefix('#')?;
            let (digits, radix) = digits.strip_prefix('x').map_or((digits, 10), |d| (d, 16));
            if digits.starts_with('+') {
                return None;
            }
            char::from_u32(u32::from_str_radix(digits, radix).ok()?).filter(|&c| xml_char(c))
        }
    }
}

fn value(mut raw: &str) -> Option<String> {
    if raw.contains('<') || !raw.chars().all(xml_char) {
        return None;
    }
    let mut result = String::new();
    while let Some((before, tail)) = raw.split_once('&') {
        let (entity, rest) = tail.split_once(';')?;
        result.push_str(before);
        result.push(reference(entity)?);
        raw = rest;
    }
    result.push_str(raw);
    Some(result)
}

// Parse atomically. A malformed or duplicate attribute invalidates the list.
fn parse(mut data: &str) -> Option<dom::AttrMap> {
    let space = |c| matches!(c, ' ' | '\t' | '\n' | '\r');
    let mut attrs = dom::AttrMap::new();
    data = data.trim_start_matches(space);
    while !data.is_empty() {
        let (key, tail) = data.split_once('=')?;
        let name = key.trim_end_matches(space);
        if !valid_name(name) || attrs.contains_key(name) {
            return None;
        }
        let tail = tail.trim_start_matches(space);
        let quote = tail.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (raw, rest) = tail[1..].split_once(quote)?;
        attrs.insert(name.to_owned(), value(raw)?);
        if !rest.is_empty() && !rest.starts_with(space) {
            return None;
        }
        data = rest.trim_start_matches(space);
    }
    Some(attrs)
}

fn serialize(attrs: dom::AttrMap) -> String {
    let mut data = String::new();
    for (name, value) in attrs {
        if !data.is_empty() {
            data.push(' ');
        }
        data.push_str(&name);
        data.push_str("=\"");
        for c in value.chars() {
            match c {
                '&' => data.push_str("&amp;"),
                '"' => data.push_str("&quot;"),
                '<' => data.push_str("&lt;"),
                '>' => data.push_str("&gt;"),
                _ => data.push(c),
            }
        }
        data.push('"');
    }
    data
}

fn invalid(ctx: &mut Ctx) -> Value {
    exception(ctx, "InvalidCharacterError", "Invalid XML name or value")
}

fn attribute(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let id = check(ctx, &obj)?.ok_or_else(|| illegal(ctx))?;
    let name = if matches!(op, "hasAttributes" | "getAttributeNames") {
        String::new()
    } else {
        let arg = args.first().ok_or_else(|| illegal(ctx))?;
        ctx.coerce_string(arg)?.to_string()
    };
    let value = if op == "setAttribute" {
        let arg = args.get(1).ok_or_else(|| illegal(ctx))?;
        let raw = ctx.coerce_string(arg)?;
        let text = primitives::decode_lumen_string(&raw);
        // Round-trip to reject unpaired UTF-16 units without rejecting literal U+FFFD.
        let roundtrip = primitives::js_str(ctx, &text);
        if ctx.coerce_string(&roundtrip)? != raw || !text.chars().all(xml_char) {
            return Err(invalid(ctx));
        }
        text
    } else {
        String::new()
    };
    let mut attrs = {
        let host = host_state(ctx);
        let doc = host.doc.borrow();
        let NodeData::ProcessingInstruction(pi) = &doc.get(id).data else {
            return Err(illegal(ctx));
        };
        parse(&pi.data).unwrap_or_default()
    };
    let present = attrs.contains_key(&name);
    let result = match op {
        "hasAttributes" => return Ok(Bool(!attrs.is_empty())),
        "getAttributeNames" => return Ok(ctx.make_array(attrs.keys().map(Value::str).collect())),
        "getAttribute" => {
            return Ok(attrs
                .get(&name)
                .map_or(Null, |s| primitives::js_str(ctx, s)))
        }
        "hasAttribute" => return Ok(Bool(present)),
        "removeAttribute" => {
            if attrs.shift_remove(&name).is_none() {
                return Ok(Undefined);
            }
            Undefined
        }
        _ if !valid_name(&name) => return Err(invalid(ctx)),
        "toggleAttribute" => {
            let next = args
                .get(1)
                .filter(|v| !matches!(v, Undefined))
                .map_or(!present, |v| v.boolean_value(ctx));
            if next == present {
                return Ok(Bool(next));
            }
            if next {
                attrs.insert(name, value);
            } else {
                attrs.shift_remove(&name);
            }
            Bool(next)
        }
        _ => {
            attrs.insert(name, value);
            Undefined
        }
    };
    let data = primitives::js_str(ctx, &serialize(attrs));
    mutations::character::replace(ctx, id, 0, usize::MAX, data)?;
    Ok(result)
}
