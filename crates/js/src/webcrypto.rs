//! Web Crypto bindings. Only opaque key handles cross into the page. The
//! algorithm, usage checks and key bytes always come from the issuing realm.
use super::*;
use aes::cipher::{
    block_padding::Pkcs7, BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, StreamCipher,
};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use zeroize::Zeroizing;

type ResultJs = Result<Value, Value>;
const HASHES: [&str; 4] = ["SHA-1", "SHA-256", "SHA-384", "SHA-512"];

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_RANDOM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn fill_random(bytes: &mut [u8]) -> Result<(), getrandom::Error> {
    #[cfg(test)]
    if FAIL_RANDOM.get() {
        return Err(getrandom::Error::UNSUPPORTED);
    }
    getrandom::fill(bytes)
}

struct Key {
    algorithm: String,
    hash: String,
    usages: Vec<String>,
    extractable: bool,
    bytes: Zeroizing<Vec<u8>>,
}

#[derive(Default)]
struct Keys(RefCell<HashMap<usize, (lumen::embed::WeakObject, Rc<Key>)>>);

fn keys(ctx: &Ctx) -> Rc<Keys> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("crypto realm")
}
fn error(ctx: &mut Ctx, name: &str) -> Value {
    let g = ctx.global_this();
    match ctx
        .member_get(&g, "DOMException")
        .and_then(|ctor| ctx.construct_value(ctor, &[Value::str(name), Value::str(name)]))
    {
        Ok(v) | Err(v) => v,
    }
}
fn intrinsic(ctx: &Ctx, name: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), name)
        .expect("crypto intrinsic")
}
fn algorithm(ctx: &mut Ctx, value: &Value) -> Result<String, Value> {
    let v = if value.as_obj().is_some() {
        ctx.member_get(value, "name")?
    } else {
        value.clone()
    };
    Ok(ctx.coerce_string(&v)?.to_ascii_uppercase())
}
fn bytes(ctx: &mut Ctx, v: &Value) -> Result<Vec<u8>, Value> {
    if let Some(raw) = ctx.typed_array_bytes(v) {
        return Ok(raw);
    }
    let args = if ctx.is_array_buffer(v) {
        vec![v.clone()]
    } else {
        let mut fields = Vec::new();
        for name in ["crypto.buffer", "crypto.byteOffset", "crypto.byteLength"] {
            fields.push(ctx.invoke(intrinsic(ctx, name), v.clone(), &[])?);
        }
        fields
    };
    let view = ctx.construct_value(intrinsic(ctx, "crypto.u8"), &args)?;
    ctx.typed_array_bytes(&view)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected a BufferSource"))
}
fn buffer(ctx: &mut Ctx, data: &[u8]) -> ResultJs {
    let array = ctx.construct_value(
        intrinsic(ctx, "crypto.u8"),
        &[Value::Num(data.len() as f64)],
    )?;
    ctx.typed_array_set_bytes(&array, data);
    ctx.member_get(&array, "buffer")
}

fn digest(name: &str, data: &[u8]) -> Option<Vec<u8>> {
    Some(match name {
        "SHA-1" => Sha1::digest(data).to_vec(),
        "SHA-256" => Sha256::digest(data).to_vec(),
        "SHA-384" => Sha384::digest(data).to_vec(),
        "SHA-512" => Sha512::digest(data).to_vec(),
        _ => return None,
    })
}

fn mac(ctx: &mut Ctx, key: &Key, data: &[u8], signature: Option<&[u8]>) -> ResultJs {
    macro_rules! dispatch {
        ($hash:ty) => {{
            let mut m =
                Hmac::<$hash>::new_from_slice(&key.bytes).map_err(|_| error(ctx, "DataError"))?;
            m.update(data);
            if let Some(sig) = signature {
                Ok(Value::Bool(m.verify_slice(sig).is_ok()))
            } else {
                buffer(ctx, &m.finalize().into_bytes())
            }
        }};
    }
    match key.hash.as_str() {
        "SHA-1" => dispatch!(Sha1),
        "SHA-256" => dispatch!(Sha256),
        "SHA-384" => dispatch!(Sha384),
        "SHA-512" => dispatch!(Sha512),
        _ => Err(error(ctx, "NotSupportedError")),
    }
}

