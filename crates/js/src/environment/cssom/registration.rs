//! The registration set belongs to one global, never the whole process.
use super::*;
use std::collections::HashSet;
#[derive(Default)]
struct Registered(RefCell<HashSet<String>>);

pub(super) fn register(ctx: &mut Ctx, options: &Value) -> Js {
    if options.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a property definition"));
    }
    let inherits = ctx.member_get(options, "inherits")?.boolean_value(ctx);
    let initial = match ctx.member_get(options, "initialValue")? {
        Undefined => None,
        value => Some(ctx.coerce_string(&value)?),
    };
    let name = ctx.member_get(options, "name")?;
    if matches!(name, Undefined) {
        return Err(ctx.make_error("TypeError", "A property name is required"));
    }
    let name = ctx.coerce_string(&name)?;
    let syntax = match ctx.member_get(options, "syntax")? {
        Undefined => Rc::from("*"),
        value => ctx.coerce_string(&value)?,
    };
    if !name.starts_with("--") || name.len() == 2 {
        return Err(exception(
            ctx,
            "SyntaxError",
            "Invalid custom property name",
        ));
    }
    let global = ctx.global_this();
    let registry = ctx
        .realm_resource_for_host::<Registered>(&global)
        .unwrap_or_else(|| {
            let set = Rc::new(Registered::default());
            ctx.set_realm_resource_for_host(&global, set.clone());
            set
        });
    if registry.0.borrow().contains(name.as_ref()) {
        return Err(exception(
            ctx,
            "InvalidModificationError",
            "Property already registered",
        ));
    }
    if !style::registration::valid(&syntax, initial.as_deref()) {
        return Err(exception(
            ctx,
            "SyntaxError",
            "Invalid syntax or initial value",
        ));
    }
    registry.0.borrow_mut().insert(name.to_string());
    if let Some(state) = crate::embedding::host_state_opt(ctx) {
        std::sync::Arc::make_mut(&mut state.doc.borrow_mut().registered_properties).push(
            css::PropertyRule {
                name: name.to_string(),
                syntax: syntax.to_string(),
                inherits,
                initial_value: initial.map(|v| v.to_string()),
            },
        );
    }
    Ok(Undefined)
}
