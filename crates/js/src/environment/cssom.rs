//! CSSOM declarations, namespace utilities and stylesheet interfaces.
use super::*;
mod block;
pub(crate) mod calc;
mod declaration;
mod normalize;
mod selector;
mod shorthand;
mod syntax;
mod tables;
mod validation;

fn string(ctx: &mut Ctx, v: &Value) -> Js<Rc<str>> {
    if matches!(v, Null | Undefined) {
        Ok("".into())
    } else {
        ctx.coerce_string(v)
    }
}
fn supports(ctx: &mut Ctx, args: &[Value]) -> Js<bool> {
    let input = ctx.coerce_string(arg(args, 0))?;
    let check = |name: &str, v: &str| {
        let name = syntax::property(name);
        validation::known(&name) && validation::valid(&name, v)
    };
    if !matches!(arg(args, 1), Undefined) {
        return Ok(check(&input, &ctx.coerce_string(arg(args, 1))?));
    }
    let s = input.trim();
    if ["selector", "font-tech", "font-format"]
        .iter()
        .any(|f| syntax::function(s, f))
    {
        return Ok(true);
    }
    Ok(syntax::find(s, ':').is_some_and(|i| check(s[..i].trim(), s[i + 1..].trim())))
}
fn namespace(ctx: &mut Ctx, _: Value, op: &'static str, args: &[Value]) -> Js {
    match op {
        "supports" => Ok(Bool(supports(ctx, args).unwrap_or(false))),
        "escape" => {
            let v = args
                .first()
                .ok_or_else(|| ctx.make_error("TypeError", "CSS.escape requires one argument"))?;
            Ok(Value::str(syntax::escape(&ctx.coerce_string(v)?)))
        }
        "px" => {
            let n = ctx.coerce_number(arg(args, 0))?;
            let n = if n.is_nan() { 0. } else { n };
            let obj = object(ctx, &[("value", Num(n)), ("unit", Value::str("px"))])?;
            let f = ctx.new_native_fn(
                "toString",
                0,
                Rc::new(move |_, _, _| Ok(Value::str(format!("{n}px")))),
            );
            hidden(ctx, &obj, "toString", f)?;
            Ok(obj)
        }
        _ => Ok(Undefined),
    }
}
fn tag(ctx: &mut Ctx, obj: &Value, name: &str) -> Js<()> {
    let sym = global(ctx, "Symbol")?;
    let key = ctx.member_get(&sym, "toStringTag")?;
    let desc = object(
        ctx,
        &[("value", Value::str(name)), ("configurable", Bool(true))],
    )?;
    collections::reflect(ctx, "defineProperty", &[obj.clone(), key, desc])?;
    Ok(())
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    declaration::install(ctx)?;
    let g = ctx.global_this();
    let css = Value::Obj(ctx.new_object());
    tag(ctx, &css, "CSS")?;
    methods(
        ctx,
        &css,
        &[
            ("escape", 1),
            ("supports", 2),
            ("px", 1),
            ("registerProperty", 1),
        ],
        namespace,
    )?;
    hidden(ctx, &g, "CSS", css)?;
    methods(
        ctx,
        &g,
        &[("__ruleStyle", 4), ("__normalizeSelector", 2)],
        |ctx, _, op, args| {
            if op == "__normalizeSelector" {
                let s = string(ctx, arg(args, 0))?;
                let sheet = arg(args, 1);
                let mut ns = selector::Namespaces::default();
                if sheet.as_obj().is_some() {
                    let structs = ctx.member_get(sheet, "__structs")?;
                    if structs.as_obj().is_some() {
                        for st in items(ctx, &structs)? {
                            if field(ctx, &st, "kind")?.as_ref() == "@namespace" {
                                let pre = field(ctx, &st, "prelude")?;
                                let (prefix, uri) = selector::namespace(&pre);
                                if prefix.is_empty() {
                                    ns.default = Some(uri.into());
                                } else {
                                    ns.prefixes.insert(prefix.into(), uri.into());
                                }
                            }
                        }
                    }
                }
                return Ok(ns.normalize(&s).map_or(Null, Value::str));
            }
            if args.len() < 4 {
                return Err(ctx.make_error("TypeError", "Expected a rule and sheet"));
            }
            let kind = match ctx.coerce_string(arg(args, 2))?.as_ref() {
                "page" => block::Kind::Page,
                "keyframe" => block::Kind::Keyframe,
                "descriptor" => block::Kind::Descriptor,
                _ => block::Kind::Style,
            };
            declaration::make(
                ctx,
                kind,
                &[
                    ("__styleRule", args[0].clone()),
                    ("__sheet", args[1].clone()),
                    ("__onChange", args[3].clone()),
                ],
            )
        },
    )?;
    Ok(())
}
