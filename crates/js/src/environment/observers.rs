//! Only active observers need a strong JS root. Keep node IDs and filters
//! in Rust and release the callback root on disconnect or last unobserve.
use super::*;
use collections::root;
use creation::document::wrap;
use dom::NodeId;
use std::collections::BTreeMap;
mod geometry;
mod mutation;

#[derive(Default)]
struct Registry {
    next: Cell<usize>,
    pending: Cell<bool>,
    mutations: RefCell<indexmap::IndexMap<usize, Vec<mutation::Target>>>,
    geometry: RefCell<BTreeMap<usize, geometry::Observation>>,
}
fn registry(ctx: &Ctx) -> Rc<Registry> {
    ctx.realm_resource_for_host(&ctx.global_this()).unwrap()
}
fn retain(ctx: &mut Ctx, id: usize, obj: Value) -> Js<()> {
    let all = root(ctx, "observers.active");
    if matches!(obj, Undefined) {
        collections::reflect(ctx, "deleteProperty", &[all, Value::str(id.to_string())])?;
        Ok(())
    } else {
        ctx.member_set(&all, &id.to_string(), obj)
    }
}
fn observer(ctx: &mut Ctx, id: usize) -> Js {
    ctx.member_get(&root(ctx, "observers.active"), &id.to_string())
}
fn target(ctx: &mut Ctx, args: &[Value]) -> Js<Option<NodeId>> {
    let obj = arg(args, 0);
    if !obj.boolean_value(ctx) {
        return Ok(None);
    }
    let v = ctx.member_get(obj, "__node")?;
    Ok(wrappers::node_id(ctx, &v))
}
fn dispatch(ctx: &mut Ctx, name: &str, obj: Value, list: Value) {
    if let Err(e) = invoke(ctx, &obj, "callback", &[list, obj.clone()]) {
        let msg = ctx
            .member_get(&e, "message")
            .ok()
            .filter(|v| v.boolean_value(ctx))
            .unwrap_or(e);
        let err = Value::str(format!("{name}: {}", msg.to_rust_string_lossy(ctx)));
        timers::report(ctx, &err);
    }
}
fn fonts(ctx: &mut Ctx) -> Js<()> {
    let doc = global(ctx, "document")?;
    let fonts = object(
        ctx,
        &[
            ("status", Value::str("loaded")),
            ("size", Num(0.)),
            ("onloading", Null),
            ("onloadingdone", Null),
            ("onloadingerror", Null),
        ],
    )?;
    let ready = promise(ctx, Ok(fonts.clone()))?;
    ctx.member_set(&fonts, "ready", ready)?;
    noop(
        ctx,
        &fonts,
        "add clear forEach addEventListener removeEventListener",
    )?;
    methods(
        ctx,
        &fonts,
        &[
            ("load", 0),
            ("check", 0),
            ("delete", 0),
            ("has", 0),
            ("dispatchEvent", 0),
        ],
        |ctx, _, op, _| {
            if op == "load" {
                let list = ctx.make_array(vec![]);
                promise(ctx, Ok(list))
            } else {
                Ok(Bool(op == "check"))
            }
        },
    )?;
    hidden(ctx, &doc, "fonts", fonts)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    ctx.set_realm_resource_for_host(&g, Rc::new(Registry::default()));
    let all = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "observers.active", all);
    for (name, arity) in [
        ("MutationObserver", 1),
        ("IntersectionObserver", 2),
        ("ResizeObserver", 1),
    ] {
        let ctor = constructor(ctx, name, arity, move |ctx, obj, args| {
            let reg = registry(ctx);
            let id = reg.next.get() + 1;
            reg.next.set(id);
            hidden(ctx, obj, "_oid", Num(id as f64))?;
            let cb = arg(args, 0);
            let cb = if cb.is_callable() {
                cb.clone()
            } else {
                root(ctx, "window.noop")
            };
            ctx.member_set(obj, "callback", cb)?;
            match name {
                "MutationObserver" => mutation::init(ctx, obj)?,
                "IntersectionObserver" => geometry::init(ctx, obj, arg(args, 1))?,
                _ => {}
            }
            Ok(Undefined)
        })?;
        hidden(ctx, &g, name, ctor.clone())?;
        let p = ctx.member_get(&ctor, "prototype")?;
        for op in ["observe", "disconnect", "takeRecords", "unobserve"] {
            if name == "MutationObserver" && op == "unobserve"
                || name == "ResizeObserver" && op == "takeRecords"
            {
                continue;
            }
            let n = match op {
                "observe" if name == "MutationObserver" => 2,
                "observe" | "unobserve" => 1,
                _ => 0,
            };
            let f = ctx.new_native_fn(
                op,
                n,
                Rc::new(move |ctx, obj, args| {
                    let id = number(ctx, &obj, "_oid")? as usize;
                    if id == 0 {
                        return Err(ctx.make_error("TypeError", "Illegal invocation"));
                    }
                    if name == "MutationObserver" {
                        mutation::operation(ctx, obj, id, op, args)
                    } else {
                        geometry::operation(ctx, obj, id, name == "IntersectionObserver", op, args)
                    }
                }),
            );
            hidden(ctx, &p, op, f)?;
        }
    }
    fonts(ctx)?;
    mutation::install(ctx, &g)?;
    geometry::install(ctx, &g)
}
