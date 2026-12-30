//! Web Storage buckets live in Rust. A Lumen proxy exposes named properties.
use super::*;
use indexmap::IndexMap;
use std::path::PathBuf;

/// Directory where `localStorage` buckets persist (one JSON file per origin).
fn storage_dir() -> std::path::PathBuf {
    // Headless test runs and separate browser profiles must not share user data.
    if let Some(directory) = std::env::var_os("BROWSER_STORAGE_DIR") {
        return std::path::PathBuf::from(directory);
    }
    let base = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(".imlunahey-browser").join("localstorage")
}

/// Map a storage key (an origin like `https://example.com`) to a safe filename.
fn storage_path(key: &str) -> std::path::PathBuf {
    let safe: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = if safe.is_empty() {
        "default".to_string()
    } else {
        safe
    };
    // Truncation would merge distinct origins with long shared DNS prefixes.
    if safe.len() > 180 {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let mut filename = String::from("long-");
        for byte in Sha256::digest(key.as_bytes()) {
            write!(filename, "{byte:02x}").unwrap();
        }
        return storage_dir().join(filename + ".json");
    }
    storage_dir().join(format!("{safe}.json"))
}

#[derive(Default)]
struct Bucket {
    path: Option<PathBuf>,
    items: IndexMap<String, String>,
}

impl Bucket {
    fn load(path: PathBuf) -> Self {
        let items = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            items,
        }
    }

    fn save(&self) {
        if let Some(path) = &self.path {
            if let Ok(bytes) = serde_json::to_vec(&self.items) {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(path, bytes);
            }
        }
    }

    fn update(&mut self, key: String, value: Option<String>) {
        match value {
            Some(v) => {
                self.items.insert(key, v);
            }
            None => {
                self.items.shift_remove(&key);
            }
        }
        self.save();
    }
}

type Store = Rc<RefCell<Bucket>>;
type ResultJs = Result<Value, Value>;

fn method(ctx: &mut Ctx, store: &Store, name: &str, args: &[Value]) -> ResultJs {
    let arg = args.first().unwrap_or(&Value::Undefined);
    match name {
        "clear" => {
            let mut bucket = store.borrow_mut();
            bucket.items.clear();
            bucket.save();
        }
        "key" => {
            let index = ctx.coerce_number(arg)?;
            if index >= 0. {
                if let Some((key, _)) = store.borrow().items.get_index(index as usize) {
                    return Ok(Value::str(key));
                }
            }
            return Ok(Value::Null);
        }
        _ => {
            let key = ctx.coerce_string(arg)?.to_string();
            if name == "getItem" {
                return Ok(store
                    .borrow()
                    .items
                    .get(&key)
                    .map(Value::str)
                    .unwrap_or(Value::Null));
            }
            // Finish coercion before borrowing the bucket. toString can mutate it.
            let value = if name == "setItem" {
                Some(
                    ctx.coerce_string(args.get(1).unwrap_or(&Value::Undefined))?
                        .to_string(),
                )
            } else {
                None
            };
            store.borrow_mut().update(key, value);
        }
    }
    Ok(Value::Undefined)
}

