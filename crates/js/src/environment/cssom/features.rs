//! CSSFontFeatureValuesRule maps retain insertion order and notify their sheet.
use super::*;
// CSS Fonts defines a fixed serialization order for the feature blocks.
// Within each block the Map retains each name's first insertion position.
const BLOCKS: [(&str, &str); 7] = [
    ("swash", "swash"),
    ("stylistic", "stylistic"),
    ("ornaments", "ornaments"),
    ("annotation", "annotation"),
    ("characterVariant", "character-variant"),
    ("styleset", "styleset"),
    ("historicalForms", "historical-forms"),
];
/// A feature-values rule accepts family names, excluding unquoted generic
/// families. Validate each item before canonicalizing string escapes.
pub(super) fn families(value: &str) -> Option<String> {
    for part in syntax::split(value, |c| c == ',') {
        if part.is_empty() {
            return None;
        }
        if let Some(inner) = syntax::quoted(part) {
            if inner.len() + 2 != part.len() {
                return None;
            }
            continue;
        }
        if part.starts_with("--") || style::is_reserved_font_family_word(&syntax::unescape(part)) {
            return None;
        }
        let mut rest = part;
        while !rest.is_empty() {
            let word = selector::ident(rest)?;
            rest = rest[word.len()..].trim_start();
        }
    }
    style::serialize_font_family(value)
}

fn definition(block: &str, decl: &str) -> Option<(String, Vec<Value>)> {
    let colon = syntax::find(decl, ':')?;
    let key = decl[..colon].trim();
    if selector::ident(key)? != key {
        return None;
    }
    let key = syntax::unescape(key);
    if syntax::wide(&key.to_ascii_lowercase()) || key.eq_ignore_ascii_case("default") {
        return None;
    }
    let nums = decl[colon + 1..]
        .split_ascii_whitespace()
        .map(|s| s.parse::<u32>().ok().map(|n| Num(n.into())))
        .collect::<Option<Vec<_>>>()?;
    let limit = match block {
        "styleset" => usize::MAX,
        "character-variant" => 2,
        _ => 1,
    };
    (1..=limit).contains(&nums.len()).then_some((key, nums))
}

fn op(ctx: &mut Ctx, map: Value, op: &'static str, args: &[Value]) -> Js {
    let store = ctx.member_get(&map, "__store")?;
    let k = arg(args, 0);
    match op {
        "entries" | "keys" | "values" => return invoke(ctx, &store, op, &[]),
        "get" | "has" => return invoke(ctx, &store, op, std::slice::from_ref(k)),
        "forEach" => {
            let it = invoke(ctx, &store, "entries", &[])?;
            loop {
                let next = invoke(ctx, &it, "next", &[])?;
                if flag(ctx, &next, "done")? {
                    break;
                }
                let pair = ctx.member_get(&next, "value")?;
                let key = ctx.member_get(&pair, "0")?;
                let val = ctx.member_get(&pair, "1")?;
                ctx.invoke(k.clone(), arg(args, 1).clone(), &[val, key, map.clone()])?;
            }
            return Ok(Undefined);
        }
        _ => {}
    }
    let result = if op == "set" {
        let v = arg(args, 1);
        let value = if matches!(v, Num(_)) {
            ctx.make_array(vec![v.clone()])
        } else {
            invoke(ctx, v, "slice", &[])?
        };
        invoke(ctx, &store, "set", &[k.clone(), value])?;
        Undefined
    } else {
        invoke(ctx, &store, op, args)?
    };
    let sheet = ctx.member_get(&map, "__sheet")?;
    sheet::dirty(ctx, &sheet)?;
    Ok(result)
}
pub(super) fn install(ctx: &mut Ctx, rule: &Value, sheet: &Value, body: &str) -> Js<()> {
    let ctor = global(ctx, "Map")?;
    let blocks = parse::rules(body);
    for rule_part in &blocks {
        if rule_part.kind == "style" && rule_part.body.is_empty() {
            if let Some((name, value)) = rule_part.prelude.split_once(':') {
                let value = value.trim().to_ascii_lowercase();
                if name.trim().eq_ignore_ascii_case("font-display")
                    && matches!(
                        value.as_str(),
                        "auto" | "block" | "swap" | "fallback" | "optional"
                    )
                {
                    hidden(ctx, rule, "__fontDisplay", Value::str(&value))?;
                }
            }
        }
    }
    for (name, block) in BLOCKS {
        let store = ctx.construct_value(ctor.clone(), &[])?;
        for r in &blocks {
            if !r.prelude.is_empty() || r.kind.strip_prefix('@') != Some(block) {
                continue;
            }
            for decl in syntax::split(r.body, |c| c == ';') {
                let Some((key, values)) = definition(block, decl) else {
                    continue;
                };
                let nums = ctx.make_array(values);
                invoke(ctx, &store, "set", &[Value::str(&key), nums])?;
            }
        }
        let obj = object(ctx, &[("__sheet", sheet.clone()), ("__store", store)])?;
        methods(
            ctx,
            &obj,
            &[
                ("get", 1),
                ("set", 2),
                ("has", 1),
                ("delete", 1),
                ("clear", 0),
                ("forEach", 1),
                ("entries", 0),
                ("keys", 0),
                ("values", 0),
            ],
            op,
        )?;
        iterator(ctx, &obj, "entries")?;
        properties(ctx, &obj, &["size"], &[], |ctx, m, _, _| {
            let store = ctx.member_get(&m, "__store")?;
            ctx.member_get(&store, "size")
        });
        hidden(ctx, rule, name, obj)?;
    }
    Ok(())
}
pub(super) fn serialize(ctx: &mut Ctx, rule: &Value, family: &str) -> Js<String> {
    let mut s = format!("@font-feature-values {family} {{ ");
    if let Value::Str(display) = ctx.member_get(rule, "__fontDisplay")? {
        s.push_str(&format!("font-display: {display}; "));
    }
    for (name, block) in BLOCKS {
        let m = ctx.member_get(rule, name)?;
        if number(ctx, &m, "size")? == 0. {
            continue;
        }
        s.push_str(&format!("@{block} {{ "));
        let it = invoke(ctx, &m, "entries", &[])?;
        loop {
            let n = invoke(ctx, &it, "next", &[])?;
            if flag(ctx, &n, "done")? {
                break;
            }
            let pair = ctx.member_get(&n, "value")?;
            let key = syntax::escape(&field(ctx, &pair, "0")?);
            let v = ctx.member_get(&pair, "1")?;
            let nums = invoke(ctx, &v, "join", &[Value::str(" ")])?;
            s.push_str(&format!("{key}: {}; ", ctx.coerce_string(&nums)?));
        }
        s.push_str("} ");
    }
    s.push('}');
    Ok(s)
}
