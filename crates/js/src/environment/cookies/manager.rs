//! Registration-scoped cookie change subscriptions.
use super::*;
type Key = (Option<String>, String);
fn key(ctx: &mut Ctx, scope: &str, entry: &Value) -> Js<Key> {
    let o = dictionary(ctx, entry)?;
    let name = option(ctx, &o, "name")?;
    let value = ctx.member_get(&o, "url")?;
    let url = if matches!(value, Null | Undefined) {
        scope.into()
    } else {
        resolve(ctx, &value, &Value::str(scope))
            .map(|s| s.to_string())
            .unwrap_or_else(|_| scope.into())
    };
    Ok((name, url))
}
fn encode(ctx: &mut Ctx, keys: Vec<Key>) -> Js {
    let mut out = vec![];
    for (name, url) in keys {
        let item = object(ctx, &[("url", Value::str(url))])?;
        if let Some(name) = name {
            ctx.member_set(&item, "name", Value::str(name))?;
        }
        out.push(item);
    }
    Ok(ctx.make_array(out))
}
fn update(ctx: &mut Ctx, store: Value, op: &'static str, args: &[Value]) -> Js {
    let result = (|| {
        brand(ctx, &store, "CookieStoreManager")?;
        let scope = field(ctx, &store, "__scope")?;
        let entries = ctx.member_get(&store, "__subs")?;
        let mut keys = items(ctx, &entries)?
            .iter()
            .map(|v| key(ctx, &scope, v))
            .collect::<Js<Vec<_>>>()?;
        if op == "getSubscriptions" {
            return encode(ctx, keys);
        }
        let input = arg(args, 0);
        if !ctx.is_array_value(input)? {
            return Err(invalid(ctx, "Subscriptions must be a sequence."));
        }
        // Validate the entire batch before changing the registration.
        for item in items(ctx, input)? {
            let k = key(ctx, &scope, &item)?;
            if op == "unsubscribe" {
                keys.retain(|old| old != &k)
            } else if !k.1.starts_with(scope.as_ref()) {
                return Err(invalid(ctx, "Subscription URL outside registration scope."));
            } else if !keys.contains(&k) {
                keys.push(k)
            }
        }
        let entries = encode(ctx, keys)?;
        hidden(ctx, &store, "__subs", entries)?;
        Ok(Undefined)
    })();
    promise(ctx, result)
}
pub(super) fn install(ctx: &mut Ctx, api: &wrappers::Interfaces) -> Js<()> {
    api.install(ctx, "CookieStoreManager", None, true)?;
    let ctor = global(ctx, "CookieStoreManager")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &proto,
        &[
            ("subscribe", 1),
            ("unsubscribe", 1),
            ("getSubscriptions", 0),
        ],
        update,
    )?;
    let reg = global(ctx, "ServiceWorkerRegistration")?;
    let proto = ctx.member_get(&reg, "prototype")?;
    let get = ctx.new_native_fn(
        "get cookies",
        0,
        Rc::new(|ctx, reg, _| {
            brand(ctx, &reg, "ServiceWorkerRegistration")?;
            let current = ctx.member_get(&reg, "__cookies")?;
            if current.as_obj().is_some() {
                return Ok(current);
            }
            let store = instance(ctx, "CookieStoreManager")?;
            let scope = ctx.member_get(&reg, "scope")?;
            hidden(ctx, &store, "__scope", scope)?;
            let empty = ctx.make_array(vec![]);
            hidden(ctx, &store, "__subs", empty)?;
            hidden(ctx, &reg, "__cookies", store.clone())?;
            Ok(store)
        }),
    );
    ctx.define_accessor_value(&proto, "cookies", Some(get), None, true);
    Ok(())
}