// Web Crypto increments only the specified low bits. Split at the wrap
// boundary so the library's full-width counter never modifies the nonce.
fn ctr_parts(iv: [u8; 16], bits: u32, len: usize) -> Option<(usize, [u8; 16])> {
    if !(1..=128).contains(&bits) {
        return None;
    }
    let mask = u128::MAX >> (128 - bits);
    let start = u128::from_be_bytes(iv);
    let blocks = len.div_ceil(16) as u128;
    if blocks.saturating_sub(1) > mask {
        return None;
    }
    let remaining = (mask - (start & mask)).saturating_add(1);
    let split = if remaining < blocks {
        remaining as usize * 16
    } else {
        len
    };
    Some((split, (start & !mask).to_be_bytes()))
}

fn cipher(ctx: &mut Ctx, key: &Key, params: &Value, mut data: Vec<u8>, encrypt: bool) -> ResultJs {
    let ctr = key.algorithm == "AES-CTR";
    let param = ctx.member_get(params, if ctr { "counter" } else { "iv" })?;
    let iv: [u8; 16] = bytes(ctx, &param)?
        .try_into()
        .map_err(|_| error(ctx, "OperationError"))?;
    let parts = if ctr {
        let length = ctx.member_get(params, "length")?;
        let bits = ctx.coerce_number(&length)?;
        Some(ctr_parts(iv, bits as u32, data.len()).ok_or_else(|| error(ctx, "OperationError"))?)
    } else {
        None
    };
    macro_rules! aes_mode {
        ($aes:ty) => {{
            if let Some((split, reset)) = parts {
                let (a, b) = data.split_at_mut(split);
                for (chunk, start) in [(a, iv), (b, reset)] {
                    if chunk.is_empty() {
                        continue;
                    }
                    let mut stream = ctr::Ctr128BE::<$aes>::new_from_slices(&key.bytes, &start)
                        .map_err(|_| error(ctx, "OperationError"))?;
                    stream
                        .try_apply_keystream(chunk)
                        .map_err(|_| error(ctx, "OperationError"))?;
                }
                buffer(ctx, &data)
            } else if encrypt {
                let c = cbc::Encryptor::<$aes>::new_from_slices(&key.bytes, &iv)
                    .map_err(|_| error(ctx, "OperationError"))?;
                buffer(ctx, &c.encrypt_padded_vec::<Pkcs7>(&data))
            } else {
                let c = cbc::Decryptor::<$aes>::new_from_slices(&key.bytes, &iv)
                    .map_err(|_| error(ctx, "OperationError"))?;
                let plain = c
                    .decrypt_padded::<Pkcs7>(&mut data)
                    .map_err(|_| error(ctx, "OperationError"))?;
                buffer(ctx, plain)
            }
        }};
    }
    match key.bytes.len() {
        16 => aes_mode!(aes::Aes128),
        24 => aes_mode!(aes::Aes192),
        32 => aes_mode!(aes::Aes256),
        _ => Err(error(ctx, "DataError")),
    }
}

