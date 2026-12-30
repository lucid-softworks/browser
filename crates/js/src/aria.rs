//! ARIA nullable DOMString attributes are shared by HTML and SVG elements.
//! Element-reference ARIA properties have separate scope and caching rules.
use super::*;

pub(crate) const ATTRIBUTES: &[&str] = &[
    "role",
    "ariaAtomic",
    "ariaAutoComplete",
    "ariaBrailleLabel",
    "ariaBrailleRoleDescription",
    "ariaBusy",
    "ariaChecked",
    "ariaColCount",
    "ariaColIndex",
    "ariaColIndexText",
    "ariaColSpan",
    "ariaCurrent",
    "ariaDescription",
    "ariaDisabled",
    "ariaExpanded",
    "ariaHasPopup",
    "ariaHidden",
    "ariaInvalid",
    "ariaKeyShortcuts",
    "ariaLabel",
    "ariaLevel",
    "ariaLive",
    "ariaModal",
    "ariaMultiLine",
    "ariaMultiSelectable",
    "ariaOrientation",
    "ariaPlaceholder",
    "ariaPosInSet",
    "ariaPressed",
    "ariaReadOnly",
    "ariaRelevant",
    "ariaRequired",
    "ariaRoleDescription",
    "ariaRowCount",
    "ariaRowIndex",
    "ariaRowIndexText",
    "ariaRowSpan",
    "ariaSelected",
    "ariaSetSize",
    "ariaSort",
    "ariaValueMax",
    "ariaValueMin",
    "ariaValueNow",
    "ariaValueText",
];

pub(crate) fn receiver(ctx: &mut Ctx, obj: &Value) -> Result<dom::NodeId, Value> {
    let id = ctx.member_get(obj, "__node")?;
    wrappers::node_id(ctx, &id)
        .filter(|id| {
            matches!(
                host_state(ctx).doc.borrow().get(*id).data,
                dom::NodeData::Element(_)
            )
        })
        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))
}

pub(super) fn install(ctx: &Ctx, proto: &Value) {
    for &name in ATTRIBUTES {
        let attr = name.replacen("aria", "aria-", 1).to_ascii_lowercase();
        let key = attr.clone();
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let id = receiver(ctx, &obj)?;
                let state = host_state(ctx);
                let doc = state.doc.borrow();
                let dom::NodeData::Element(e) = &doc.get(id).data else {
                    return Ok(Value::Null);
                };
                Ok(e.attrs.get(&key).map_or(Value::Null, |v| js_str(ctx, v)))
            }),
        );
        let set = ctx.new_native_fn(
            &format!("set {name}"),
            1,
            Rc::new(move |ctx, obj, args| {
                receiver(ctx, &obj)?;
                // Use the original attribute operations to deliver custom-element
                // reactions without invoking author overrides on the instance.
                let key = Value::str(attr.as_str());
                match args.first() {
                    None | Some(Value::Undefined | Value::Null) => {
                        ctx.invoke(reflection::root(ctx, "reflection.remove"), obj, &[key])
                    }
                    Some(v) => {
                        let value = ctx.coerce_string(v)?;
                        ctx.invoke(
                            reflection::root(ctx, "reflection.set"),
                            obj,
                            &[key, Value::str(value)],
                        )
                    }
                }
            }),
        );
        ctx.define_accessor_value(proto, name, Some(get), Some(set), true);
    }
}
