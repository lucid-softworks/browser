//! Native URL and URLSearchParams bindings. Both objects share one Rust
//! record. The URL keeps its searchParams wrapper alive on the traced heap.
use super::*;
use indexmap::IndexMap;
use lumen::embed::WeakObject;
use std::cell::Cell;
use wurl::Url;
use Value::{Bool, Null, Num, Undefined};

type Js<T = Value> = Result<T, Value>;
type Pairs = Vec<(String, String)>;
type Shared = Rc<RefCell<Record>>;
struct Record {
    url: Option<Url>,
    pairs: Pairs,
}
struct Handle {
    object: WeakObject,
    is_url: bool,
    data: Shared,
}
#[derive(Default)]
struct Handles(RefCell<HashMap<usize, Handle>>);
fn handles(ctx: &Ctx) -> Rc<Handles> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("URL realm")
}
fn root(ctx: &Ctx, key: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), key)
        .expect("URL intrinsic")
}
fn attach(ctx: &mut Ctx, obj: &Value, is_url: bool, data: Shared) {
    let all = handles(ctx);
    let mut map = all.0.borrow_mut();
    if map.len() >= map.capacity() {
        map.retain(|_, h| h.object.upgrade().is_some());
    }
    let addr = ctx.object_addr(obj).unwrap();
    map.insert(
        addr,
        Handle {
            object: WeakObject::new(obj).unwrap(),
            is_url,
            data,
        },
    );
}
fn state(ctx: &mut Ctx, obj: &Value, is_url: bool) -> Js<Shared> {
    let all = handles(ctx);
    let map = all.0.borrow();
    ctx.object_addr(obj)
        .and_then(|id| map.get(&id))
        .filter(|h| h.is_url == is_url && h.object.upgrade().is_some())
        .map(|h| h.data.clone())
        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))
}
fn usv(ctx: &mut Ctx, v: &Value) -> Js<String> {
    Ok(primitives::decode_lumen_string(&ctx.coerce_string(v)?))
}

pub(super) fn parse_pairs(query: &str) -> Pairs {
    let decode = |s: &str| primitives::percent_decode_str(&s.replace('+', " "));
    query
        .strip_prefix('?')
        .unwrap_or(query)
        .split('&')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let (k, v) = s.split_once('=').unwrap_or((s, ""));
            (decode(k), decode(v))
        })
        .collect()
}
fn serialize(pairs: &Pairs) -> String {
    fn encode(out: &mut String, s: &str) {
        const HEX: &[u8] = b"0123456789ABCDEF";
        for b in s.bytes() {
            match b {
                b' ' => out.push('+'),
                b'*' | b'-' | b'.' | b'_' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {
                    out.push(b as char)
                }
                _ => {
                    out.push('%');
                    out.push(HEX[(b >> 4) as usize] as char);
                    out.push(HEX[(b & 15) as usize] as char);
                }
            }
        }
    }
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        encode(&mut out, k);
        out.push('=');
        encode(&mut out, v);
    }
    out
}