fn wrap_key(ctx: &mut Ctx, key: Key, bits: usize) -> ResultJs {
    let object = ctx.new_object_with_proto(&intrinsic(ctx, "crypto.keyProto"));
    let params = Value::Obj(ctx.new_object());
    ctx.member_set(&params, "name", Value::str(&key.algorithm))?;
    ctx.member_set(&params, "length", Value::Num(bits as f64))?;
    if !key.hash.is_empty() {
        let hash = Value::Obj(ctx.new_object());
        ctx.member_set(&hash, "name", Value::str(&key.hash))?;
        ctx.member_set(&params, "hash", hash)?;
    }
    let usages = ctx.make_array(key.usages.iter().map(Value::str).collect());
    for (name, value) in [("algorithm", params), ("usages", usages)] {
        wrappers::hidden(ctx, &object, name, value)?;
    }
    let extractable = key.extractable;
    for (name, v) in [
        ("type", Value::str("secret")),
        ("extractable", Value::Bool(extractable)),
    ] {
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |_, _, _| Ok(v.clone())),
        );
        ctx.define_accessor_value(&object, name, Some(get), None, true);
    }
    let addr = ctx.object_addr(&object).unwrap();
    let weak = lumen::embed::WeakObject::new(&object).unwrap();
    let store = keys(ctx);
    let mut map = store.0.borrow_mut();
    if map.len() >= map.capacity() {
        map.retain(|_, (handle, _)| handle.upgrade().is_some());
    }
    map.insert(addr, (weak, Rc::new(key)));
    Ok(object)
}

fn get_key(ctx: &mut Ctx, object: &Value) -> Result<Rc<Key>, Value> {
    ctx.object_addr(object)
        .and_then(|addr| {
            let store = keys(ctx);
            let map = store.0.borrow();
            let (handle, key) = map.get(&addr)?;
            handle.upgrade()?;
            Some(key.clone())
        })
        .ok_or_else(|| ctx.make_error("TypeError", "Expected a CryptoKey"))
}

fn supported(op: &str, alg: &str) -> bool {
    match op {
        "digest" => HASHES.contains(&alg),
        "sign" | "verify" => alg == "HMAC",
        "encrypt" | "decrypt" => matches!(alg, "AES-CBC" | "AES-CTR"),
        "importkey" | "exportkey" | "generatekey" => matches!(alg, "HMAC" | "AES-CBC" | "AES-CTR"),
        _ => false,
    }
}

fn new_key(ctx: &mut Ctx, args: &[Value], import: bool) -> ResultJs {
    let start = if import { 2 } else { 0 };
    let alg = &args[start];
    let name = algorithm(ctx, alg)?;
    if !supported("importkey", &name) {
        return Err(error(ctx, "NotSupportedError"));
    }
    let hmac = name == "HMAC";
    let hash = if hmac {
        let hash = ctx.member_get(alg, "hash")?;
        let name = algorithm(ctx, &hash)?;
        if !HASHES.contains(&name.as_str()) {
            return Err(error(ctx, "NotSupportedError"));
        }
        name
    } else {
        String::new()
    };
    let extractable = args[start + 1].boolean_value(ctx);
    let list = &args[start + 2];
    let count = ctx
        .member_get(list, "length")?
        .as_num_opt()
        .unwrap_or_default();
    if !(1.0..=65536.).contains(&count) {
        return Err(error(ctx, "SyntaxError"));
    }
    let mut usages = Vec::new();
    for i in 0..count as usize {
        let usage = ctx.member_get(list, &i.to_string())?;
        let usage = ctx.coerce_string(&usage)?.to_string();
        let valid = if hmac {
            matches!(usage.as_str(), "sign" | "verify")
        } else {
            matches!(
                usage.as_str(),
                "encrypt" | "decrypt" | "wrapKey" | "unwrapKey"
            )
        };
        if !valid {
            return Err(error(ctx, "SyntaxError"));
        }
        usages.push(usage);
    }
    let (data, bits) = if import {
        let data = Zeroizing::new(bytes(ctx, &args[1])?);
        let bits = data.len() * 8;
        if bits == 0 || (!hmac && !matches!(bits, 128 | 192 | 256)) {
            return Err(error(ctx, "DataError"));
        }
        (data, bits)
    } else {
        let length = ctx.member_get(alg, "length")?;
        let bits = if matches!(length, Value::Undefined) {
            if !hmac {
                256
            } else if matches!(hash.as_str(), "SHA-384" | "SHA-512") {
                1024
            } else {
                512
            }
        } else {
            ctx.coerce_number(&length)? as usize
        };
        if !(1..=524288).contains(&bits) || (!hmac && !matches!(bits, 128 | 192 | 256)) {
            return Err(error(ctx, "OperationError"));
        }
        let mut data = Zeroizing::new(vec![0; bits.div_ceil(8)]);
        fill_random(&mut data).map_err(|_| error(ctx, "OperationError"))?;
        if bits % 8 != 0 {
            *data.last_mut().unwrap() &= 0xff << (8 - bits % 8);
        }
        (data, bits)
    };
    wrap_key(
        ctx,
        Key {
            algorithm: name,
            hash,
            usages,
            bytes: data,
            extractable,
        },
        bits,
    )
}

