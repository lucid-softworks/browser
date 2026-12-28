//! ClipboardItem stores promised representations without accessing the OS clipboard.
use super::*;
const ITEMS: &str = "clipboard.items";

fn mime(input: &str) -> Option<String> {
    let (prefix, mime) = input
        .strip_prefix("web ")
        .map_or(("", input), |s| ("web ", s));
    let (essence, params) = mime.split_at(mime.find(';').unwrap_or(mime.len()));
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    };
    let (main, sub) = essence.trim().split_once('/')?;
    (token(main) && token(sub))
        .then(|| format!("{prefix}{}{params}", essence.trim().to_ascii_lowercase()))
}

fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let data = arg(args, 0);
    if data.as_obj().is_none() {
        return Err(ctx.make_error(
            "TypeError",
            "Expected a record of clipboard representations",
        ));
    }
    let entries = ctx.new_object_with_proto(&Null);
    let mut types = Vec::new();
    for key in keys(ctx, data)? {
        let name =
            mime(&key).ok_or_else(|| ctx.make_error("TypeError", "Invalid clipboard MIME type"))?;
        if !matches!(ctx.member_get(&entries, &name)?, Undefined) {
            return Err(ctx.make_error("TypeError", "Duplicate clipboard representation"));
        }
        let value = ctx.member_get(data, &key)?;
        let pending = promise(ctx, Ok(value))?;
        ctx.member_set(&entries, &name, pending)?;
        types.push(Value::str(name));
    }
    if types.is_empty() {
        return Err(ctx.make_error(
            "TypeError",
            "Expected at least one clipboard representation",
        ));
    }
    let types = ctx.make_array(types);
    let object = global(ctx, "Object")?;
    let types = invoke(ctx, &object, "freeze", &[types])?;
    readonly(ctx, obj, "types", types)?;
    let map = collections::root(ctx, ITEMS);
    invoke(ctx, &map, "set", &[obj.clone(), entries])
}

fn get_type(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let map = collections::root(ctx, ITEMS);
    let entries = invoke(ctx, &map, "get", std::slice::from_ref(obj))?;
    if matches!(entries, Undefined) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    let name = mime(&ctx.coerce_string(arg(args, 0))?)
        .ok_or_else(|| ctx.make_error("TypeError", "Invalid clipboard MIME type"))?;
    let pending = ctx.member_get(&entries, &name)?;
    if matches!(pending, Undefined) {
        return Err(exception(
            ctx,
            "NotFoundError",
            "No such clipboard representation",
        ));
    }
    let convert = ctx.new_native_fn(
        "toBlob",
        1,
        Rc::new(move |ctx, _, args| {
            let value = arg(args, 0);
            if value.as_obj().is_some() && flag(ctx, value, "__blobBytes")? {
                return Ok(value.clone());
            }
            let text = ctx.coerce_string(value)?;
            blob::make(
                ctx,
                primitives::decode_lumen_string(&text).as_bytes(),
                Value::str(&name),
            )
        }),
    );
    invoke(ctx, &pending, "then", &[convert])
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    if !flag(ctx, &g, "isSecureContext")? {
        return Ok(());
    }
    let weak = global(ctx, "WeakMap")?;
    let items = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, ITEMS, items);
    let ctor = constructor(ctx, "ClipboardItem", 1, init)?;
    let supports = ctx.new_native_fn(
        "supports",
        1,
        Rc::new(|ctx, _, args| {
            if args.is_empty() {
                return Err(ctx.make_error("TypeError", "Expected a MIME type"));
            }
            let s = ctx.coerce_string(arg(args, 0))?;
            Ok(Bool(
                matches!(
                    &*s,
                    "text/plain" | "text/html" | "image/png" | "text/uri-list" | "image/svg+xml"
                ) || s.starts_with("web ") && !s.contains(';') && mime(&s).is_some(),
            ))
        }),
    );
    hidden(ctx, &ctor, "supports", supports)?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    let get = ctx.new_native_fn(
        "getType",
        1,
        Rc::new(|ctx, obj, args| match get_type(ctx, &obj, args) {
            Ok(result) => Ok(result),
            Err(error) => promise(ctx, Err(error)),
        }),
    );
    hidden(ctx, &proto, "getType", get)?;
    hidden(ctx, &g, "ClipboardItem", ctor)
}
