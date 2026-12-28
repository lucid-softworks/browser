use super::*;

impl Db<'_> {
    fn names(&mut self, map: &Value) -> Js<Vec<Value>> {
        let list = self.call("idb.keys", &Undefined, std::slice::from_ref(map))?;
        self.values(&list)
    }
    fn refresh(&mut self, obj: &Value, field: &str, mut names: Vec<Value>) -> Js<()> {
        let mut list = self.get(obj, field)?;
        if absent(&list) {
            list = self.instance("DOMStringList");
            self.set(obj, field, list.clone())?;
        }
        names.sort_by(|a, b| string(a).encode_utf16().cmp(string(b).encode_utf16()));
        for i in names.len()..self.len(&list)? {
            self.call("idb.delete", &Undefined, &[list.clone(), Num(i as f64)])?;
        }
        let count = names.len();
        for (i, v) in names.into_iter().enumerate() {
            let desc = self.object();
            self.fields(
                &desc,
                &[
                    ("configurable", Bool(true)),
                    ("enumerable", Bool(true)),
                    ("value", v),
                ],
            )?;
            self.call(
                "browser.defineProperty",
                &Undefined,
                &[list.clone(), Num(i as f64), desc],
            )?;
        }
        wrappers::hidden(self.0, &list, "length", Num(count as f64))
    }
    pub(super) fn list_method(&mut self, obj: &Value, op: &str, args: &[Value]) -> Js {
        if op == "item" {
            let i = self.0.coerce_number(&arg(args, 0))? as i64 as u32;
            if i as usize >= self.len(obj)? {
                return Ok(Null);
            }
            return self.get(obj, &i.to_string());
        }
        let name = self.text(&arg(args, 0))?;
        Ok(Bool(self.values(obj)?.iter().any(|n| string(n) == name)))
    }
    pub(super) fn factory(&mut self, op: &'static str, args: &[Value]) -> Js {
        if op == "databases" {
            let map = self.root("idb.databases");
            let mut result = Vec::new();
            for name in self.names(&map)? {
                let data = self.get(&map, string(&name))?;
                let v = self.get(&data, "version")?;
                let info = Value::Obj(self.0.new_object());
                self.fields(&info, &[("name", name), ("version", v)])?;
                result.push(info);
            }
            let result = self.0.make_array(result);
            return self.call("idb.resolve", &self.root("idb.promise"), &[result]);
        }
        let name = self.text(&arg(args, 0))?;
        let mut version = arg(args, 1);
        if op == "open" && !matches!(version, Undefined) {
            let n = self.0.coerce_number(&version)?.floor();
            if !n.is_finite() || n < 1. {
                return Err(self.0.make_error("TypeError", "Invalid version"));
            }
            version = Num(n);
        }
        let req = self.request(&Null, &Null, true)?;
        let data = self.slot(&req)?;
        self.fields(&data, &[("name", Value::str(name)), ("version", version)])?;
        self.schedule(&req, op)?;
        Ok(req)
    }
    pub(super) fn open(&mut self, req: &Value, delete: bool) -> Js<()> {
        let args = self.slot(req)?;
        let name = self.get(&args, "name")?;
        let map = self.root("idb.databases");
        let mut data = self.get(&map, string(&name))?;
        let old = self.opt(&data, "version")?.as_num_opt().unwrap_or(0.);
        let event = self.instance("IDBVersionChangeEvent");
        self.fields(&event, &[("oldVersion", Num(old)), ("newVersion", Null)])?;
        if delete {
            self.call("idb.delete", &Undefined, &[map, name])?;
            return self.finish(req, Ok(Undefined), &event);
        }
        let version = self
            .get(&args, "version")?
            .as_num_opt()
            .unwrap_or(old.max(1.));
        if version < old {
            let e = self.err("VersionError");
            return self.finish(req, Err(e), &event);
        }
        if absent(&data) {
            data = self.object();
            self.set(&data, "stores", self.object())?;
            self.set(&map, string(&name), data.clone())?;
        }
        self.set(&data, "version", Num(version))?;
        let state = self.object();
        let stores = self.get(&data, "stores")?;
        self.set(&state, "stores", stores.clone())?;
        let db = self.target("IDBDatabase", &state, &["versionchange", "abort", "error"])?;
        self.fields(&db, &[("name", name), ("version", Num(version))])?;
        let names = self.names(&stores)?;
        self.refresh(&db, "objectStoreNames", names.clone())?;
        if version > old {
            let tx = self.transaction(&db, names, "versionchange")?;
            self.set(&state, "upgrade", tx.clone())?;
            self.fields(req, &[("transaction", tx.clone()), ("result", db.clone())])?;
            self.set(&event, "newVersion", Num(version))?;
            let ts = self.slot(&tx)?;
            self.set(&ts, "openRequest", req.clone())?;
            self.set(&ts, "dispatching", Bool(true))?;
            self.fire(req, "upgradeneeded", &event)?;
            self.set(&ts, "dispatching", Bool(false))?;
            return self.schedule(&tx, "drain");
        }
        self.finish(req, Ok(db), &Value::Obj(self.0.new_object()))
    }
    fn transaction(&mut self, db: &Value, names: Vec<Value>, mode: &str) -> Js {
        let state = self.object();
        self.set(&state, "handles", self.object())?;
        let tx = self.target("IDBTransaction", &state, &["complete", "abort", "error"])?;
        self.fields(
            &tx,
            &[
                ("db", db.clone()),
                ("mode", Value::str(mode)),
                ("error", Null),
            ],
        )?;
        self.refresh(&tx, "objectStoreNames", names)?;
        if mode != "versionchange" {
            let created = checkpoint(self.0);
            self.set(&state, "created", Num(created))?;
            self.schedule(&tx, "drain")?;
        }
        Ok(tx)
    }
    pub(super) fn connection(&mut self, db: &Value, op: &str, args: &[Value]) -> Js {
        let state = self.slot(db)?;
        if op == "close" {
            self.set(&state, "closed", Bool(true))?;
            return Ok(Undefined);
        }
        let stores = self.get(&state, "stores")?;
        let first = arg(args, 0);
        let options = arg(args, 1);
        if op == "transaction" {
            if self.flag(&state, "closed")? {
                return Err(self.err("InvalidStateError"));
            }
            let names = if matches!(first, Value::Str(_)) {
                vec![first]
            } else {
                self.values(&first)?
            };
            if names.is_empty() {
                return Err(self.err("InvalidAccessError"));
            }
            for name in &names {
                if absent(&self.get(&stores, string(name))?) {
                    return Err(self.err("NotFoundError"));
                }
            }
            let mode = if matches!(options, Undefined) {
                "readonly"
            } else {
                string(&options)
            };
            if !matches!(mode, "readonly" | "readwrite") {
                return Err(self.0.make_error("TypeError", "Invalid transaction mode"));
            }
            return self.transaction(db, names, mode);
        }
        let tx = self.get(&state, "upgrade")?;
        if absent(&tx) {
            return Err(self.err("InvalidStateError"));
        }
        let ts = self.slot(&tx)?;
        if self.flag(&ts, "finished")? {
            return Err(self.err("InvalidStateError"));
        }
        let name = self.text(&first)?;
        let exists = !absent(&self.get(&stores, &name)?);
        if op == "deleteObjectStore" {
            if !exists {
                return Err(self.err("NotFoundError"));
            }
            let handles = self.get(&ts, "handles")?;
            for map in [stores.clone(), handles] {
                self.call("idb.delete", &Undefined, &[map, Value::str(&name)])?;
            }
        } else {
            if exists {
                return Err(self.err("ConstraintError"));
            }
            let data = self.object();
            let path = self.opt(&options, "keyPath")?;
            let auto = self.flag(&options, "autoIncrement")?;
            let records = self.0.make_array(vec![]);
            self.fields(
                &data,
                &[
                    ("name", Value::str(&name)),
                    ("keyPath", if absent(&path) { Null } else { path }),
                    ("autoIncrement", Bool(auto)),
                    ("generator", Num(1.)),
                    ("indexes", self.object()),
                    ("records", records),
                ],
            )?;
            self.set(&stores, &name, data)?;
        }
        let names = self.names(&stores)?;
        self.refresh(db, "objectStoreNames", names.clone())?;
        self.refresh(&tx, "objectStoreNames", names)?;
        if op == "deleteObjectStore" {
            Ok(Undefined)
        } else {
            self.transaction_method(&tx, "objectStore", &[Value::str(name)])
        }
    }
    pub(super) fn transaction_method(&mut self, tx: &Value, op: &str, args: &[Value]) -> Js {
        let state = self.slot(tx)?;
        if self.flag(&state, "finished")? {
            return Err(self.err("InvalidStateError"));
        }
        if op == "abort" {
            self.set(&state, "aborted", Bool(true))?;
            return Ok(Undefined);
        }
        if op == "commit" {
            return Ok(Undefined);
        }
        let name = self.text(&arg(args, 0))?;
        let list = self.get(tx, "objectStoreNames")?;
        if !self
            .list_method(&list, "contains", args)?
            .boolean_value(self.0)
        {
            return Err(self.err("NotFoundError"));
        }
        let handles = self.get(&state, "handles")?;
        let existing = self.get(&handles, &name)?;
        if !absent(&existing) {
            return Ok(existing);
        }
        let db = self.get(tx, "db")?;
        let conn = self.slot(&db)?;
        let stores = self.get(&conn, "stores")?;
        let data = self.get(&stores, &name)?;
        let store = self.instance("IDBObjectStore");
        let slots = self.object();
        self.fields(&slots, &[("data", data.clone()), ("tx", tx.clone())])?;
        self.attach(&store, &slots)?;
        for k in ["name", "keyPath", "autoIncrement"] {
            let v = self.get(&data, k)?;
            self.set(&store, k, v)?;
        }
        self.set(&store, "transaction", tx.clone())?;
        let indexes = self.get(&data, "indexes")?;
        let names = self.names(&indexes)?;
        self.refresh(&store, "indexNames", names)?;
        self.set(&handles, &name, store.clone())?;
        Ok(store)
    }
    pub(super) fn index(&mut self, store: &Value, op: &str, args: &[Value]) -> Js {
        let state = self.slot(store)?;
        let data = self.get(&state, "data")?;
        let tx = self.get(&state, "tx")?;
        let indexes = self.get(&data, "indexes")?;
        let name = self.text(&arg(args, 0))?;
        let mut meta = self.get(&indexes, &name)?;
        if op != "index" {
            let ts = self.slot(&tx)?;
            if string(&self.get(&tx, "mode")?) != "versionchange" || self.flag(&ts, "finished")? {
                return Err(self.err("InvalidStateError"));
            }
            if op == "createIndex" {
                if !absent(&meta) {
                    return Err(self.err("ConstraintError"));
                }
                meta = self.object();
                self.fields(
                    &meta,
                    &[("name", Value::str(&name)), ("keyPath", arg(args, 1))],
                )?;
                for k in ["unique", "multiEntry"] {
                    let v = self.flag(&arg(args, 2), k)?;
                    self.set(&meta, k, Bool(v))?;
                }
                self.set(&indexes, &name, meta.clone())?;
            } else {
                if absent(&meta) {
                    return Err(self.err("NotFoundError"));
                }
                self.call(
                    "idb.delete",
                    &Undefined,
                    &[indexes.clone(), Value::str(&name)],
                )?;
            }
            let names = self.names(&indexes)?;
            self.refresh(store, "indexNames", names)?;
            if op == "deleteIndex" {
                return Ok(Undefined);
            }
        }
        if absent(&meta) {
            return Err(self.err("NotFoundError"));
        }
        let index = self.instance("IDBIndex");
        let slots = self.object();
        self.fields(
            &slots,
            &[("tx", tx), ("data", data), ("meta", meta.clone())],
        )?;
        self.attach(&index, &slots)?;
        for k in ["name", "keyPath", "multiEntry", "unique"] {
            let v = self.get(&meta, k)?;
            self.set(&index, k, v)?;
        }
        self.set(&index, "objectStore", store.clone())?;
        Ok(index)
    }
}
