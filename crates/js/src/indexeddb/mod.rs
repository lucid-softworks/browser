//! In-memory IndexedDB. All persistent JavaScript values (including pending
//! requests and cloned records) live on the traced realm heap. Rust callbacks
//! capture only operation names, never handles into that heap.
use super::*;
use Value::{Bool, Null, Num, Undefined};
mod keys;
mod records;
mod schema;
type Js<T = Value> = Result<T, Value>;
struct Db<'a>(&'a mut Ctx);

/// A transaction accepts requests until the creation checkpoint ends,
/// then only during dispatch of its own request events.
struct Checkpoint(u64);

pub(super) fn end_checkpoint(ctx: &mut Ctx) {
    if let Some(current) = ctx.op_state().get_mut::<Checkpoint>() {
        current.0 = current.0.wrapping_add(1);
    }
}

fn checkpoint(ctx: &mut Ctx) -> f64 {
    if let Some(current) = ctx.op_state().get::<Checkpoint>() {
        return current.0 as f64;
    }
    ctx.op_state().put(Checkpoint(0));
    0.
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Undefined)
}
fn absent(v: &Value) -> bool {
    matches!(v, Undefined | Null)
}
fn string(v: &Value) -> &str {
    if let Value::Str(s) = v {
        s
    } else {
        ""
    }
}

