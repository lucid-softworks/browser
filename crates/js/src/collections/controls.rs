//! Named access to form controls. Controls sharing an id or name are
//! returned together as a live RadioNodeList.
use super::*;
use dom::{NodeData, NodeId};
use environment::{elements::controls, input};

pub(super) fn is(ctx: &mut Ctx, bag: &Value, class: &str) -> Js<bool> {
    Ok(matches!(ctx.member_get(bag, "class")?, Value::Str(s) if &*s == class))
}

pub(super) fn check(ctx: &mut Ctx, bag: &Value, class: &str) -> Js<()> {
    if is(ctx, bag, class)? {
        Ok(())
    } else {
        Err(ctx.make_error("TypeError", "Illegal invocation"))
    }
}

fn members(ctx: &mut Ctx, list: &Value) -> Js<Vec<(Value, NodeId)>> {
    let mut members = Vec::new();
    for i in 0..len(ctx, list)? {
        let el = ctx.member_get(list, &i.to_string())?;
        let id = controls::node(ctx, &el)?;
        members.push((el, id));
    }
    Ok(members)
}

fn matching(ctx: &mut Ctx, bag: &Value, name: &str) -> Js<Vec<Value>> {
    let list = items(ctx, bag)?;
    let members = members(ctx, &list)?;
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    Ok(members
        .into_iter()
        .filter(|(_, id)| {
            matches!(&doc.get(*id).data, NodeData::Element(e)
                if ["id", "name"].into_iter().any(|key| e.attrs.get(key).is_some_and(|v| v == name)))
        })
        .map(|(el, _)| el)
        .collect())
}

/// <https://html.spec.whatwg.org/multipage/#dom-htmlformcontrolscollection-nameditem>
pub(super) fn named(ctx: &mut Ctx, bag: &Value, name: &str) -> Js {
    if name.is_empty() {
        return Ok(Null);
    }
    match matching(ctx, bag, name)?.as_slice() {
        [] => Ok(Null),
        [el] => Ok(el.clone()),
        _ => {
            let name = name.to_owned();
            let resolver = ctx.new_native_fn(
                "resolveNamedControls",
                0,
                Rc::new(move |ctx, bag, _| {
                    let found = matching(ctx, &bag, &name)?;
                    Ok(ctx.make_array(found))
                }),
            );
            let resolver = environment::bind(ctx, resolver, std::slice::from_ref(bag))?;
            make(ctx, RADIO_NODES, false, &[resolver, Bool(true)])
        }
    }
}

/// The list's radio buttons in tree order, with their value attributes.
fn radios(ctx: &mut Ctx, list: &Value) -> Js<Vec<(Value, NodeId, Option<String>)>> {
    let target = ctx.proxy_target_value(list).unwrap_or_else(|| list.clone());
    let bag = collection_record(ctx, &target)?;
    check(ctx, &bag, RADIO_NODES)?;
    let list = items(ctx, &bag)?;
    let members = members(ctx, &list)?;
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    Ok(members
        .into_iter()
        .filter_map(|(el, id)| match &doc.get(id).data {
            NodeData::Element(e) if e.tag == "input" && input::kind(e) == "radio" => {
                Some((el, id, e.attrs.get("value").cloned()))
            }
            _ => None,
        })
        .collect())
}

/// <https://html.spec.whatwg.org/multipage/#dom-radionodelist-value>
pub(super) fn install(ctx: &mut Ctx) {
    let get = ctx.new_native_fn(
        "get value",
        0,
        Rc::new(|ctx, list, _| {
            let radios = radios(ctx, &list)?;
            let state = host_state(ctx);
            let checked = radios
                .into_iter()
                .find(|(_, id, _)| state.doc.borrow().input_checked(*id));
            Ok(js_str(
                ctx,
                &checked.map_or_else(String::new, |(_, _, value)| {
                    value.unwrap_or_else(|| "on".into())
                }),
            ))
        }),
    );
    let set = ctx.new_native_fn(
        "set value",
        1,
        Rc::new(|ctx, list, args| {
            let text = ctx.coerce_string(args.first().unwrap_or(&Undefined))?;
            let text = primitives::decode_lumen_string(&text);
            // A missing value attribute stands for "on".
            let found = radios(ctx, &list)?
                .into_iter()
                .find(|(_, _, value)| value.as_deref().unwrap_or("on") == text);
            if let Some((el, id, _)) = found {
                controls::set_checked(ctx, &el, id, true)?;
            }
            Ok(Undefined)
        }),
    );
    let proto = root(ctx, RADIO_NODES);
    ctx.define_accessor_value(&proto, "value", Some(get), Some(set), true);
}
