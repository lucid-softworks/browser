//! WebAuthn ceremonies. Only owned request/response bytes cross the worker
//! boundary. The relying party is scoped to the URL supplied at page binding.
use super::*;
use crate::encoding::bytes;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::passkeys::{Outcome, Registration, Request, Response, DENIED, PROVIDER, UNSUPPORTED};
struct Client {
    url: wurl::Url,
    pending: RefCell<Option<Pending>>,
}

struct Pending {
    result: Receiver<(Vec<u8>, Outcome)>,
    _cancel: mpsc::Sender<()>,
    deadline: std::time::Instant,
}

fn encode(bytes: &[u8]) -> String {
    primitives::base64_encode(bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn valid_rp(host: &str, rp: &str) -> bool {
    !rp.is_empty()
        && rp.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && host.parse::<std::net::IpAddr>().is_err()
        && (rp == host
            || (host.strip_suffix(rp).is_some_and(|s| s.ends_with('.'))
                && psl::domain_str(rp).is_some()))
}

fn string(ctx: &mut Ctx, obj: &Value, key: &str, default: Option<&str>) -> Js<String> {
    let v = ctx.member_get(obj, key)?;
    if matches!(v, Undefined) {
        return default
            .map(str::to_owned)
            .ok_or_else(|| ctx.make_error("TypeError", format!("Missing {key}")));
    }
    Ok(ctx.coerce_string(&v)?.to_string())
}
fn binary(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<Vec<u8>> {
    let v = ctx.member_get(obj, key)?;
    bytes(ctx, &v)
}
fn list(ctx: &mut Ctx, obj: &Value, key: &str, required: bool) -> Js<Vec<Value>> {
    let v = ctx.member_get(obj, key)?;
    if !required && matches!(v, Undefined) {
        return Ok(vec![]);
    }
    let length = number(ctx, &v, "length")?;
    if !ctx.is_array_value(&v)? || !(0.0..=1024.0).contains(&length) {
        return Err(ctx.make_error("TypeError", "Invalid credential list"));
    }
    (0..length as usize)
        .map(|i| ctx.member_get(&v, &i.to_string()))
        .collect()
}

fn decode_field(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<()> {
    let input = string(ctx, obj, key, None)?;
    let bytes = primitives::base64_decode(&input.replace('-', "+").replace('_', "/"))
        .filter(|v| encode(v) == input)
        .ok_or_else(|| exception(ctx, "EncodingError", "Invalid base64url value"))?;
    let value = webcrypto::buffer(ctx, &bytes)?;
    ctx.member_set(obj, key, value)?;
    Ok(())
}

fn parse_json(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    let options = clone::clone(ctx, Undefined, args.get(..1).unwrap_or_default())?;
    decode_field(ctx, &options, "challenge")?;
    let descriptors = if op == "parseCreationOptionsFromJSON" {
        let user = ctx.member_get(&options, "user")?;
        decode_field(ctx, &user, "id")?;
        "excludeCredentials"
    } else {
        "allowCredentials"
    };
    for descriptor in list(ctx, &options, descriptors, false)? {
        decode_field(ctx, &descriptor, "id")?;
    }
    Ok(options)
}

fn parse(ctx: &mut Ctx, url: &wurl::Url, opts: &Value, create: bool) -> Js<Request> {
    if !matches!(
        string(ctx, opts, "mediation", Some("optional"))?.as_str(),
        "optional" | "required"
    ) {
        return Err(exception(ctx, DENIED, "Interactive mediation required"));
    }
    let pk = ctx.member_get(opts, "publicKey")?;
    if pk.as_obj().is_none() {
        return Err(exception(ctx, UNSUPPORTED, "Expected publicKey options"));
    }
    let host = url.hostname();
    let entity = if create {
        ctx.member_get(&pk, "rp")?
    } else {
        pk.clone()
    };
    let rp = string(
        ctx,
        &entity,
        if create { "id" } else { "rpId" },
        Some(&host),
    )?
    .to_ascii_lowercase();
    if !valid_rp(&host, &rp) {
        return Err(exception(ctx, "SecurityError", "Invalid relying party"));
    }
    let challenge = binary(ctx, &pk, "challenge")?;
    let origin = url.origin();
    let kind = if create {
        "webauthn.create"
    } else {
        "webauthn.get"
    };
    // Keep the required CollectedClientData prefix in specification order.
    let client = format!(
        r#"{{"type":"{kind}","challenge":"{}","origin":{},"crossOrigin":false}}"#,
        encode(&challenge),
        serde_json::to_string(&origin).unwrap()
    )
    .into_bytes();
    let timeout = match ctx.member_get(&pk, "timeout")? {
        Undefined => 60000,
        v => (ctx.coerce_number(&v)? as u32).clamp(1000, 120000),
    };
    let mut ids = vec![];
    for descriptor in list(
        ctx,
        &pk,
        if create {
            "excludeCredentials"
        } else {
            "allowCredentials"
        },
        false,
    )? {
        if string(ctx, &descriptor, "type", None)? != "public-key" {
            return Err(exception(ctx, UNSUPPORTED, "Unknown credential type"));
        }
        let id = binary(ctx, &descriptor, "id")?;
        if id.is_empty() || id.len() > 1023 {
            return Err(exception(ctx, DENIED, "Invalid credential ID"));
        }
        ids.push(id);
    }
    let selection = if create {
        let v = ctx.member_get(&pk, "authenticatorSelection")?;
        dictionary(ctx, &v)?
    } else {
        pk.clone()
    };
    let verification = string(ctx, &selection, "userVerification", Some("preferred"))?;
    let registration = if create {
        let user = ctx.member_get(&pk, "user")?;
        let user_id = binary(ctx, &user, "id")?;
        if !(1..=64).contains(&user_id.len()) {
            return Err(ctx.make_error("TypeError", "Invalid user handle"));
        }
        let params = list(ctx, &pk, "pubKeyCredParams", true)?;
        let mut algorithms = if params.is_empty() {
            vec![-7, -257]
        } else {
            vec![]
        };
        for p in params {
            if string(ctx, &p, "type", None)? == "public-key" {
                let n = number(ctx, &p, "alg")?;
                if n.fract() == 0. && n >= i32::MIN as f64 && n <= i32::MAX as f64 {
                    algorithms.push(n as i32);
                }
            }
        }
        if algorithms.is_empty() {
            return Err(exception(ctx, UNSUPPORTED, "No supported algorithms"));
        }
        let fallback = if flag(ctx, &selection, "requireResidentKey")? {
            "required"
        } else {
            "discouraged"
        };
        Some(Registration {
            rp_name: string(ctx, &entity, "name", None)?,
            user_id,
            name: string(ctx, &user, "name", None)?,
            display: string(ctx, &user, "displayName", None)?,
            algorithms,
            resident: string(ctx, &selection, "residentKey", Some(fallback))?,
            attachment: string(ctx, &selection, "authenticatorAttachment", Some(""))?,
        })
    } else {
        None
    };
    Ok(Request {
        challenge,
        origin,
        rp,
        client,
        timeout,
        verification,
        ids,
        registration,
    })
}

fn credential(ctx: &mut Ctx, client: &[u8], result: Response) -> Js {
    let key = instance(ctx, "PublicKeyCredential")?;
    let mut fields = vec![("clientDataJSON", Some(client.to_vec()))];
    let (id, response) = match result {
        Response::Created {
            id,
            attestation,
            data,
        } => {
            let response = instance(ctx, "AuthenticatorAttestationResponse")?;
            fields.push(("attestationObject", Some(attestation)));
            let get = ctx.new_native_fn(
                "getAuthenticatorData",
                0,
                Rc::new(move |ctx, _, _| webcrypto::buffer(ctx, &data)),
            );
            hidden(ctx, &response, "getAuthenticatorData", get)?;
            let transports = ctx.new_native_fn(
                "getTransports",
                0,
                Rc::new(|ctx, _, _| Ok(ctx.make_array(vec![]))),
            );
            hidden(ctx, &response, "getTransports", transports)?;
            (id, response)
        }
        Response::Assertion {
            id,
            data,
            signature,
            user,
        } => {
            fields.extend([
                ("authenticatorData", Some(data)),
                ("signature", Some(signature)),
                ("userHandle", user),
            ]);
            (id, instance(ctx, "AuthenticatorAssertionResponse")?)
        }
    };
    let raw = webcrypto::buffer(ctx, &id)?;
    readonly(ctx, &key, "rawId", raw)?;
    let id = encode(&id);
    readonly(ctx, &key, "id", Value::str(&id))?;
    readonly(ctx, &key, "type", Value::str("public-key"))?;
    readonly(ctx, &key, "authenticatorAttachment", Null)?;
    readonly(ctx, &key, "response", response.clone())?;
    for (k, v) in &fields {
        let buf = match v {
            Some(v) => webcrypto::buffer(ctx, v)?,
            None => Null,
        };
        readonly(ctx, &response, k, buf)?;
    }
    let json = ctx.new_native_fn(
        "toJSON",
        0,
        Rc::new(move |ctx, _, _| {
            let response = Value::Obj(ctx.new_object());
            for (k, v) in &fields {
                let value = v.as_ref().map_or(Null, |v| Value::str(encode(v)));
                readonly(ctx, &response, k, value)?;
            }
            let extensions = Value::Obj(ctx.new_object());
            object(
                ctx,
                &[
                    ("id", Value::str(&id)),
                    ("rawId", Value::str(&id)),
                    ("type", Value::str("public-key")),
                    ("response", response),
                    ("clientExtensionResults", extensions),
                ],
            )
        }),
    );
    hidden(ctx, &key, "toJSON", json)?;
    Ok(key)
}

fn start(ctx: &mut Ctx, receiver: Value, op: &str, args: &[Value]) -> Js {
    let g = ctx.global_this();
    let client = ctx
        .realm_resource_for_host::<Client>(&g)
        .ok_or_else(|| ctx.make_error("TypeError", "Invalid realm"))?;
    if !ctx.values_strict_equal(&receiver, &collections::root(ctx, "webauthn.container")) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    let opts = arg(args, 0);
    let signal = ctx.member_get(opts, "signal")?;
    if signal.boolean_value(ctx) && flag(ctx, &signal, "aborted")? {
        return Err(ctx.member_get(&signal, "reason")?);
    }
    let mut req = parse(ctx, &client.url, opts, op == "create")?;
    let d = deferred(ctx)?;
    if client.pending.borrow().is_some() {
        return Err(exception(ctx, DENIED, "A request is in progress"));
    }
    let provider = host_context::passkey_provider();
    #[cfg(not(test))]
    let fallback = PROVIDER.get().map(|p| p.perform);
    #[cfg(test)]
    let fallback = Some(fixture);
    let (tx, rx) = mpsc::channel();
    let (cancel, cancelled) = mpsc::channel();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(req.timeout.into());
    std::thread::Builder::new()
        .name("webauthn".into())
        .spawn(move || {
            let result = if let Some(provider) = provider {
                provider.perform(&mut req, cancelled)
            } else if let Some(perform) = fallback {
                perform(&mut req, cancelled)
            } else {
                Err(UNSUPPORTED)
            };
            let _ = tx.send((req.client, result));
        })
        .map_err(|_| exception(ctx, DENIED, "Authenticator unavailable"))?;
    *client.pending.borrow_mut() = Some(Pending {
        result: rx,
        _cancel: cancel,
        deadline,
    });
    ctx.set_realm_value_for_host(&g, "webauthn.resolve", d.resolve);
    ctx.set_realm_value_for_host(&g, "webauthn.reject", d.reject);
    ctx.set_realm_value_for_host(&g, "webauthn.signal", signal);
    Ok(d.promise)
}

pub(crate) fn run_task(ctx: &mut Ctx) -> bool {
    let g = ctx.global_this();
    let Some(client) = ctx.realm_resource_for_host::<Client>(&g) else {
        return false;
    };
    if client.pending.borrow().is_none() {
        return false;
    }
    let signal = collections::root(ctx, "webauthn.signal");
    let aborted = signal.boolean_value(ctx) && flag(ctx, &signal, "aborted").unwrap_or(true);
    let received = {
        let mut pending = client.pending.borrow_mut();
        let Some(rx) = pending.as_ref() else {
            return false;
        };
        let result = rx.result.try_recv();
        if !aborted
            && std::time::Instant::now() < rx.deadline
            && matches!(result, Err(TryRecvError::Empty))
        {
            return false;
        }
        *pending = None;
        result
    };
    let resolve = collections::root(ctx, "webauthn.resolve");
    let reject = collections::root(ctx, "webauthn.reject");
    for k in ["webauthn.resolve", "webauthn.reject", "webauthn.signal"] {
        ctx.set_realm_value_for_host(&g, k, Undefined);
    }
    let result = if aborted {
        Err(ctx.member_get(&signal, "reason").unwrap_or_else(|v| v))
    } else {
        match received {
            Ok((client, Ok(response))) => credential(ctx, &client, response),
            other => {
                let name = match other {
                    Ok((_, Err(name))) => name,
                    _ => DENIED,
                };
                Err(exception(ctx, name, "Passkey request failed"))
            }
        }
    };
    let (callback, value) = match result {
        Ok(v) => (resolve, v),
        Err(v) => (reject, v),
    };
    let _ = ctx.invoke(callback, Undefined, &[value]);
    true
}

pub(crate) fn install(ctx: &mut Ctx, url: &str) -> Js<()> {
    if !cfg!(test) && PROVIDER.get().is_none() && host_context::passkey_provider().is_none() {
        return Ok(());
    }
    let Ok(url) = wurl::Url::parse(url) else {
        return Ok(());
    };
    if !(url.scheme() == "https" || url.scheme() == "http" && url.hostname() == "localhost")
        || host_state(ctx).frame_owner.get().is_some()
    {
        return Ok(());
    }
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, parent) in [
        ("CredentialsContainer", None),
        ("Credential", None),
        ("PublicKeyCredential", Some("Credential")),
        ("AuthenticatorResponse", None),
        (
            "AuthenticatorAttestationResponse",
            Some("AuthenticatorResponse"),
        ),
        (
            "AuthenticatorAssertionResponse",
            Some("AuthenticatorResponse"),
        ),
    ] {
        api.install(ctx, name, parent, true)?;
    }
    let proto = prototype(ctx, "CredentialsContainer")?;
    methods(
        ctx,
        &proto,
        &[("create", 0), ("get", 0)],
        |ctx, obj, op, args| match start(ctx, obj, op, args) {
            Ok(p) => Ok(p),
            Err(e) => promise(ctx, Err(e)),
        },
    )?;
    let ctor = global(ctx, "PublicKeyCredential")?;
    methods(
        ctx,
        &ctor,
        &[
            ("parseCreationOptionsFromJSON", 1),
            ("parseRequestOptionsFromJSON", 1),
        ],
        parse_json,
    )?;
    let pk = prototype(ctx, "PublicKeyCredential")?;
    methods(
        ctx,
        &pk,
        &[("getClientExtensionResults", 0)],
        |ctx, _, _, _| Ok(Value::Obj(ctx.new_object())),
    )?;
    methods(
        ctx,
        &ctor,
        &[
            ("isUserVerifyingPlatformAuthenticatorAvailable", 0),
            ("isConditionalMediationAvailable", 0),
        ],
        |ctx, _, name, _| {
            promise(
                ctx,
                Ok(Bool(
                    name == "isUserVerifyingPlatformAuthenticatorAvailable"
                        && host_context::passkey_provider().map_or_else(
                            || PROVIDER.get().is_some_and(|p| (p.platform_available)()),
                            |provider| provider.platform_available(),
                        ),
                )),
            )
        },
    )?;
    let container = ctx.new_object_with_proto(&proto);
    let nav = global(ctx, "navigator")?;
    readonly(ctx, &nav, "credentials", container.clone())?;
    let g = ctx.global_this();
    ctx.set_realm_value_for_host(&g, "webauthn.container", container);
    ctx.set_realm_resource_for_host(
        &g,
        Rc::new(Client {
            url,
            pending: Default::default(),
        }),
    );
    Ok(())
}

#[cfg(test)]
fn fixture(req: &mut Request, _: Receiver<()>) -> Outcome {
    if req.rp != "passkeys.test" || req.challenge != [251, 255] {
        return Err(DENIED);
    }
    // A native provider can sign a different serialization of the same data.
    req.client.push(b' ');
    let id = vec![251, 255];
    match &req.registration {
        Some(reg) if reg.user_id == [7] && reg.resident == "required" && reg.algorithms == [-7] => {
            Ok(Response::Created {
                id,
                attestation: vec![1, 2],
                data: vec![3],
            })
        }
        None if req.ids.as_slice() == std::slice::from_ref(&id) => Ok(Response::Assertion {
            id,
            data: vec![3],
            signature: vec![4],
            user: Some(vec![7]),
        }),
        _ => Err(DENIED),
    }
}
#[test]
fn relying_party_scope() {
    assert!(valid_rp("login.example.co.uk", "example.co.uk"));
    assert!(!valid_rp("login.example.co.uk", "co.uk"));
    assert!(!valid_rp("user.github.io", "github.io"));
    assert!(!valid_rp("badexample.org", "example.org"));
    assert!(!valid_rp("example.org", "example.org\0.attacker"));
    assert!(!valid_rp("127.0.0.1", "127.0.0.1"));
}