fn trap(ctx: &mut Ctx, store: &Store, name: &str, args: &[Value]) -> ResultJs {
    if name == "ownKeys" {
        let keys = store.borrow().items.keys().map(Value::str).collect();
        return Ok(ctx.make_array(keys));
    }
    let [target, property, ..] = args else {
        return Ok(Value::Undefined);
    };
    let reflect = ctx
        .realm_value_for_host(&ctx.global_this(), "storage.reflect")
        .unwrap();
    let call = |ctx: &mut Ctx, op: &str, params: &[Value]| {
        let f = ctx.realm_value_for_host(&ctx.global_this(), op).unwrap();
        ctx.invoke(f, reflect.clone(), params)
    };
    let Value::Str(key) = property else {
        return call(ctx, name, args);
    };
    let key = key.to_string();
    if name == "deleteProperty" {
        if store.borrow().items.contains_key(&key) {
            store.borrow_mut().update(key, None);
            return Ok(Value::Bool(true));
        }
        return call(ctx, name, args);
    }
    if name != "getOwnPropertyDescriptor"
        && call(ctx, "has", &[target.clone(), property.clone()])?.boolean_value(ctx)
    {
        // Use the target as receiver so inherited methods and accessors work.
        return call(ctx, name, &args[..if name == "set" { 3 } else { 2 }]);
    }
    if name == "set" {
        let v = ctx.coerce_string(&args[2])?.to_string();
        store.borrow_mut().update(key, Some(v));
        return Ok(Value::Bool(true));
    }
    let value = store.borrow().items.get(&key).map(Value::str);
    match name {
        "has" => Ok(Value::Bool(value.is_some())),
        "getOwnPropertyDescriptor" => {
            let Some(v) = value else {
                return call(ctx, name, args);
            };
            let desc = ctx.new_object_with_proto(&Value::Null);
            ctx.member_set(&desc, "value", v)?;
            for flag in ["writable", "enumerable", "configurable"] {
                ctx.member_set(&desc, flag, Value::Bool(true))?;
            }
            Ok(desc)
        }
        _ => Ok(value.unwrap_or(Value::Undefined)),
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Result<(), Value> {
    let g = ctx.global_this();
    let location = ctx.member_get(&g, "location")?;
    let mut part = |name: &str| -> Result<String, Value> {
        let value = ctx.member_get(&location, name)?;
        Ok(ctx.coerce_string(&value)?.to_string())
    };
    let mut origin = part("origin")?;
    if origin.is_empty() || origin == "null" {
        origin = part("protocol")? + &part("pathname")?;
    }
    let api = wrappers::Interfaces::new(ctx)?;
    let ctor = api.define(ctx, "Storage", None, true)?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    let proxy = ctx.member_get(&g, "Proxy")?;
    let reflect = ctx.member_get(&g, "Reflect")?;
    ctx.set_realm_value_for_host(&g, "storage.reflect", reflect.clone());
    for name in [
        "get",
        "set",
        "has",
        "deleteProperty",
        "getOwnPropertyDescriptor",
    ] {
        let f = ctx.member_get(&reflect, name)?;
        ctx.set_realm_value_for_host(&g, name, f);
    }
    let stores = Rc::new(RefCell::new(Vec::<(&'static str, Store)>::new()));
    for (method_name, n) in [
        ("key", 1),
        ("getItem", 1),
        ("setItem", 2),
        ("removeItem", 1),
        ("clear", 0),
    ] {
        let stores = stores.clone();
        let f = ctx.new_native_fn(
            method_name,
            n,
            Rc::new(move |ctx, this, args| {
                let bucket = stores
                    .borrow()
                    .iter()
                    .find_map(|(name, bucket)| {
                        let obj = ctx.realm_value_for_host(&ctx.global_this(), name)?;
                        ctx.values_strict_equal(&this, &obj).then(|| bucket.clone())
                    })
                    .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                method(ctx, &bucket, method_name, args)
            }),
        );
        api.builtin(ctx, &proto, method_name, f)?;
    }
    for (name, bucket) in [
        ("localStorage", Bucket::load(storage_path(&origin))),
        ("sessionStorage", Bucket::default()),
    ] {
        let bucket = Rc::new(RefCell::new(bucket));
        let target = ctx.new_object_with_proto(&proto);
        let store = bucket.clone();
        let length = ctx.new_native_fn(
            "get length",
            0,
            Rc::new(move |_, _, _| Ok(Value::Num(store.borrow().items.len() as f64))),
        );
        ctx.define_accessor_value(&target, "length", Some(length), None, false);
        let handler = ctx.new_object_with_proto(&Value::Null);
        for op in [
            "get",
            "set",
            "has",
            "deleteProperty",
            "ownKeys",
            "getOwnPropertyDescriptor",
        ] {
            let store = bucket.clone();
            let f = ctx.new_native_fn(
                op,
                2,
                Rc::new(move |ctx, _, args| trap(ctx, &store, op, args)),
            );
            ctx.member_set(&handler, op, f)?;
        }
        let storage = ctx.construct_value(proxy.clone(), &[target, handler])?;
        ctx.set_realm_value_for_host(&g, name, storage.clone());
        stores.borrow_mut().push((name, bucket));
        ctx.member_set(&g, name, storage)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_gateway_origins_are_distinct() {
        let prefix = format!("https://{}", ("a".repeat(60) + ".").repeat(3));
        assert_ne!(
            storage_path(&format!("{prefix}alice.eth.example")),
            storage_path(&format!("{prefix}bob.eth.example"))
        );
    }

    #[test]
    fn prewarmed_storage_uses_the_destination_origin() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        eval_loop::prepare_environment(ctx, "about:blank").unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let origin = format!("https://prepared-{nonce}.test");
        let path = storage_path(&origin);
        std::fs::create_dir_all(storage_dir()).unwrap();
        std::fs::write(&path, r#"{"destination":"yes"}"#).unwrap();
        let bound = eval_loop::bind_page(ctx, &format!("{origin}/page"));
        std::fs::remove_file(path).unwrap();
        bound.unwrap();
        let result =
            eval_loop::eval_source(ctx, "localStorage.getItem('destination')", "storage-test");
        assert_eq!(result.value.as_deref(), Some("yes"), "{:?}", result.error);
    }
}