fn operate(ctx: &mut Ctx, op: &str, args: &[Value]) -> ResultJs {
    if matches!(op, "importKey" | "exportKey") && !matches!(&args[0],Value::Str(s) if &**s=="raw") {
        return Err(error(ctx, "NotSupportedError"));
    }
    match op {
        "importKey" | "generateKey" => return new_key(ctx, args, op == "importKey"),
        "exportKey" => {
            let key = get_key(ctx, &args[1])?;
            if !key.extractable {
                return Err(error(ctx, "InvalidAccessError"));
            }
            return buffer(ctx, &key.bytes);
        }
        _ => (),
    }
    let alg = algorithm(ctx, &args[0])?;
    if !supported(op, &alg) {
        return Err(error(ctx, "NotSupportedError"));
    }
    if op == "digest" {
        let data = bytes(ctx, &args[1])?;
        let hash = digest(&alg, &data).ok_or_else(|| error(ctx, "NotSupportedError"))?;
        return buffer(ctx, &hash);
    }
    let key = get_key(ctx, &args[1])?;
    if key.algorithm != alg || !key.usages.iter().any(|usage| usage == op) {
        return Err(error(ctx, "InvalidAccessError"));
    }
    let data = bytes(ctx, &args[2])?;
    match op {
        "sign" => mac(ctx, &key, &data, None),
        "verify" => {
            let message = bytes(ctx, &args[3])?;
            mac(ctx, &key, &message, Some(&data))
        }
        _ => cipher(ctx, &key, &args[0], data, op == "encrypt"),
    }
}

fn random(ctx: &mut Ctx, uuid: bool, args: &[Value]) -> ResultJs {
    let target = args.first().unwrap_or(&Value::Undefined);
    let len = if uuid {
        16
    } else {
        match ctx.typed_array_raw(target) {
            Some((0..=6 | 9 | 10, len, _)) if len <= 65536 => len,
            Some((0..=6 | 9 | 10, _, _)) => return Err(error(ctx, "QuotaExceededError")),
            _ => return Err(error(ctx, "TypeMismatchError")),
        }
    };
    let mut data = vec![0; len];
    fill_random(&mut data).map_err(|_| error(ctx, "OperationError"))?;
    if uuid {
        data[6] = data[6] & 15 | 64;
        data[8] = data[8] & 63 | 128;
        let mut result = String::with_capacity(36);
        for (i, byte) in data.iter().enumerate() {
            use std::fmt::Write;
            if matches!(i, 4 | 6 | 8 | 10) {
                result.push('-')
            }
            write!(result, "{byte:02x}").unwrap();
        }
        return Ok(Value::str(result));
    }
    if !ctx.typed_array_set_bytes(target, &data) {
        return Err(error(ctx, "OperationError"));
    }
    Ok(target.clone())
}

