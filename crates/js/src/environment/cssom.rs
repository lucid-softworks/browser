//! CSSOM declarations, namespace utilities and stylesheet interfaces.
use super::*;
mod block;
pub(crate) use style::math as calc;
mod declaration;
mod features;
mod image_set;
mod list;
mod media;
mod normalize;
mod parse;
mod registration;
mod rule;
mod selector;
mod sheet;
mod shorthand;
pub(crate) mod style_map;
mod syntax;
mod tables;
mod typed;
mod validation;

fn string(ctx: &mut Ctx, v: &Value) -> Js<Rc<str>> {
    if matches!(v, Null | Undefined) {
        Ok("".into())
    } else {
        ctx.coerce_string(v)
    }
}
pub(crate) fn supports_declaration(name: &str, value: &str) -> bool {
    let name = syntax::property(name);
    validation::known(&name) && validation::valid(&name, value)
}
fn supports(ctx: &mut Ctx, args: &[Value]) -> Js<bool> {
    let input = ctx.coerce_string(arg(args, 0))?;
    let check = supports_declaration;
    if !matches!(arg(args, 1), Undefined) {
        return Ok(check(&input, &ctx.coerce_string(arg(args, 1))?));
    }
    let s = input.trim();
    if syntax::function(s, "selector")
        && (s.to_ascii_lowercase().contains("::view-transition")
            || s.to_ascii_lowercase().contains("::slotted"))
    {
        return Ok(s
            .split_once('(')
            .and_then(|(_, body)| body.strip_suffix(')'))
            .is_some_and(selector::Namespaces::supported));
    }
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
        "registerProperty" => registration::register(ctx, arg(args, 0)),
        "px" => {
            let ctor = global(ctx, "CSSUnitValue")?;
            ctx.construct_value(ctor, &[arg(args, 0).clone(), Value::str("px")])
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
    typed::install(ctx)?;
    style_map::install(ctx)?;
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
    rule::install(ctx)?;
    sheet::install(ctx)
}

fn index(ctx: &mut Ctx, v: &Value) -> Js<usize> {
    Ok(ctx.coerce_number(v)? as i64 as u32 as usize)
}
type Property = fn(&mut Ctx, Value, &'static str, Option<&Value>) -> Js;
fn properties(
    ctx: &mut Ctx,
    obj: &Value,
    read: &[&'static str],
    write: &[&str],
    property: Property,
) {
    for &key in read {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let _host = enter_host(ctx);
                property(ctx, obj, key, None)
            }),
        );
        let set = write.contains(&key).then(|| {
            ctx.new_native_fn(
                &format!("set {key}"),
                1,
                Rc::new(move |ctx, obj, args| {
                    let _host = enter_host(ctx);
                    property(ctx, obj, key, Some(arg(args, 0)))
                }),
            )
        });
        ctx.define_accessor_value(obj, key, Some(get), set, !matches!(key, "sheet" | "rules"));
    }
}
