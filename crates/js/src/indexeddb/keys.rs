use super::*;

// Variant order is the IndexedDB key order. NaN is rejected before comparison.
#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub(super) enum Key {
    Number(f64),
    Date(f64),
    String(Vec<u16>),
    Array(Vec<Key>),
}

impl Db<'_> {
    pub(super) fn key(&mut self, value: &Value) -> Js<Key> {
        self.parse_key(value, &mut Vec::new())
    }
    fn parse_key(&mut self, v: &Value, seen: &mut Vec<usize>) -> Js<Key> {
        match v {
            Num(n) if !n.is_nan() => Ok(Key::Number(*n)),
            Value::Str(s) => Ok(Key::String(s.encode_utf16().collect())),
            _ if self.0.is_array_value(v)? => {
                let Some(addr) = self.0.object_addr(v) else {
                    return Err(self.err("DataError"));
                };
                if seen.len() >= 128 || seen.contains(&addr) {
                    return Err(self.err("DataError"));
                }
                seen.push(addr);
                let mut parts = Vec::new();
                for i in 0..self.len(v)? {
                    let next = self.get(v, &i.to_string())?;
                    parts.push(self.parse_key(&next, seen)?);
                }
                seen.pop();
                Ok(Key::Array(parts))
            }
            _ if self.0.instance_of_value(v, &self.root("idb.date"))? => {
                let time = self.call("idb.time", v, &[])?;
                match time {
                    Num(t) if !t.is_nan() => Ok(Key::Date(t)),
                    _ => Err(self.err("DataError")),
                }
            }
            _ => Err(self.err("DataError")),
        }
    }
    pub(super) fn range(&mut self, op: &str, args: &[Value]) -> Js {
        let mut lower = arg(args, 0);
        let mut upper = lower.clone();
        let (lo, hi) = match op {
            "bound" => {
                upper = arg(args, 1);
                (
                    arg(args, 2).boolean_value(self.0),
                    arg(args, 3).boolean_value(self.0),
                )
            }
            "upperBound" => {
                lower = Undefined;
                (false, arg(args, 1).boolean_value(self.0))
            }
            "lowerBound" => {
                upper = Undefined;
                (arg(args, 1).boolean_value(self.0), false)
            }
            _ => (false, false),
        };
        let first = self.key(&arg(args, 0))?;
        if op == "bound" {
            let last = self.key(&upper)?;
            if first > last || (first == last && (lo || hi)) {
                return Err(self.err("DataError"));
            }
        }
        let range = self.instance("IDBKeyRange");
        self.fields(
            &range,
            &[
                ("lower", lower),
                ("upper", upper),
                ("lowerOpen", Bool(lo)),
                ("upperOpen", Bool(hi)),
            ],
        )?;
        Ok(range)
    }
    pub(super) fn matches(&mut self, query: &Value, key: &Key) -> Js<bool> {
        if absent(query) {
            return Ok(true);
        }
        if self.0.object_addr(&self.0.prototype_of(query))
            != self.0.object_addr(&self.root("IDBKeyRange"))
        {
            return Ok(*key == self.key(query)?);
        }
        for (side, open, lower) in [("lower", "lowerOpen", true), ("upper", "upperOpen", false)] {
            let bound = self.get(query, side)?;
            if !matches!(bound, Undefined) {
                let k = self.key(&bound)?;
                if (lower && *key < k)
                    || (!lower && *key > k)
                    || (*key == k && self.flag(query, open)?)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    pub(super) fn compare(&mut self, obj: &Value, op: &str, args: &[Value]) -> Js {
        let key = self.key(&arg(args, 0))?;
        if op == "includes" {
            return Ok(Bool(self.matches(obj, &key)?));
        }
        let rhs = self.key(&arg(args, 1))?;
        Ok(Num(if key < rhs {
            -1.
        } else if key > rhs {
            1.
        } else {
            0.
        }))
    }
    fn path(&mut self, value: &Value, path: &Value) -> Js {
        let mut cur = value.clone();
        let name = self.text(path)?;
        if !name.is_empty() {
            for part in name.split('.') {
                if absent(&cur) || !self.0.has_own_value(&cur, &Value::str(part))? {
                    return Ok(Undefined);
                }
                cur = self.get(&cur, part)?;
            }
        }
        Ok(cur)
    }
    pub(super) fn extract(&mut self, value: &Value, path: &Value) -> Js {
        if !self.0.is_array_value(path)? {
            return self.path(value, path);
        }
        let mut parts = Vec::new();
        for field in self.values(path)? {
            let k = self.path(value, &field)?;
            if matches!(k, Undefined) {
                return Ok(Undefined);
            }
            parts.push(k);
        }
        Ok(self.0.make_array(parts))
    }
    pub(super) fn inject(&mut self, value: &Value, path: &Value, key: &Value) -> Js<()> {
        let Value::Str(name) = path else {
            return Err(self.err("DataError"));
        };
        let mut cur = value.clone();
        let mut parts = name.split('.').peekable();
        while let Some(part) = parts.next() {
            if cur.as_obj().is_none() {
                return Err(self.err("DataError"));
            }
            if parts.peek().is_some() && self.0.has_own_value(&cur, &Value::str(part))? {
                cur = self.get(&cur, part)?;
                continue;
            }
            let next = if parts.peek().is_none() {
                key.clone()
            } else {
                Value::Obj(self.0.new_object())
            };
            let desc = self.object();
            self.fields(
                &desc,
                &[
                    ("value", next.clone()),
                    ("writable", Bool(true)),
                    ("configurable", Bool(true)),
                    ("enumerable", Bool(true)),
                ],
            )?;
            self.call(
                "browser.defineProperty",
                &Undefined,
                &[cur, Value::str(part), desc],
            )?;
            cur = next;
        }
        Ok(())
    }
}