pub(super) fn install(ctx: &mut Ctx) -> Result<(), Value> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    for name in ["Crypto", "CryptoKey", "SubtleCrypto"] {
        api.install(ctx, name, None, true)?;
    }
    let mut proto = |name: &str| -> ResultJs {
        let ctor = ctx.member_get(&g, name)?;
        ctx.member_get(&ctor, "prototype")
    };
    let crypto_proto = proto("Crypto")?;
    let subtle_proto = proto("SubtleCrypto")?;
    let key_proto = proto("CryptoKey")?;
    let data_view = proto("DataView")?;
    let object = ctx.member_get(&g, "Object")?;
    let descriptor = ctx.member_get(&object, "getOwnPropertyDescriptor")?;
    for (key, name) in [
        ("crypto.buffer", "buffer"),
        ("crypto.byteOffset", "byteOffset"),
        ("crypto.byteLength", "byteLength"),
    ] {
        let desc = ctx.invoke(
            descriptor.clone(),
            object.clone(),
            &[data_view.clone(), Value::str(name)],
        )?;
        let getter = ctx.member_get(&desc, "get")?;
        ctx.set_realm_value_for_host(&g, key, getter);
    }
    let crypto = ctx.new_object_with_proto(&crypto_proto);
    let subtle = ctx.new_object_with_proto(&subtle_proto);
    api.builtin(ctx, &g, "crypto", crypto.clone())?;
    api.builtin(ctx, &crypto, "subtle", subtle)?;
    ctx.set_realm_resource_for_host(&g, Rc::new(Keys::default()));
    ctx.set_realm_value_for_host(&g, "crypto.keyProto", key_proto);
    for (key, name) in [("crypto.u8", "Uint8Array"), ("crypto.promise", "Promise")] {
        let value = ctx.member_get(&g, name)?;
        ctx.set_realm_value_for_host(&g, key, value);
    }
    for (key, name) in [("crypto.resolve", "resolve"), ("crypto.reject", "reject")] {
        let value = ctx.member_get(&intrinsic(ctx, "crypto.promise"), name)?;
        ctx.set_realm_value_for_host(&g, key, value);
    }
    for (name, uuid) in [("getRandomValues", false), ("randomUUID", true)] {
        let f = ctx.new_native_fn(
            name,
            usize::from(!uuid),
            Rc::new(move |ctx, _, args| random(ctx, uuid, args)),
        );
        api.builtin(ctx, &crypto_proto, name, f)?;
    }
    let supports = ctx.new_native_fn(
        "supports",
        2,
        Rc::new(|ctx, _, args| {
            let [op, alg, ..] = args else {
                return Ok(Value::Bool(false));
            };
            let name = algorithm(ctx, alg)?;
            Ok(Value::Bool(supported(
                &ctx.coerce_string(op)?.to_ascii_lowercase(),
                &name,
            )))
        }),
    );
    let constructor = ctx.member_get(&g, "SubtleCrypto")?;
    api.builtin(ctx, &constructor, "supports", supports.clone())?;
    api.builtin(ctx, &subtle_proto, "supports", supports)?;
    for (op, count) in [
        ("digest", 2),
        ("importKey", 5),
        ("exportKey", 2),
        ("generateKey", 3),
        ("encrypt", 3),
        ("decrypt", 3),
        ("sign", 3),
        ("verify", 4),
    ] {
        let f = ctx.new_native_fn(
            op,
            count,
            Rc::new(move |ctx, _, args| {
                let result = if args.len() < count {
                    Err(ctx.make_error("TypeError", "Missing required argument"))
                } else {
                    operate(ctx, op, args)
                };
                let (name, value) = match result {
                    Ok(v) => ("crypto.resolve", v),
                    Err(e) => ("crypto.reject", e),
                };
                ctx.invoke(
                    intrinsic(ctx, name),
                    intrinsic(ctx, "crypto.promise"),
                    &[value],
                )
            }),
        );
        api.builtin(ctx, &subtle_proto, op, f)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ctr_parts;

    #[test]
    fn counter_wrap_does_not_change_nonce_or_reuse_blocks() {
        let mut reset = [255; 16];
        reset[15] = 0xf8;
        assert_eq!(ctr_parts([255; 16], 3, 128), Some((16, reset)));
        assert_eq!(ctr_parts([255; 16], 3, 129), None);
        assert_eq!(ctr_parts([0; 16], 128, 17), Some((17, [0; 16])));
        assert_eq!(ctr_parts([0; 16], 0, 1), None);
    }
}
