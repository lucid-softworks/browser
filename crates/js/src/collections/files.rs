//! File inputs keep one FileList until their selection or input type changes.
use super::*;

fn input(ctx: &mut Ctx, obj: &Value) -> Js<Option<dom::NodeId>> {
    let raw = ctx.member_get(obj, "__node")?;
    if let Some(id) = wrappers::node_id(ctx, &raw) {
        if let dom::NodeData::Element(e) = &host_state(ctx).doc.borrow().get(id).data {
            if e.tag == "input" {
                return Ok(e
                    .attrs
                    .get("type")
                    .is_some_and(|s| s.eq_ignore_ascii_case("file"))
                    .then_some(id));
            }
        }
    }
    Err(ctx.make_error("TypeError", "Illegal invocation"))
}

pub(super) fn check(ctx: &mut Ctx, bag: &Value) -> Js<()> {
    if !matches!(ctx.member_get(bag, "files")?, Bool(true)) {
        return Err(ctx.make_error("TypeError", "Expected a FileList"));
    }
    Ok(())
}

pub(crate) fn store(ctx: &mut Ctx, id: dom::NodeId, list: &Value) {
    host_state(ctx)
        .file_lists
        .borrow_mut()
        .insert(id, list.clone());
}

/// Read the backed selection without invoking the input's visible files property.
pub(crate) fn selected_items(ctx: &mut Ctx, obj: &Value) -> Js<Option<Value>> {
    let Some(id) = input(ctx, obj)? else {
        return Ok(None);
    };
    let list = host_state(ctx).file_lists.borrow().get(&id).cloned();
    let Some(list) = list else {
        return Ok(None);
    };
    list_items(ctx, list).map(Some)
}

fn list_items(ctx: &mut Ctx, list: Value) -> Js {
    let target = ctx.proxy_target_value(&list).unwrap_or(list);
    let bag = record(ctx, "collections.map", &target)?;
    ctx.member_get(&bag, "items")
}

pub(crate) fn remember_name(ctx: &mut Ctx, file: &Value, name: &Value) -> Js<()> {
    remember(ctx, "collections.fileNames", file, name)?;
    Ok(())
}

/// Derive the fake path from the live selection, including shared DataTransfer
/// lists. Neither the input's files property nor File.name is trusted.
pub(crate) fn value(ctx: &mut Ctx, list: Value) -> Js {
    let files = list_items(ctx, list)?;
    if len(ctx, &files)? == 0 {
        return Ok(Value::str(""));
    }
    let first = ctx.member_get(&files, "0")?;
    let Value::Str(name) = record(ctx, "collections.fileNames", &first)? else {
        return Ok(Value::str(""));
    };
    Ok(Value::str(format!("C:\\fakepath\\{name}")))
}

fn get(ctx: &mut Ctx, obj: Value, _: &[Value]) -> Js {
    let Some(id) = input(ctx, &obj)? else {
        return Ok(Null);
    };
    if let Some(list) = host_state(ctx).file_lists.borrow().get(&id).cloned() {
        return Ok(list);
    }
    let empty = ctx.make_array(vec![]);
    let list = file_list(ctx, empty)?;
    store(ctx, id, &list);
    Ok(list)
}

pub(crate) fn file_list(ctx: &mut Ctx, files: Value) -> Js {
    let bag = ctx.new_object_with_proto(&Null);
    ctx.member_set(&bag, "files", Bool(true))?;
    ctx.member_set(&bag, "items", files)?;
    proxy(ctx, "FileList", bag)
}

fn set(ctx: &mut Ctx, obj: Value, args: &[Value]) -> Js {
    let id = input(ctx, &obj)?;
    if let Some(list) = args.first().filter(|v| !matches!(v, Null | Undefined)) {
        let target = ctx.proxy_target_value(list).unwrap_or_else(|| list.clone());
        let bag = record(ctx, "collections.map", &target)?;
        check(ctx, &bag)?;
        if let Some(id) = id {
            store(ctx, id, list);
        }
    }
    Ok(Undefined)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let global = ctx.global_this();
    let weak = ctx.member_get(&global, "WeakMap")?;
    let names = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&global, "collections.fileNames", names);
    let ctor = ctx.member_get(&global, "HTMLInputElement")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    let get = ctx.new_native_fn("get files", 0, Rc::new(get));
    let set = ctx.new_native_fn("set files", 1, Rc::new(set));
    ctx.define_accessor_value(&proto, "files", Some(get), Some(set), true);
    Ok(())
}
