//! Structured cloning. Allocate each destination once and use a work stack
//! for its children so cycles and deeply nested payloads need no recursion.
use super::*;
use collections::root;

enum Task {
    Property(Value, Value, String),
    Entry(Value, Value, Option<Value>),
}
#[derive(Default)]
struct Graph {
    messaging: bool,
    // Hold the source as well: a getter may return a temporary object whose
    // address could otherwise be recycled while cloning the next property.
    seen: HashMap<usize, (Value, Value)>,
    todo: Vec<Task>,
}
fn error(ctx: &mut Ctx, msg: &str) -> Value {
    exception(ctx, "DataCloneError", msg)
}
fn make(ctx: &mut Ctx, name: &str, args: &[Value]) -> Js {
    let ctor = global(ctx, name)?;
    ctx.construct_value(ctor, args)
}
fn buffer(ctx: &mut Ctx, v: &Value) -> Js {
    if !ctx.is_array_buffer(v) {
        return Err(error(ctx, "Expected an ArrayBuffer."));
    }
    ctx.invoke(root(ctx, "clone.slice"), v.clone(), &[Num(0.)])
        .map_err(|_| error(ctx, "A detached ArrayBuffer cannot be cloned."))
}
impl Graph {
    fn copy(&mut self, ctx: &mut Ctx, v: Value) -> Js {
        if matches!(v, Value::Sym(_)) || v.is_callable() {
            return Err(error(ctx, "Functions and symbols cannot be cloned."));
        }
        let Some(addr) = ctx.object_addr(&v) else {
            return Ok(v);
        };
        if let Some((_, out)) = self.seen.get(&addr) {
            return Ok(out.clone());
        }
        if self.messaging {
            let port = global(ctx, "MessagePort")?;
            if ctx.instance_of_value(&v, &port)?
                || ctx.is_array_buffer(&v)
                || ctx.instance_of_value(&v, &root(ctx, "clone.blob"))?
                || ctx
                    .invoke(root(ctx, "clone.view"), Undefined, std::slice::from_ref(&v))?
                    .boolean_value(ctx)
            {
                return Ok(v);
            }
        }
        if matches!(ctx.member_get(&v, "nodeType")?, Num(_)) {
            return Err(error(ctx, "DOM nodes cannot be cloned."));
        }
        let tag = ctx.invoke(root(ctx, "clone.tag"), v.clone(), &[])?;
        let tag = tag.to_rust_string_lossy(ctx);
        let class = tag
            .strip_prefix("[object ")
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or("");
        let out = match class {
            "Date" | "Boolean" | "Number" | "String" => {
                let value = invoke(
                    ctx,
                    &v,
                    if class == "Date" {
                        "getTime"
                    } else {
                        "valueOf"
                    },
                    &[],
                )?;
                make(ctx, class, &[value])?
            }
            "RegExp" => {
                let source = ctx.member_get(&v, "source")?;
                let flags = ctx.member_get(&v, "flags")?;
                make(ctx, class, &[source, flags])?
            }
            "ArrayBuffer" => buffer(ctx, &v)?,
            "Map" | "Set" => {
                let out = make(ctx, class, &[])?;
                let entries = invoke(ctx, &v, "entries", &[])?;
                let array = global(ctx, "Array")?;
                let list = invoke(ctx, &array, "from", &[entries])?;
                for entry in items(ctx, &list)?.into_iter().rev() {
                    let key = ctx.member_get(&entry, "0")?;
                    let value = if class == "Map" {
                        Some(ctx.member_get(&entry, "1")?)
                    } else {
                        None
                    };
                    self.todo.push(Task::Entry(out.clone(), key, value));
                }
                out
            }
            "Error" => {
                let name = field(ctx, &v, "name")?;
                let class = match &*name {
                    "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError" | "URIError"
                    | "EvalError" => &*name,
                    _ => "Error",
                };
                let msg = ctx.member_get(&v, "message")?;
                let out = make(ctx, class, &[msg])?;
                if let Ok(stack @ Value::Str(_)) = ctx.member_get(&v, "stack") {
                    ctx.member_set(&out, "stack", stack)?;
                }
                out
            }
            _ => {
                let view =
                    ctx.invoke(root(ctx, "clone.view"), Undefined, std::slice::from_ref(&v))?;
                if view.boolean_value(ctx) {
                    let src = ctx.member_get(&v, "buffer")?;
                    let Some(key) = ctx.object_addr(&src) else {
                        return Err(error(ctx, "Invalid view buffer."));
                    };
                    let copied = if let Some((_, copy)) = self.seen.get(&key) {
                        copy.clone()
                    } else {
                        let copy = buffer(ctx, &src)?;
                        self.seen.insert(key, (src, copy.clone()));
                        copy
                    };
                    let start = ctx.member_get(&v, "byteOffset")?;
                    let len = ctx.member_get(
                        &v,
                        if class == "DataView" {
                            "byteLength"
                        } else {
                            "length"
                        },
                    )?;
                    let ctor = ctx.member_get(&v, "constructor")?;
                    ctx.construct_value(ctor, &[copied, start, len])?
                } else if ctx.instance_of_value(&v, &root(ctx, "clone.blob"))? {
                    let size = ctx.member_get(&v, "size")?;
                    let ty = ctx.member_get(&v, "type")?;
                    invoke(ctx, &v, "slice", &[Num(0.), size, ty])?
                } else {
                    // Ordinary class instances serialize their enumerable own data
                    // into plain objects, without their prototype or its methods.
                    let proto = ctx.prototype_of(&v);
                    let out = if class == "Array" {
                        let n = ctx.member_get(&v, "length")?;
                        make(ctx, "Array", &[n])?
                    } else if matches!(proto, Null)
                        || ctx.values_strict_equal(&proto, &root(ctx, "clone.plain"))
                        || class == "Object"
                    {
                        Value::Obj(ctx.new_object())
                    } else {
                        return Err(error(ctx, "An object could not be cloned."));
                    };
                    let keys =
                        ctx.invoke(root(ctx, "clone.keys"), Undefined, std::slice::from_ref(&v))?;
                    for k in items(ctx, &keys)?.into_iter().rev() {
                        self.todo.push(Task::Property(
                            v.clone(),
                            out.clone(),
                            k.to_rust_string_lossy(ctx),
                        ));
                    }
                    out
                }
            }
        };
        self.seen.insert(addr, (v, out.clone()));
        Ok(out)
    }
    fn finish(mut self, ctx: &mut Ctx, source: Value) -> Js {
        let result = self.copy(ctx, source)?;
        while let Some(task) = self.todo.pop() {
            match task {
                Task::Property(src, dst, k) => {
                    let v = ctx.member_get(&src, &k)?;
                    let value = self.copy(ctx, v)?;
                    let desc = object(
                        ctx,
                        &[
                            ("value", value),
                            ("writable", Bool(true)),
                            ("configurable", Bool(true)),
                            ("enumerable", Bool(true)),
                        ],
                    )?;
                    ctx.invoke(
                        root(ctx, "browser.defineProperty"),
                        Undefined,
                        &[dst, Value::str(k), desc],
                    )?;
                }
                Task::Entry(dst, key, value) => {
                    let key = self.copy(ctx, key)?;
                    if let Some(v) = value {
                        let v = self.copy(ctx, v)?;
                        invoke(ctx, &dst, "set", &[key, v])?;
                    } else {
                        invoke(ctx, &dst, "add", &[key])?;
                    }
                }
            }
        }
        Ok(result)
    }
}
pub(super) fn clone(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let opts = arg(args, 1);
    let mut transfer = vec![];
    if opts.boolean_value(ctx) {
        let list = ctx.member_get(opts, "transfer")?;
        if !matches!(list, Null | Undefined) {
            let mut seen = std::collections::HashSet::new();
            transfer = items(ctx, &list)?;
            for v in &transfer {
                if !ctx.is_array_buffer(v) {
                    return Err(error(ctx, "Value in transfer list is not transferable."));
                }
                if !seen.insert(ctx.object_addr(v)) {
                    return Err(error(ctx, "Transfer list contains duplicate ArrayBuffer."));
                }
                if number(ctx, v, "byteLength")? == 0. {
                    return Err(error(ctx, "A detached ArrayBuffer cannot be transferred."));
                }
            }
        }
    }
    let result = Graph::default().finish(ctx, arg(args, 0).clone())?;
    for v in transfer {
        ctx.invoke(root(ctx, "browser.detach"), Undefined, &[v])
            .map_err(|_| error(ctx, "ArrayBuffer transfer is unavailable."))?;
    }
    Ok(result)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    for (name, key, proto, slot) in [
        ("Object", "toString", true, "clone.tag"),
        ("Object", "keys", false, "clone.keys"),
        ("Object", "prototype", false, "clone.plain"),
        ("ArrayBuffer", "isView", false, "clone.view"),
        ("ArrayBuffer", "slice", true, "clone.slice"),
    ] {
        let mut obj = global(ctx, name)?;
        if proto {
            obj = ctx.member_get(&obj, "prototype")?;
        }
        let f = ctx.member_get(&obj, key)?;
        ctx.set_realm_value_for_host(&g, slot, f);
    }
    let blob = global(ctx, "Blob")?;
    ctx.set_realm_value_for_host(&g, "clone.blob", blob);
    let f = ctx.new_native_fn("structuredClone", 2, Rc::new(clone));
    hidden(ctx, &g, "structuredClone", f)
}

// MessageChannel and the service worker bridge preserve transferable
// endpoints and binary payloads by reference inside the same realm.
pub(super) fn message(ctx: &mut Ctx, value: Value) -> Js {
    Graph {
        messaging: true,
        ..Default::default()
    }
    .finish(ctx, value)
}