pub(crate) fn iterable(ctx: &mut Ctx, obj: &Value) -> Js<Option<Value>> {
    if obj.as_obj().is_none() {
        return Ok(None);
    }
    let f = ctx.invoke(
        root(ctx, "url.reflectGet"),
        Undefined,
        &[obj.clone(), root(ctx, "url.iterator")],
    )?;
    if matches!(f, Null | Undefined) {
        return Ok(None);
    }
    ctx.invoke(f, obj.clone(), &[]).map(Some)
}
pub(crate) fn next(ctx: &mut Ctx, it: &Value) -> Js<Option<Value>> {
    let f = ctx.member_get(it, "next")?;
    let step = ctx.invoke(f, it.clone(), &[])?;
    if step.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected an iterator result"));
    }
    if ctx.member_get(&step, "done")?.boolean_value(ctx) {
        Ok(None)
    } else {
        ctx.member_get(&step, "value").map(Some)
    }
}
fn initialize(ctx: &mut Ctx, init: &Value) -> Js<Pairs> {
    if matches!(init, Null | Undefined) {
        return Ok(vec![]);
    }
    if init.as_obj().is_none() {
        return Ok(parse_pairs(&usv(ctx, init)?));
    }
    if let Some(it) = iterable(ctx, init)? {
        let mut pairs = Vec::new();
        while let Some(entry) = next(ctx, &it)? {
            let invalid =
                |ctx: &mut Ctx| ctx.make_error("TypeError", "Expected a two-element sequence");
            let pair = iterable(ctx, &entry)?.ok_or_else(|| invalid(ctx))?;
            let k = next(ctx, &pair)?.ok_or_else(|| invalid(ctx))?;
            let v = next(ctx, &pair)?.ok_or_else(|| invalid(ctx))?;
            if next(ctx, &pair)?.is_some() {
                return Err(invalid(ctx));
            }
            pairs.push((usv(ctx, &k)?, usv(ctx, &v)?));
        }
        return Ok(pairs);
    }
    let keys = ctx.invoke(root(ctx, "url.keys"), Undefined, std::slice::from_ref(init))?;
    let n = ctx
        .member_get(&keys, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    let mut record = IndexMap::new();
    for i in 0..n {
        let key = ctx.member_get(&keys, &i.to_string())?;
        let value = ctx.invoke(
            root(ctx, "url.reflectGet"),
            Undefined,
            &[init.clone(), key.clone()],
        )?;
        record.insert(usv(ctx, &key)?, usv(ctx, &value)?);
    }
    Ok(record.into_iter().collect())
}
fn define(ctx: &mut Ctx, obj: &Value, name: Value, value: Value, enumerable: bool) -> Js<()> {
    let desc = ctx.new_object_with_proto(&Null);
    for (k, v) in [
        ("value", value),
        ("enumerable", Bool(enumerable)),
        ("configurable", Bool(true)),
        ("writable", Bool(true)),
    ] {
        ctx.member_set(&desc, k, v)?;
    }
    ctx.invoke(
        root(ctx, "browser.defineProperty"),
        Undefined,
        &[obj.clone(), name, desc],
    )?;
    Ok(())
}
fn iterator(ctx: &mut Ctx, data: Shared, op: &'static str) -> Js {
    let it = Value::Obj(ctx.new_object());
    let pos = Cell::new(0usize);
    let next = ctx.new_native_fn(
        "next",
        0,
        Rc::new(move |ctx, _, _| {
            let step = Value::Obj(ctx.new_object());
            let pair = data.borrow().pairs.get(pos.get()).cloned();
            let value = if let Some((k, v)) = pair {
                pos.set(pos.get() + 1);
                let key = js_str(ctx, &k);
                let value = js_str(ctx, &v);
                match op {
                    "keys" => key,
                    "values" => value,
                    _ => ctx.make_array(vec![key, value]),
                }
            } else {
                pos.set(usize::MAX);
                Undefined
            };
            ctx.member_set(&step, "done", Bool(matches!(value, Undefined)))?;
            ctx.member_set(&step, "value", value)?;
            Ok(step)
        }),
    );
    ctx.member_set(&it, "next", next)?;
    let identity = ctx.new_native_fn("[Symbol.iterator]", 0, Rc::new(|_, this, _| Ok(this)));
    define(ctx, &it, root(ctx, "url.iterator"), identity, false)?;
    Ok(it)
}
fn params(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let data = state(ctx, &obj, false)?;
    match op {
        "keys" | "entries" | "values" => return iterator(ctx, data, op),
        "size" => return Ok(Num(data.borrow().pairs.len() as f64)),
        "toString" => return Ok(Value::str(serialize(&data.borrow().pairs))),
        "forEach" => {
            if !args[0].is_callable() {
                return Err(ctx.make_error("TypeError", "Expected a callback"));
            }
            let receiver = args.get(1).cloned().unwrap_or(Undefined);
            let mut i = 0;
            loop {
                let pair = data.borrow().pairs.get(i).cloned();
                let Some((k, v)) = pair else { break };
                let items = [js_str(ctx, &v), js_str(ctx, &k), obj.clone()];
                ctx.invoke(args[0].clone(), receiver.clone(), &items)?;
                i += 1;
            }
            return Ok(Undefined);
        }
        _ => (),
    }
    // Coercion can run page code, including another mutation on these params.
    let key = if op == "sort" {
        String::new()
    } else {
        usv(ctx, &args[0])?
    };
    let value = match op {
        "append" | "set" => Some(usv(ctx, &args[1])?),
        "has" | "delete" => args
            .get(1)
            .filter(|v| !matches!(v, Undefined))
            .map(|v| usv(ctx, v))
            .transpose()?,
        _ => None,
    };
    let mut record = data.borrow_mut();
    let pairs = &mut record.pairs;
    let matches = |(k, v): &(String, String)| k == &key && value.as_ref().is_none_or(|s| s == v);
    match op {
        "get" => {
            return Ok(pairs
                .iter()
                .find(|p| matches(p))
                .map_or(Null, |(_, v)| js_str(ctx, v)))
        }
        "getAll" => {
            let items = pairs
                .iter()
                .filter(|p| matches(p))
                .map(|(_, v)| js_str(ctx, v))
                .collect();
            return Ok(ctx.make_array(items));
        }
        "has" => return Ok(Bool(pairs.iter().any(matches))),
        "delete" => pairs.retain(|p| !matches(p)),
        "append" => pairs.push((key, value.unwrap())),
        "set" => {
            let mut new = value;
            pairs.retain_mut(|(k, v)| {
                if *k != key {
                    return true;
                }
                if let Some(s) = new.take() {
                    *v = s;
                    true
                } else {
                    false
                }
            });
            if let Some(s) = new {
                pairs.push((key, s));
            }
        }
        "sort" => pairs.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16())),
        _ => unreachable!(),
    }
    if record.url.is_some() {
        let query = serialize(&record.pairs);
        if let Some(url) = record.url.as_mut() {
            url.set("search", &query);
        }
    }
    Ok(Undefined)
}