impl Db<'_> {
    fn root(&self, name: &str) -> Value {
        self.0
            .realm_value_for_host(&self.0.global_this(), name)
            .expect("IndexedDB intrinsic")
    }
    fn object(&self) -> Value {
        self.0.new_object_with_proto(&Null)
    }
    fn instance(&self, name: &str) -> Value {
        self.0.new_object_with_proto(&self.root(name))
    }
    fn get(&mut self, obj: &Value, key: &str) -> Js {
        self.0.member_get(obj, key)
    }
    fn opt(&mut self, obj: &Value, key: &str) -> Js {
        if absent(obj) {
            Ok(Undefined)
        } else {
            self.get(obj, key)
        }
    }
    fn flag(&mut self, obj: &Value, key: &str) -> Js<bool> {
        Ok(self.opt(obj, key)?.boolean_value(self.0))
    }
    fn set(&mut self, obj: &Value, key: &str, v: Value) -> Js<()> {
        self.0.member_set(obj, key, v)?;
        Ok(())
    }
    fn fields(&mut self, obj: &Value, fields: &[(&str, Value)]) -> Js<()> {
        for (k, v) in fields {
            self.set(obj, k, v.clone())?;
        }
        Ok(())
    }
    fn text(&mut self, v: &Value) -> Js<String> {
        Ok(self.0.coerce_string(v)?.to_string())
    }
    fn call(&mut self, name: &str, obj: &Value, args: &[Value]) -> Js {
        self.0.invoke(self.root(name), obj.clone(), args)
    }
    fn copy(&mut self, v: &Value) -> Js {
        self.call("idb.clone", &Undefined, std::slice::from_ref(v))
    }
    fn err(&mut self, name: &str) -> Value {
        match self.0.construct_value(
            self.root("idb.error"),
            &[Value::str(name), Value::str(name)],
        ) {
            Ok(e) | Err(e) => e,
        }
    }
    fn slot(&mut self, obj: &Value) -> Js {
        let data = self.call(
            "idb.get",
            &self.root("idb.slots"),
            std::slice::from_ref(obj),
        )?;
        if absent(&data) {
            return Err(self.0.make_error("TypeError", "Invalid IndexedDB receiver"));
        }
        Ok(data)
    }
    fn attach(&mut self, obj: &Value, data: &Value) -> Js<()> {
        self.call(
            "idb.set",
            &self.root("idb.slots"),
            &[obj.clone(), data.clone()],
        )?;
        Ok(())
    }
    fn len(&mut self, obj: &Value) -> Js<usize> {
        Ok(self.get(obj, "length")?.as_num_opt().unwrap_or(0.) as usize)
    }
    fn values(&mut self, obj: &Value) -> Js<Vec<Value>> {
        let len = self.len(obj)?;
        let mut out = Vec::new();
        for i in 0..len {
            out.push(self.get(obj, &i.to_string())?);
        }
        Ok(out)
    }
    fn schedule(&mut self, obj: &Value, op: &'static str) -> Js<()> {
        let job = self.0.new_native_fn(
            op,
            0,
            Rc::new(move |ctx, this, _| {
                let mut db = Db(ctx);
                if op == "drain" {
                    db.drain(&this)?;
                } else {
                    db.open(&this, op == "deleteDatabase")?;
                }
                Ok(Undefined)
            }),
        );
        let bound = self.call("idb.bind", &job, std::slice::from_ref(obj))?;
        timers::queue_task(self.0, bound)
    }
    fn fire(&mut self, obj: &Value, name: &str, event: &Value) -> Js<()> {
        self.set(event, "type", Value::str(name))?;
        self.set(event, "currentTarget", obj.clone())?;
        if absent(&self.get(event, "target")?) {
            self.set(event, "target", obj.clone())?;
        }
        let handler = self.get(obj, &format!("on{name}"))?;
        let state = self.slot(obj)?;
        let listeners = self.get(&state, "listeners")?;
        let list = self.get(&listeners, name)?;
        let mut handlers = vec![handler];
        if !absent(&list) {
            handlers.extend(self.values(&list)?);
        }
        for f in handlers.into_iter().filter(Value::is_callable) {
            if let Err(e) = self.0.invoke(f, obj.clone(), std::slice::from_ref(event)) {
                self.call("browser.microtaskError", &Undefined, &[e])?;
            }
            microtask_checkpoint(self.0);
        }
        Ok(())
    }
    fn listener(&mut self, obj: &Value, args: &[Value], add: bool) -> Js {
        let name = self.text(&arg(args, 0))?;
        let state = self.slot(obj)?;
        let listeners = self.get(&state, "listeners")?;
        let list = self.get(&listeners, &name)?;
        let mut items = if absent(&list) {
            vec![]
        } else {
            self.values(&list)?
        };
        let cb = arg(args, 1);
        items.retain(|v| self.0.object_addr(v) != self.0.object_addr(&cb));
        if add && cb.is_callable() {
            items.push(cb);
        }
        let items = self.0.make_array(items);
        self.set(&listeners, &name, items)?;
        Ok(Undefined)
    }
    fn target(&mut self, kind: &str, state: &Value, events: &[&str]) -> Js {
        let obj = self.instance(kind);
        self.attach(&obj, state)?;
        self.set(state, "listeners", self.object())?;
        for e in events {
            self.set(&obj, &format!("on{e}"), Null)?;
        }
        Ok(obj)
    }
    fn request(&mut self, source: &Value, tx: &Value, open: bool) -> Js {
        let req = self.target(
            if open {
                "IDBOpenDBRequest"
            } else {
                "IDBRequest"
            },
            &self.object(),
            &["success", "error"],
        )?;
        self.fields(
            &req,
            &[
                ("readyState", Value::str("pending")),
                ("source", source.clone()),
                ("transaction", tx.clone()),
                ("error", Null),
                ("result", Undefined),
            ],
        )?;
        if open {
            self.fields(&req, &[("onblocked", Null), ("onupgradeneeded", Null)])?;
        }
        Ok(req)
    }
    fn finish(&mut self, req: &Value, result: Js, event: &Value) -> Js<()> {
        let (name, value, error) = match result {
            Ok(v) => ("success", v, Null),
            Err(e) => ("error", Undefined, e),
        };
        self.fields(
            req,
            &[
                ("readyState", Value::str("done")),
                ("result", value),
                ("error", error),
            ],
        )?;
        self.fire(req, name, event)
    }
    fn drain(&mut self, tx: &Value) -> Js<()> {
        let state = self.slot(tx)?;
        // Run one request per task. A keep-alive listener can keep adding
        // requests until a separate task runs and releases the transaction.
        let task = self.get(&state, "head")?;
        if !absent(&task) && !self.flag(&state, "aborted")? {
            let next = self.get(&task, "next")?;
            self.set(&state, "head", next.clone())?;
            if absent(&next) {
                self.set(&state, "tail", Null)?;
            }
            let req = self.get(&task, "request")?;
            let result = self.execute(&task);
            let event = Value::Obj(self.0.new_object());
            self.set(&state, "dispatching", Bool(true))?;
            self.finish(&req, result.clone(), &event)?;
            if let Err(e) = result {
                self.fire(tx, "error", &event)?;
                self.set(&state, "aborted", Bool(true))?;
                self.set(tx, "error", e)?;
            }
            self.set(&state, "dispatching", Bool(false))?;
            if !absent(&self.get(&state, "head")?) && !self.flag(&state, "aborted")? {
                return self.schedule(tx, "drain");
            }
        }
        self.set(&state, "finished", Bool(true))?;
        self.fields(&state, &[("head", Null), ("tail", Null)])?;
        let aborted = self.flag(&state, "aborted")?;
        let name = if aborted { "abort" } else { "complete" };
        self.fire(tx, name, &Value::Obj(self.0.new_object()))?;
        let open = self.get(&state, "openRequest")?;
        if !absent(&open) {
            let db = self.get(tx, "db")?;
            let conn = self.slot(&db)?;
            self.set(&conn, "upgrade", Null)?;
            self.set(&open, "transaction", Null)?;
            self.set(&state, "openRequest", Null)?;
            let result = if aborted {
                self.set(&conn, "closed", Bool(true))?;
                Err(self.err("AbortError"))
            } else {
                Ok(db)
            };
            self.finish(&open, result, &Value::Obj(self.0.new_object()))?;
        }
        Ok(())
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    for (key, name) in [
        ("idb.clone", "structuredClone"),
        ("idb.error", "DOMException"),
        ("idb.date", "Date"),
        ("idb.promise", "Promise"),
    ] {
        let value = ctx.member_get(&g, name)?;
        ctx.set_realm_value_for_host(&g, key, value);
    }
    for (key, name, proto, method) in [
        ("idb.get", "WeakMap", true, "get"),
        ("idb.set", "WeakMap", true, "set"),
        ("idb.bind", "Function", true, "bind"),
        ("idb.keys", "Object", false, "keys"),
        ("idb.delete", "Reflect", false, "deleteProperty"),
        ("idb.time", "Date", true, "getTime"),
        ("idb.resolve", "Promise", false, "resolve"),
        ("idb.values", "Array", true, "values"),
    ] {
        let mut obj = ctx.member_get(&g, name)?;
        if proto {
            obj = ctx.member_get(&obj, "prototype")?;
        }
        let f = ctx.member_get(&obj, method)?;
        ctx.set_realm_value_for_host(&g, key, f);
    }
    let weak = ctx.member_get(&g, "WeakMap")?;
    let slots = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "idb.slots", slots);
    ctx.set_realm_value_for_host(&g, "idb.databases", ctx.new_object_with_proto(&Null));
    let interfaces = [
        ("IDBKeyRange", None, "includes"),
        ("DOMStringList", None, "item contains"),
        ("IDBFactory", None, "open deleteDatabase databases cmp"),
        ("IDBRequest", None, "addEventListener removeEventListener"),
        ("IDBOpenDBRequest", Some("IDBRequest"), ""),
        (
            "IDBDatabase",
            None,
            concat!(
                "addEventListener removeEventListener ",
                "createObjectStore deleteObjectStore transaction close"
            ),
        ),
        (
            "IDBTransaction",
            None,
            "addEventListener removeEventListener objectStore abort commit",
        ),
        (
            "IDBObjectStore",
            None,
            concat!(
                "add put delete clear get getKey getAll getAllKeys count ",
                "openCursor openKeyCursor createIndex deleteIndex index"
            ),
        ),
        (
            "IDBIndex",
            None,
            "get getKey getAll getAllKeys count openCursor openKeyCursor",
        ),
        ("IDBCursor", None, "continue advance update delete"),
        ("IDBCursorWithValue", Some("IDBCursor"), ""),
        ("IDBVersionChangeEvent", None, ""),
    ];
    for (name, parent, methods) in interfaces {
        api.install(ctx, name, parent, true)?;
        let ctor = ctx.member_get(&g, name)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        ctx.set_realm_value_for_host(&g, name, proto.clone());
        if name == "IDBVersionChangeEvent" {
            let ctor = ctx.new_native_fn(
                name,
                1,
                Rc::new(move |ctx, _, args| {
                    if !ctx.is_constructing() || args.is_empty() {
                        return Err(
                            ctx.make_error("TypeError", "Expected new IDBVersionChangeEvent(type)")
                        );
                    }
                    let mut db = Db(ctx);
                    let event = db.instance(name);
                    let kind = db.text(&args[0])?;
                    let init = arg(args, 1);
                    let old = db.opt(&init, "oldVersion")?.as_num_opt().unwrap_or(0.);
                    let new = db.opt(&init, "newVersion")?;
                    db.fields(
                        &event,
                        &[
                            ("type", Value::str(kind)),
                            ("oldVersion", Num(old)),
                            ("newVersion", if absent(&new) { Null } else { new }),
                        ],
                    )?;
                    Ok(event)
                }),
            );
            ctx.set_constructor_prototype(&ctor, &proto);
            api.builtin(ctx, &g, name, ctor)?;
        }
        if name == "DOMStringList" {
            let symbol = ctx.member_get(&g, "Symbol")?;
            let iterator = ctx.member_get(&symbol, "iterator")?;
            let mut db = Db(ctx);
            let desc = db.object();
            db.set(&desc, "value", db.root("idb.values"))?;
            db.call(
                "browser.defineProperty",
                &Undefined,
                &[proto.clone(), iterator, desc],
            )?;
        }
        if name == "IDBKeyRange" {
            for op in ["only", "upperBound", "lowerBound", "bound"] {
                let f = ctx.new_native_fn(
                    op,
                    if op == "bound" { 2 } else { 1 },
                    Rc::new(move |ctx, _, args| Db(ctx).range(op, args)),
                );
                api.builtin(ctx, &ctor, op, f)?;
            }
        }
        for op in methods.split_whitespace() {
            let arity = match op {
                "close" | "clear" | "abort" | "commit" | "databases" | "getAll" | "getAllKeys"
                | "count" | "openCursor" | "openKeyCursor" | "continue" => 0,
                "cmp" | "createIndex" | "addEventListener" | "removeEventListener" => 2,
                _ => 1,
            };
            let f = ctx.new_native_fn(
                op,
                arity,
                Rc::new(move |ctx, this, args| {
                    let mut db = Db(ctx);
                    match op {
                        "addEventListener" | "removeEventListener" => {
                            db.listener(&this, args, op == "addEventListener")
                        }
                        "cmp" | "includes" => db.compare(&this, op, args),
                        "item" | "contains" => db.list_method(&this, op, args),
                        "open" | "deleteDatabase" | "databases" => db.factory(op, args),
                        "createObjectStore" | "deleteObjectStore" | "transaction" | "close" => {
                            db.connection(&this, op, args)
                        }
                        "objectStore" | "abort" | "commit" => {
                            db.transaction_method(&this, op, args)
                        }
                        "index" | "createIndex" | "deleteIndex" => db.index(&this, op, args),
                        _ => db.enqueue(&this, name, op, args),
                    }
                }),
            );
            api.builtin(ctx, &proto, op, f)?;
        }
    }
    let factory = Db(ctx).instance("IDBFactory");
    api.builtin(ctx, &g, "indexedDB", factory)
}
