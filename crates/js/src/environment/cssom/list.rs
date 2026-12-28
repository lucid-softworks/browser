//! Each list and its rule wrappers survive edits to neighboring rules.
use super::*;
pub(super) fn new(ctx: &mut Ctx) -> Js {
    let list = ctx.make_array(vec![]);
    let proto = prototype(ctx, "CSSRuleList")?;
    collections::reflect(ctx, "setPrototypeOf", &[list.clone(), proto])?;
    methods(ctx, &list, &[("item", 1)], |ctx, list, _, args| {
        let i = index(ctx, arg(args, 0))?;
        let v = ctx.member_get(&list, &i.to_string())?;
        Ok(if matches!(v, Undefined) { Null } else { v })
    })?;
    Ok(list)
}
fn publish(ctx: &mut Ctx, list: &Value, rules: &[Value], keyframes: &Value) -> Js<()> {
    let prev = number(ctx, list, "length")? as usize;
    for (i, rule) in rules.iter().enumerate() {
        let key = i.to_string();
        ctx.member_set(list, &key, rule.clone())?;
        if keyframes.as_obj().is_some() {
            hidden(ctx, keyframes, &key, rule.clone())?;
        }
    }
    if keyframes.as_obj().is_some() {
        for i in rules.len()..prev {
            collections::reflect(
                ctx,
                "deleteProperty",
                &[keyframes.clone(), Value::str(i.to_string())],
            )?;
        }
    }
    ctx.member_set(list, "length", Num(rules.len() as f64))?;
    Ok(())
}
fn detach(ctx: &mut Ctx, rule: &Value) -> Js<()> {
    hidden(ctx, rule, "__sheet", Null)?;
    hidden(ctx, rule, "__parent", Null)
}
pub(super) fn replace(
    ctx: &mut Ctx,
    sheet: &Value,
    parent: &Value,
    text: &str,
    constructed: bool,
    depth: usize,
) -> Js<()> {
    if depth > 48 {
        return Err(exception(
            ctx,
            "SyntaxError",
            "Stylesheet nesting limit exceeded",
        ));
    }
    let owner = if parent.as_obj().is_some() {
        parent
    } else {
        sheet
    };
    let list = ctx.member_get(owner, "__rules")?;
    let frames = parent.as_obj().is_some() && number(ctx, parent, "type")? == 7.;
    let mut next = vec![];
    for parsed in parse::rules(text) {
        if constructed && parsed.kind == "@import" {
            continue;
        }
        next.push(rule::make(ctx, sheet, parent, parsed, frames, depth)?);
    }
    for r in items(ctx, &list)? {
        detach(ctx, &r)?;
    }
    publish(ctx, &list, &next, if frames { parent } else { &Null })
}
pub(super) fn namespaces(ctx: &mut Ctx, sheet: &Value) -> Js<selector::Namespaces> {
    let mut ns = selector::Namespaces::default();
    if sheet.as_obj().is_some() {
        let list = ctx.member_get(sheet, "__rules")?;
        // Only the leading imports and namespaces matter. Copying the full
        // rule list on each selector read makes sheet serialization quadratic.
        let len = number(ctx, &list, "length")? as usize;
        for i in 0..len {
            let rule = ctx.member_get(&list, &i.to_string())?;
            let ty = number(ctx, &rule, "type")?;
            if ty == 10. {
                let pre = field(ctx, &rule, "__prelude")?;
                let (p, uri) = selector::namespace(&pre);
                if p.is_empty() {
                    ns.default = Some(uri.into())
                } else {
                    ns.prefixes.insert(p.into(), uri.into());
                }
            } else if ty != 3. {
                break;
            }
        }
    }
    Ok(ns)
}
fn bounds(ctx: &mut Ctx) -> Value {
    exception(ctx, "IndexSizeError", "Index out of bounds")
}
fn order(ctx: &mut Ctx) -> Value {
    exception(ctx, "HierarchyRequestError", "Invalid rule order")
}
fn namespace_error(ctx: &mut Ctx) -> Value {
    exception(
        ctx,
        "InvalidStateError",
        "Cannot change namespaces once other rules are present",
    )
}
pub(super) fn edit(ctx: &mut Ctx, sheet: &Value, parent: &Value, op: &str, args: &[Value]) -> Js {
    let group = parent.as_obj().is_some();
    let owner = if group { parent } else { sheet };
    let list = ctx.member_get(owner, "__rules")?;
    let mut rules = items(ctx, &list)?;
    let insert = matches!(op, "insertRule" | "addRule");
    let pos = arg(
        args,
        match op {
            "addRule" => 2,
            "insertRule" => 1,
            _ => 0,
        },
    );
    let i = if op == "addRule" && matches!(pos, Undefined) {
        rules.len()
    } else {
        index(ctx, pos)?
    };
    if i > rules.len() || !insert && i == rules.len() {
        return Err(bounds(ctx));
    }
    let types = rules
        .iter()
        .map(|r| number(ctx, r, "type").map(|t| t as u8))
        .collect::<Js<Vec<_>>>()?;
    let ordinary = types.iter().any(|t| !matches!(t, 3 | 10));
    if insert {
        let text = if op == "addRule" {
            format!(
                "{} {{ {} }}",
                ctx.coerce_string(arg(args, 0))?,
                ctx.coerce_string(arg(args, 1))?
            )
        } else {
            ctx.coerce_string(arg(args, 0))?.to_string()
        };
        let mut input = parse::rules(&text);
        if input.len() != 1 {
            return Err(exception(ctx, "SyntaxError", "Expected one rule"));
        }
        let parsed = input.remove(0);
        if rule::class(&parsed.kind).0 == "CSSRule" {
            return Err(exception(ctx, "SyntaxError", "Unsupported at-rule"));
        }
        if parsed.kind == "style"
            && (!text.contains('{') || namespaces(ctx, sheet)?.normalize(parsed.prelude).is_none())
        {
            return Err(exception(ctx, "SyntaxError", "Invalid rule selector"));
        }
        match parsed.kind.as_str() {
            "@import" | "@namespace" if group => return Err(order(ctx)),
            "@import" if flag(ctx, sheet, "__constructed")? => {
                return Err(exception(
                    ctx,
                    "SyntaxError",
                    "Cannot import into a constructed sheet",
                ))
            }
            "@import" if types[..i].iter().any(|t| *t != 3) => return Err(order(ctx)),
            "@namespace" if ordinary => return Err(namespace_error(ctx)),
            "@import" | "@namespace" => {}
            _ if types[i..].iter().any(|t| matches!(t, 3 | 10)) => return Err(order(ctx)),
            _ => {}
        }
        let added = rule::make(ctx, sheet, parent, parsed, false, 0)?;
        rules.insert(i, added);
    } else {
        if types[i] == 10 && ordinary {
            return Err(namespace_error(ctx));
        }
        detach(ctx, &rules.remove(i))?;
    }
    publish(ctx, &list, &rules, &Null)?;
    sheet::dirty(ctx, sheet)?;
    Ok(if insert { Num(i as f64) } else { Undefined })
}
pub(super) fn keyframes(ctx: &mut Ctx, parent: Value, op: &'static str, args: &[Value]) -> Js {
    let sheet = ctx.member_get(&parent, "__sheet")?;
    let list = ctx.member_get(&parent, "__rules")?;
    let mut rules = items(ctx, &list)?;
    let input = ctx.coerce_string(arg(args, 0))?;
    if op == "appendRule" {
        for parsed in parse::rules(&input) {
            rules.push(rule::make(ctx, &sheet, &parent, parsed, true, 0)?)
        }
    } else {
        let key = parse::key(&input);
        let mut found = None;
        for (i, r) in rules.iter().enumerate().rev() {
            if parse::key(&field(ctx, r, "__prelude")?) == key {
                found = Some(i);
                break;
            }
        }
        if op == "findRule" {
            return Ok(found.map_or(Null, |i| rules[i].clone()));
        }
        let Some(i) = found else { return Ok(Undefined) };
        detach(ctx, &rules.remove(i))?;
    }
    publish(ctx, &list, &rules, &parent)?;
    sheet::dirty(ctx, &sheet)?;
    Ok(Undefined)
}
pub(super) fn serialize(ctx: &mut Ctx, owner: &Value, nested: bool) -> Js<String> {
    let list = ctx.member_get(owner, "__rules")?;
    let mut out = String::new();
    for r in items(ctx, &list)? {
        if nested {
            out.push_str("  ")
        } else if !out.is_empty() {
            out.push('\n')
        }
        out.push_str(&field(ctx, &r, "cssText")?);
        if nested {
            out.push('\n')
        }
    }
    Ok(out)
}