const FIELDS: [&str; 11] = [
    "href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search",
    "hash", "origin",
];

pub(super) fn component(u: &Url, name: &str) -> String {
    match name {
        "href" | "toString" | "toJSON" => u.href(),
        "protocol" => format!("{}:", u.scheme()),
        "username" => u.username().into(),
        "password" => u.password().into(),
        "host" => u.host_str(),
        "hostname" => u.hostname(),
        "port" => u.port_str(),
        "pathname" => u.path_str(),
        "search" => u.query_str(),
        "hash" => u.fragment_str(),
        "origin" => u.origin(),
        _ => unreachable!(),
    }
}
pub(super) fn valid(ctx: &mut Ctx, args: &[Value]) -> Js<bool> {
    Ok(parse(ctx, args, true)?.is_some())
}
pub(super) fn parse(ctx: &mut Ctx, args: &[Value], document: bool) -> Js<Option<Url>> {
    let Some(input) = args.first() else {
        return Err(ctx.make_error("TypeError", "Expected a URL"));
    };
    let input = if document && matches!(input, Null | Undefined) {
        String::new()
    } else {
        usv(ctx, input)?
    };
    let base = match args.get(1) {
        Some(Null | Undefined) | None => None,
        Some(v) => {
            let base = if document && v.as_obj().is_some() {
                ctx.member_get(v, "href")?
            } else {
                v.clone()
            };
            let Ok(url) = Url::parse(&usv(ctx, &base)?) else {
                return Ok(None);
            };
            Some(url)
        }
    };
    if document {
        if let Value::Str(enc) = host_get(ctx, "__documentCharset") {
            return Ok(Url::parse_in_document(&input, base.as_ref(), &enc).ok());
        }
    }
    Ok(match base {
        Some(b) => Url::parse_with_base(&input, &b),
        None => Url::parse(&input),
    }
    .ok())
}

// Location and hyperlink reflection need a snapshot of all components.
// Build it directly instead of serializing a URL through JSON and reparsing.
fn update(url: &mut Url, key: &str, v: &str) -> bool {
    if key == "href" {
        let Ok(parsed) = Url::parse(v) else {
            return false;
        };
        *url = parsed;
    } else {
        url.set(key, v);
    }
    true
}

fn url_record(url: Url) -> Shared {
    let pairs = parse_pairs(&url.query_str());
    Rc::new(RefCell::new(Record {
        url: Some(url),
        pairs,
    }))
}

