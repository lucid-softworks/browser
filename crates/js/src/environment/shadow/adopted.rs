//! Validate changes before exposing them, and keep the reverse links from
//! sheets to their adopters so CSSRule edits refresh all affected roots.
use super::*;
fn validate(ctx: &mut Ctx, v: &Value) -> Js<()> {
    let ctor = global(ctx, "CSSStyleSheet")?;
    let doc = global(ctx, "document")?;
    if v.as_obj().is_none()
        || !ctx.instance_of_value(v, &ctor)?
        || !flag(ctx, v, "__constructed")? && ctx.member_get(v, "__ownerNode")?.as_obj().is_none()
    {
        return Err(exception(
            ctx,
            "NotAllowedError",
            "Can't adopt a non-constructed or foreign CSSStyleSheet.",
        ));
    }
    let owner = ctx.member_get(v, "__constructorDocument")?;
    if owner.as_obj().is_some() && !ctx.values_strict_equal(&owner, &doc) {
        return Err(exception(
            ctx,
            "NotAllowedError",
            "Sheet constructor document does not match.",
        ));
    }
    Ok(())
}
fn refresh(ctx: &mut Ctx, host: &Value) -> Js {
    let mut mirror = ctx.member_get(host, "__adoptMirror")?;
    if mirror.as_obj().is_none() {
        let doc = global(ctx, "document")?;
        mirror = invoke(ctx, &doc, "createElement", &[Value::str("style")])?;
        invoke(
            ctx,
            &mirror,
            "setAttribute",
            &[Value::str("data-adopted-stylesheets"), Value::str("")],
        )?;
        let raw = ctx.member_get(host, "__node")?;
        if let Some(root) = wrappers::node_id(ctx, &raw) {
            let raw = ctx.member_get(&mirror, "__node")?;
            let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
            let state = host_state(ctx);
            let mut doc = state.doc.borrow_mut();
            if doc.get(root).is_shadow_root {
                std::sync::Arc::make_mut(&mut doc.adopted_sheet_roots).insert(id, root);
            }
        }
        hidden(ctx, host, "__adoptMirror", mirror.clone())?;
        for key in ["head", "documentElement", "body"] {
            let parent = ctx.member_get(&doc, key)?;
            if parent.as_obj().is_some() {
                invoke(ctx, &parent, "appendChild", std::slice::from_ref(&mirror))?;
                break;
            }
        }
    }
    let sel = ctx.member_get(host, "__hostSel")?;
    let mut css = Vec::new();
    let mut base = Null;
    let backing = ctx.member_get(host, "__adoptBacking")?;
    for sheet in items(ctx, &backing)? {
        if flag(ctx, &sheet, "disabled")? {
            continue;
        }
        // Serialize a shared sheet once per edit. The host selector is
        // root-specific, so apply scoping only after reading the cached text.
        let text = if let cached @ Value::Str(_) = ctx.member_get(&sheet, "__adoptedText")? {
            ctx.coerce_string(&cached)?
        } else {
            let text = field(ctx, &sheet, "cssText")?;
            hidden(ctx, &sheet, "__adoptedText", Value::str(text.as_ref()))?;
            text
        };
        css.push(if let Value::Str(s) = &sel {
            scoped(&text, s)
        } else {
            text.to_string()
        });
        if !base.boolean_value(ctx) {
            base = ctx.member_get(&sheet, "__baseURL")?
        }
    }
    ctx.member_set(&mirror, "textContent", Value::str(css.join("\n")))?;
    let key = Value::str("data-base-url");
    if base.boolean_value(ctx) {
        invoke(ctx, &mirror, "setAttribute", &[key, base])?;
    } else {
        invoke(ctx, &mirror, "removeAttribute", &[key])?;
    }
    Ok(Undefined)
}
fn rebuild(ctx: &mut Ctx, host: &Value, arr: &Value) -> Js<()> {
    let current = ctx.member_get(host, "__adoptTarget")?;
    if !ctx.values_strict_equal(arr, &current) {
        return Ok(());
    }
    let old = ctx.member_get(host, "__adoptBacking")?;
    let next: Vec<_> = items(ctx, arr)?
        .into_iter()
        .filter(|v| v.as_obj().is_some())
        .collect();
    let backing = ctx.make_array(next.clone());
    hidden(ctx, host, "__adoptBacking", backing)?;
    for sheet in &next {
        let mut hosts = ctx.member_get(sheet, "__adoptHosts")?;
        if hosts.as_obj().is_none() {
            hosts = ctx.make_array(vec![]);
            hidden(ctx, sheet, "__adoptHosts", hosts.clone())?;
        }
        let args = std::slice::from_ref(host);
        if !invoke(ctx, &hosts, "includes", args)?.boolean_value(ctx) {
            invoke(ctx, &hosts, "push", args)?;
        }
    }
    if old.as_obj().is_some() {
        for sheet in items(ctx, &old)? {
            if next.iter().any(|v| ctx.values_strict_equal(v, &sheet)) {
                continue;
            }
            let hosts = ctx.member_get(&sheet, "__adoptHosts")?;
            let i = invoke(ctx, &hosts, "indexOf", std::slice::from_ref(host))?;
            if i.as_num_opt().is_some_and(|n| n >= 0.) {
                invoke(ctx, &hosts, "splice", &[i, Num(1.)])?;
            }
        }
    }
    refresh(ctx, host)?;
    Ok(())
}
fn replace(ctx: &mut Ctx, host: &Value, values: Vec<Value>) -> Js<()> {
    for v in &values {
        validate(ctx, v)?;
    }
    let arr = ctx.make_array(values);
    let handler = Value::Obj(ctx.new_object());
    for op in ["set", "deleteProperty"] {
        let trap=ctx.new_native_fn(op,3,Rc::new(move|ctx,host,args|{
            let indexed=matches!(&args[1],Value::Str(k) if !k.is_empty()&&k.bytes().all(|b|b.is_ascii_digit()));
            if indexed&&op=="set"{validate(ctx,&args[2])?}
            let result=collections::reflect(ctx,op,&args[..if op=="set"{3}else{2}])?;
            if indexed||matches!(&args[1],Value::Str(k) if &**k=="length"){rebuild(ctx,&host,&args[0])?;}
            Ok(result)
        }));
        let trap = bind(ctx, trap, std::slice::from_ref(host))?;
        hidden(ctx, &handler, op, trap)?;
    }
    let ctor = global(ctx, "Proxy")?;
    let proxy = ctx.construct_value(ctor, &[arr.clone(), handler])?;
    for op in [
        "push",
        "unshift",
        "splice",
        "fill",
        "copyWithin",
        "pop",
        "shift",
        "reverse",
        "sort",
    ] {
        let method = ctx.member_get(&arr, op)?;
        let wrapper = ctx.new_native_fn(
            op,
            1,
            Rc::new(move |ctx, host, args| {
                let [array, method, proxy, rest @ ..] = args else {
                    return Err(Undefined);
                };
                match op {
                    "push" | "unshift" | "splice" => {
                        for v in rest.iter().skip(if op == "splice" { 2 } else { 0 }) {
                            validate(ctx, v)?;
                        }
                    }
                    "fill" => validate(ctx, arg(rest, 0))?,
                    _ => {}
                }
                let result = ctx.invoke(method.clone(), array.clone(), rest)?;
                rebuild(ctx, &host, array)?;
                Ok(if ctx.values_strict_equal(&result, array) {
                    proxy.clone()
                } else {
                    result
                })
            }),
        );
        let wrapper = bind(
            ctx,
            wrapper,
            &[host.clone(), arr.clone(), method, proxy.clone()],
        )?;
        hidden(ctx, &arr, op, wrapper)?;
    }
    hidden(ctx, host, "__adoptTarget", arr)?;
    hidden(ctx, host, "__adoptLive", proxy)
}
pub(super) fn accessors(ctx: &mut Ctx, host: &Value) {
    let get = ctx.new_native_fn(
        "get adoptedStyleSheets",
        0,
        Rc::new(|ctx, obj, _| {
            let list = ctx.member_get(&obj, "__adoptLive")?;
            if list.as_obj().is_none() {
                return Err(ctx.make_error("TypeError", "Illegal invocation"));
            }
            Ok(list)
        }),
    );
    let set = ctx.new_native_fn(
        "set adoptedStyleSheets",
        1,
        Rc::new(|ctx, obj, args| {
            let input = arg(args, 0);
            if input.as_obj().is_none() || !flag(ctx, &obj, "__adoptLive")? {
                return Err(ctx.make_error("TypeError", "adoptedStyleSheets requires a sequence"));
            }
            let values = items(ctx, input)?;
            replace(ctx, &obj, values)?;
            let target = ctx.member_get(&obj, "__adoptTarget")?;
            rebuild(ctx, &obj, &target)?;
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(host, "adoptedStyleSheets", Some(get), Some(set), true);
}
pub(super) fn install(ctx: &mut Ctx, host: &Value) -> Js<()> {
    let f = ctx.new_native_fn(
        "__refreshAdopted",
        0,
        Rc::new(|ctx, obj, _| refresh(ctx, &obj)),
    );
    hidden(ctx, host, "__refreshAdopted", f)?;
    replace(ctx, host, vec![])?;
    accessors(ctx, host);
    Ok(())
}
