use super::*;
use keys::Key;

struct Row {
    index: Key,
    primary: Key,
    value: Value,
}

impl Db<'_> {
    pub(super) fn enqueue(&mut self, obj: &Value, kind: &str, op: &str, args: &[Value]) -> Js {
        let state = self.slot(obj)?;
        let tx = self.get(&state, "tx")?;
        let ts = self.slot(&tx)?;
        if self.flag(&ts, "finished")?
            || self.flag(&ts, "aborted")?
            || (!self.flag(&ts, "dispatching")?
                && self.get(&ts, "created")?.as_num_opt() != Some(checkpoint(self.0)))
        {
            return Err(self.err("TransactionInactiveError"));
        }
        if matches!(op, "put" | "add" | "clear" | "delete" | "update")
            && string(&self.get(&tx, "mode")?) == "readonly"
        {
            return Err(self.err("ReadOnlyError"));
        }
        let data = self.get(&state, "data")?;
        let meta = self.get(&state, "meta")?;
        let mut a = arg(args, 0);
        let mut b = arg(args, 1);
        if matches!(op, "put" | "add" | "update") {
            if op != "update" && !absent(&self.get(&data, "keyPath")?) && !matches!(b, Undefined) {
                return Err(self.err("DataError"));
            }
            if !matches!(b, Undefined) {
                b = self.snapshot_key(&b)?;
            }
            a = self.copy(&a)?;
        } else if !absent(&a) && !matches!(op, "advance" | "clear") && !self.is_range(&a) {
            // Requests run later; the caller may mutate or detach a view
            // immediately after the method returns.
            a = self.snapshot_key(&a)?;
        }
        let task = self.object();
        let continuation = matches!(op, "continue" | "advance");
        let req = if continuation {
            self.set(&task, "cursor", obj.clone())?;
            self.get(&state, "request")?
        } else {
            let source = if kind == "IDBCursor" {
                let pk = self.get(&state, "primaryKey")?;
                if op == "delete" {
                    a = pk;
                } else {
                    // write() exposes this key as update.result. Keep the
                    // cursor's private position independent of that result.
                    b = self.copy(&pk)?;
                }
                self.get(obj, "source")?
            } else {
                obj.clone()
            };
            self.request(&source, &tx, false)?
        };
        if matches!(op, "openCursor" | "openKeyCursor") {
            let with_value = op == "openCursor";
            let cursor = self.instance(if with_value {
                "IDBCursorWithValue"
            } else {
                "IDBCursor"
            });
            let slots = self.object();
            self.fields(
                &slots,
                &[
                    ("tx", tx),
                    ("data", data.clone()),
                    ("meta", meta.clone()),
                    ("request", req.clone()),
                    ("query", a.clone()),
                    ("withValue", Bool(with_value)),
                ],
            )?;
            self.attach(&cursor, &slots)?;
            if absent(&b) {
                b = Value::str("next");
            }
            self.fields(
                &cursor,
                &[
                    ("source", obj.clone()),
                    ("direction", b.clone()),
                    ("request", req.clone()),
                ],
            )?;
            self.set(&task, "cursor", cursor)?;
        }
        self.fields(
            &task,
            &[
                ("op", Value::str(op)),
                ("data", data),
                ("meta", meta),
                ("request", req.clone()),
                ("first", a),
                ("second", b),
            ],
        )?;
        // A traced FIFO only retains outstanding requests, even if the
        // transaction never empties between successive listener callbacks.
        let tail = self.get(&ts, "tail")?;
        if absent(&tail) {
            self.set(&ts, "head", task.clone())?;
        } else {
            self.set(&tail, "next", task.clone())?;
        }
        self.set(&ts, "tail", task)?;
        if continuation {
            Ok(Undefined)
        } else {
            Ok(req)
        }
    }

    fn write(
        &mut self,
        data: &Value,
        records: &Value,
        op: &str,
        value: Value,
        mut key: Value,
    ) -> Js {
        let path = self.get(data, "keyPath")?;
        let auto = self.flag(data, "autoIncrement")?;
        if op != "update" && !absent(&path) {
            key = self.extract(&value, &path)?;
            if !matches!(key, Undefined) {
                key = self.snapshot_key(&key)?;
            }
        }
        if auto {
            let next = self.get(data, "generator")?.as_num_opt().unwrap_or(1.);
            if matches!(key, Undefined) {
                key = Num(next);
                if !absent(&path) {
                    self.inject(&value, &path, &key)?;
                }
            }
            if let Num(n) = key {
                if n >= next {
                    self.set(data, "generator", Num(n.floor() + 1.))?;
                }
            }
        }
        let parsed = self.key(&key)?;
        // Keep the traced array sorted without copying the store for every append.
        let len = self.len(records)?;
        let (mut i, mut end) = (0, len);
        while i < end {
            let mid = i + (end - i) / 2;
            let row = self.get(records, &mid.to_string())?;
            let pk = self.get(&row, "key")?;
            let current = self.key(&pk)?;
            if current == parsed {
                if op == "add" {
                    return Err(self.err("ConstraintError"));
                }
                self.set(&row, "value", value)?;
                return Ok(key);
            }
            if current > parsed {
                end = mid;
            } else {
                i = mid + 1;
            }
        }
        if op != "update" {
            let record = self.object();
            let copy = self.copy(&key)?;
            self.fields(&record, &[("key", copy), ("value", value)])?;
            for pos in (i..len).rev() {
                let old = self.get(records, &pos.to_string())?;
                self.set(records, &(pos + 1).to_string(), old)?;
            }
            self.set(records, &i.to_string(), record)?;
        }
        Ok(key)
    }

    fn rows(&mut self, records: &Value, meta: &Value, query: &Value) -> Js<Vec<Row>> {
        let mut out = Vec::new();
        let path = self.opt(meta, "keyPath")?;
        let multi = self.flag(meta, "multiEntry")?;
        for record in self.values(records)? {
            let pk = self.get(&record, "key")?;
            let primary = self.key(&pk)?;
            let value = self.get(&record, "value")?;
            let key = if absent(meta) {
                pk.clone()
            } else {
                self.extract(&value, &path)?
            };
            let keys = if multi && self.0.is_array_value(&key)? {
                self.values(&key)?
            } else {
                vec![key]
            };
            for key in keys {
                let Ok(index) = self.key(&key) else { continue };
                if self.matches(query, &index)? {
                    out.push(Row {
                        index,
                        primary: primary.clone(),
                        value: value.clone(),
                    });
                }
            }
        }
        if !absent(meta) {
            out.sort_by(|a, b| {
                (&a.index, &a.primary)
                    .partial_cmp(&(&b.index, &b.primary))
                    .expect("validated keys exclude NaN")
            });
        }
        Ok(out)
    }
    fn step(&mut self, cursor: &Value, op: &str, arg: &Value, mut rows: Vec<Row>) -> Js {
        let state = self.slot(cursor)?;
        let with_value = self.flag(&state, "withValue")?;
        let direction = self.get(cursor, "direction")?;
        let back = string(&direction).starts_with("prev");
        if back {
            rows.reverse();
        }
        if string(&direction).ends_with("unique") {
            rows.dedup_by(|a, b| a.index == b.index);
        }
        let previous = self.get(&state, "key")?;
        if !matches!(previous, Undefined) {
            let key = self.key(&previous)?;
            let pk = self.get(&state, "primaryKey")?;
            let pk = self.key(&pk)?;
            rows.retain(|row| {
                let cur = (&row.index, &row.primary);
                if back {
                    cur < (&key, &pk)
                } else {
                    cur > (&key, &pk)
                }
            });
        }
        if op == "continue" && !absent(arg) {
            let target = self.key(arg)?;
            rows.retain(|r| {
                if back {
                    r.index <= target
                } else {
                    r.index >= target
                }
            });
        }
        let offset = if op == "advance" {
            (self.0.coerce_number(arg)? as usize).saturating_sub(1)
        } else {
            0
        };
        let Some(row) = rows.get(offset) else {
            self.fields(&state, &[("key", Undefined), ("primaryKey", Undefined)])?;
            self.fields(cursor, &[("key", Undefined), ("primaryKey", Undefined)])?;
            if with_value {
                self.set(cursor, "value", Undefined)?;
            }
            return Ok(Null);
        };
        let key = self.key_value(&row.index)?;
        let pk = self.key_value(&row.primary)?;
        // The public buffers can be changed or transferred between steps.
        let position = self.copy(&key)?;
        let primary = self.copy(&pk)?;
        self.fields(&state, &[("key", position), ("primaryKey", primary)])?;
        self.fields(cursor, &[("key", key), ("primaryKey", pk)])?;
        if with_value {
            let value = self.copy(&row.value)?;
            self.set(cursor, "value", value)?;
        }
        Ok(cursor.clone())
    }
    pub(super) fn execute(&mut self, task: &Value) -> Js {
        let op = self.get(task, "op")?;
        let op = string(&op);
        let data = self.get(task, "data")?;
        let records = self.get(&data, "records")?;
        let meta = self.get(task, "meta")?;
        let a = self.get(task, "first")?;
        let b = self.get(task, "second")?;
        if matches!(op, "add" | "put" | "update") {
            return self.write(&data, &records, op, a, b);
        }
        if matches!(op, "delete" | "clear") {
            let mut keep = Vec::new();
            if op == "delete" {
                for r in self.values(&records)? {
                    let key = self.get(&r, "key")?;
                    let parsed = self.key(&key)?;
                    if !self.matches(&a, &parsed)? {
                        keep.push(r);
                    }
                }
            }
            let keep = self.0.make_array(keep);
            self.set(&data, "records", keep)?;
            return Ok(Undefined);
        }
        let cursor = self.get(task, "cursor")?;
        if !absent(&cursor) {
            let state = self.slot(&cursor)?;
            let query = self.get(&state, "query")?;
            let rows = self.rows(&records, &meta, &query)?;
            return self.step(&cursor, op, &a, rows);
        }
        let rows = self.rows(&records, &meta, &a)?;
        if op == "count" {
            return Ok(Num(rows.len() as f64));
        }
        let all = matches!(op, "getAll" | "getAllKeys");
        let keys = matches!(op, "getKey" | "getAllKeys");
        let count = b.as_num_opt().unwrap_or(0.) as usize;
        let mut out = Vec::new();
        for row in rows {
            let result = if keys {
                self.key_value(&row.primary)?
            } else {
                self.copy(&row.value)?
            };
            if !all {
                return Ok(result);
            }
            out.push(result);
            if out.len() == count {
                break;
            }
        }
        if all {
            Ok(self.0.make_array(out))
        } else {
            Ok(Undefined)
        }
    }
}