fn parse_static(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let url = parse(ctx, args, false)?;
    if op == "canParse" {
        return Ok(Bool(url.is_some()));
    }
    let Some(url) = url else { return Ok(Null) };
    let obj = ctx.new_object_with_proto(&root(ctx, "url.proto"));
    attach(ctx, &obj, true, url_record(url));
    Ok(obj)
}
fn get(ctx: &mut Ctx, obj: Value, field: &str) -> Js {
    let data = state(ctx, &obj, true)?;
    if field == "searchParams" {
        let cache = root(ctx, "url.cache");
        let saved = ctx.invoke(
            root(ctx, "url.get"),
            cache.clone(),
            std::slice::from_ref(&obj),
        )?;
        if !matches!(saved, Undefined) {
            return Ok(saved);
        }
        let params = ctx.new_object_with_proto(&root(ctx, "params.proto"));
        attach(ctx, &params, false, data);
        ctx.invoke(root(ctx, "url.set"), cache, &[obj, params.clone()])?;
        return Ok(params);
    }
    let value = component(data.borrow().url.as_ref().unwrap(), field);
    Ok(js_str(ctx, &value))
}
fn set(ctx: &mut Ctx, obj: Value, field: &str, v: &Value) -> Js {
    let data = state(ctx, &obj, true)?;
    let value = usv(ctx, v)?;
    let mut record = data.borrow_mut();
    let url = record.url.as_mut().unwrap();
    if !update(url, field, &value) {
        return Err(ctx.make_error("TypeError", "Invalid URL"));
    }
    if matches!(field, "search" | "href") {
        record.pairs = parse_pairs(&url.query_str());
    }
    Ok(Undefined)
}
fn blob(ctx: &mut Ctx, args: &[Value]) -> Js {
    if let Some(obj) = args.first().filter(|v| v.as_obj().is_some()) {
        if let Some(url) = environment::mse::url(ctx, obj)? {
            return Ok(url);
        }
        let bytes = ctx.member_get(obj, "__blobBytes")?;
        if bytes.as_obj().is_some() {
            let data = if let Some(bytes) = ctx.typed_array_bytes(&bytes) {
                bytes
            } else {
                if !ctx.is_array_value(&bytes)? {
                    return Err(ctx.make_error("TypeError", "Invalid Blob data"));
                }
                let n = ctx
                    .member_get(&bytes, "length")?
                    .as_num_opt()
                    .unwrap_or_default();
                if !(0.0..=u32::MAX as f64).contains(&n) {
                    return Err(ctx.make_error("TypeError", "Invalid Blob length"));
                }
                let n = n as usize;
                let mut data = Vec::new();
                for i in 0..n {
                    let v = ctx.member_get(&bytes, &i.to_string())?;
                    data.push(ctx.coerce_number(&v)? as u8);
                }
                data
            };
            let mime = ctx.member_get(obj, "type")?;
            let mime = match &mime {
                Value::Str(s) => &**s,
                _ => "application/octet-stream",
            };
            // Classic workers are also constructed from untyped text Blobs.
            // Keep the data URL path for binary and other typed resources.
            let essence = mime
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if matches!(
                essence.as_str(),
                "text/javascript"
                    | "application/javascript"
                    | "text/ecmascript"
                    | "application/ecmascript"
            ) || (mime.is_empty() && std::str::from_utf8(&data).is_ok())
            {
                let source = String::from_utf8_lossy(&data).into_owned();
                return worker::object_url(
                    ctx,
                    worker::ObjectUrlData::Script {
                        source,
                        javascript_mime: !mime.is_empty(),
                    },
                );
            }
            if essence == "text/html" {
                return worker::object_url(
                    ctx,
                    worker::ObjectUrlData::Html {
                        bytes: data,
                        mime: mime.to_owned(),
                    },
                );
            }
            let mime = if mime.is_empty() {
                "application/octet-stream"
            } else {
                mime
            };
            return Ok(Value::str(format!(
                "data:{mime};base64,{}",
                primitives::base64_encode(&data)
            )));
        }
    }
    Ok(Value::str("blob:null/0"))
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    ctx.set_realm_resource_for_host(&g, Rc::new(Handles::default()));
    let weak = ctx.member_get(&g, "WeakMap")?;
    let proto = ctx.member_get(&weak, "prototype")?;
    let cache = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "url.cache", cache);
    for (key, obj, field) in [
        ("url.keys", "Object", "keys"),
        ("url.reflectGet", "Reflect", "get"),
        ("url.iterator", "Symbol", "iterator"),
        ("url.get", "", "get"),
        ("url.set", "", "set"),
    ] {
        let obj = if obj.is_empty() {
            proto.clone()
        } else {
            ctx.member_get(&g, obj)?
        };
        let f = ctx.member_get(&obj, field)?;
        ctx.set_realm_value_for_host(&g, key, f);
    }
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, key, n) in [
        ("URL", "url.proto", 1),
        ("URLSearchParams", "params.proto", 0),
    ] {
        // Store native state on the receiver allocated from new.target, including
        // when a derived class delegates to the platform constructor via super().
        let ctor = environment::constructor(ctx, name, n, move |ctx, obj, args| {
            let record = if name == "URL" {
                let url = parse(ctx, args, false)?
                    .ok_or_else(|| ctx.make_error("TypeError", "Invalid URL"))?;
                url_record(url)
            } else {
                let pairs = initialize(ctx, args.first().unwrap_or(&Undefined))?;
                Rc::new(RefCell::new(Record { url: None, pairs }))
            };
            attach(ctx, obj, name == "URL", record);
            Ok(Undefined)
        })?;
        let prototype = ctx.member_get(&ctor, "prototype")?;
        api.builtin(ctx, &g, name, ctor.clone())?;
        api.define(ctx, name, None, false)?;
        ctx.set_realm_value_for_host(&g, key, prototype);
    }
    let url_ctor = ctx.member_get(&g, "URL")?;
    api.builtin(ctx, &g, "webkitURL", url_ctor.clone())?;
    let url = root(ctx, "url.proto");
    for key in FIELDS.into_iter().chain(["searchParams"]) {
        let getter = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, this, _| get(ctx, this, key)),
        );
        let setter = (!matches!(key, "origin" | "searchParams")).then(|| {
            ctx.new_native_fn(
                &format!("set {key}"),
                1,
                Rc::new(move |ctx, this, args| {
                    set(ctx, this, key, args.first().unwrap_or(&Undefined))
                }),
            )
        });
        ctx.define_accessor_value(&url, key, Some(getter), setter, true);
    }
    for key in ["toString", "toJSON"] {
        let f = ctx.new_native_fn(key, 0, Rc::new(move |ctx, this, _| get(ctx, this, key)));
        define(ctx, &url, Value::str(key), f, true)?;
    }
    for key in ["parse", "canParse", "createObjectURL", "revokeObjectURL"] {
        let f = ctx.new_native_fn(
            key,
            1,
            Rc::new(move |ctx, _, args| match key {
                "createObjectURL" => blob(ctx, args),
                "revokeObjectURL" => {
                    let url = ctx.coerce_string(args.first().unwrap_or(&Undefined))?;
                    worker::revoke_object_url(ctx, &url);
                    environment::mse::revoke(ctx, &[Value::str(url)])
                }
                _ => parse_static(ctx, key, args),
            }),
        );
        define(ctx, &url_ctor, Value::str(key), f, true)?;
    }
    let sp = root(ctx, "params.proto");
    for (op, n) in [
        ("append", 2),
        ("set", 2),
        ("get", 1),
        ("getAll", 1),
        ("has", 1),
        ("delete", 1),
        ("forEach", 1),
        ("sort", 0),
        ("keys", 0),
        ("entries", 0),
        ("values", 0),
        ("toString", 0),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, this, args| {
                if args.len() < n {
                    return Err(ctx.make_error("TypeError", "Missing required argument"));
                }
                params(ctx, this, op, args)
            }),
        );
        if op == "entries" {
            define(ctx, &sp, root(ctx, "url.iterator"), f.clone(), false)?;
        }
        define(ctx, &sp, Value::str(op), f, true)?;
    }
    let size = ctx.new_native_fn(
        "get size",
        0,
        Rc::new(|ctx, this, args| params(ctx, this, "size", args)),
    );
    ctx.define_accessor_value(&sp, "size", Some(size), None, true);
    Ok(())
}
