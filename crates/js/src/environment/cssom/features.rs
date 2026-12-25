//! CSSFontFeatureValuesRule maps retain insertion order and notify their sheet.
use super::*;
const BLOCKS: [(&str, &str); 6] = [
    ("stylistic", "stylistic"),
    ("styleset", "styleset"),
    ("characterVariant", "character-variant"),
    ("swash", "swash"),
    ("ornaments", "ornaments"),
    ("annotation", "annotation"),
];
fn op(ctx: &mut Ctx, map: Value, op: &'static str, args: &[Value]) -> Js {
    let store = ctx.member_get(&map, "__store")?;
    let k = arg(args, 0);
    match op {
        "entries" => return invoke(ctx, &store, "entries", &[]),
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
    for (name, block) in BLOCKS {
        let store = ctx.construct_value(ctor.clone(), &[])?;
        for r in &blocks {
            if r.kind.strip_prefix('@') != Some(block) {
                continue;
            }
            for decl in syntax::split(r.body, |c| c == ';') {
                let Some((key, value)) = decl.split_once(':') else {
                    continue;
                };
                let nums = ctx.make_array(
                    value
                        .split_whitespace()
                        .map(|s| Num(s.parse().unwrap_or(f64::NAN)))
                        .collect(),
                );
                invoke(ctx, &store, "set", &[Value::str(key.trim()), nums])?;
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
    let mut s = format!("@font-feature-values {family} {{\n");
    for (name, block) in BLOCKS {
        let m = ctx.member_get(rule, name)?;
        if number(ctx, &m, "size")? == 0. {
            continue;
        }
        s.push_str(&format!("  @{block} {{\n"));
        let it = invoke(ctx, &m, "entries", &[])?;
        loop {
            let n = invoke(ctx, &it, "next", &[])?;
            if flag(ctx, &n, "done")? {
                break;
            }
            let pair = ctx.member_get(&n, "value")?;
            let key = field(ctx, &pair, "0")?;
            let v = ctx.member_get(&pair, "1")?;
            let nums = invoke(ctx, &v, "join", &[Value::str(" ")])?;
            s.push_str(&format!("    {key}: {};\n", ctx.coerce_string(&nums)?));
        }
        s.push_str("  }\n");
    }
    s.push('}');
    Ok(s)
}
