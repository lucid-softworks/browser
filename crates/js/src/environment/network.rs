//! Shared transport for Fetch and XMLHttpRequest. The engine completes
//! asynchronous requests by ID. A redirect reuses the job and starts a new
//! hop only after the previous response has passed the origin checks.
use super::*;
use collections::root;
use std::collections::BTreeMap;
mod cors;
mod fetch;
mod xhr;
type Headers = BTreeMap<String, String>;
// Fetch normalizes only these six methods. Extension methods are case-sensitive.
pub(super) fn normalize_method(method: &str) -> String {
    match method.to_ascii_uppercase().as_str() {
        m @ ("DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT") => m.to_owned(),
        _ => method.to_owned(),
    }
}
struct Request {
    method: String,
    url: String,
    headers: Headers,
    mode: String,
    credentials: bool,
    page: String,
    origin: String,
    /// Whether the initiating document is a `file:` document. `file:` targets are
    /// only reachable from a matching `file:` initiator (the local-scheme rule).
    from_file: bool,
    cross: bool,
    hops: u8,
    preflight: cors::Preflight,
}
struct Envelope {
    status: i32,
    status_text: String,
    url: String,
    headers: Headers,
    text: String,
    binary: Option<String>,
}
fn failed(ctx: &mut Ctx) -> Value {
    ctx.make_error("TypeError", "Failed to fetch")
}
fn json_headers(headers: &Headers) -> Value {
    Value::str(serde_json::to_string(headers).unwrap())
}
impl Envelope {
    fn parse(ctx: &mut Ctx, value: &Value) -> Js<Self> {
        let Value::Str(raw) = value else {
            return Err(failed(ctx));
        };
        let json: serde_json::Value =
            serde_json::from_str(&primitives::decode_lumen_string(raw)).map_err(|_| failed(ctx))?;
        let text = |k: &str| json[k].as_str().unwrap_or_default().to_string();
        let mut headers = Headers::new();
        if let Some(pairs) = json["headers"].as_array() {
            for pair in pairs {
                if let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str()) {
                    headers.insert(k.to_ascii_lowercase(), v.to_string());
                }
            }
        }
        let ty = text("contentType");
        if !ty.is_empty() {
            headers.entry("content-type".into()).or_insert(ty);
        }
        Ok(Self {
            status: json["status"].as_i64().unwrap_or(200) as i32,
            status_text: text("statusText"),
            url: text("url"),
            headers,
            text: text("body"),
            binary: json["bodyBase64"].as_str().map(str::to_owned),
        })
    }
    fn headers(&self, ctx: &mut Ctx) -> Js {
        let dict = ctx.new_object_with_proto(&Null);
        for (k, v) in &self.headers {
            ctx.member_set(&dict, k, Value::str(v.clone()))?;
        }
        headers::make(ctx, &dict)
    }
    fn response(self, ctx: &mut Ctx, req: &Request) -> Js {
        let h = self.headers(ctx)?;
        let body = if let Some(raw) = self.binary {
            let data = primitives::base64_decode(&raw).ok_or_else(|| failed(ctx))?;
            blob::view(ctx, &data)?
        } else {
            js_str(ctx, &self.text)
        };
        let ty = if req.cross && req.mode == "cors" {
            "cors"
        } else {
            "basic"
        };
        let opts = object(
            ctx,
            &[
                ("status", Num(self.status.into())),
                ("statusText", Value::str(self.status_text)),
                ("url", Value::str(self.url)),
                ("headers", h),
                ("type", Value::str(ty)),
                ("redirected", Bool(req.hops != 0)),
            ],
        )?;
        ctx.construct_value(root(ctx, "response.ctor"), &[body, opts])
    }
}
fn complete(ctx: &mut Ctx, job: &Value, req: &Request, result: Js<Envelope>) -> Js {
    if flag(ctx, job, "settled")? {
        return Ok(Undefined);
    }
    ctx.member_set(job, "settled", Bool(true))?;
    let xhr = ctx.member_get(job, "xhr")?;
    if xhr.boolean_value(ctx) {
        return xhr::complete(ctx, &xhr, result, false);
    }
    match result.and_then(|env| env.response(ctx, req)) {
        Ok(v) => invoke(ctx, job, "resolve", &[v]),
        Err(e) => invoke(ctx, job, "reject", &[e]),
    }
}
fn step(ctx: &mut Ctx, job: Value, mut req: Request, body: Value) -> Js {
    if flag(ctx, &job, "settled")? {
        return Ok(Undefined);
    }
    let id = match req.send(ctx, &body, false) {
        Ok(id) => id.to_rust_string_lossy(ctx),
        Err(e) => return complete(ctx, &job, &req, Err(e)),
    };
    let state = RefCell::new(Some(req));
    let f = ctx.new_native_fn(
        "",
        2,
        Rc::new(move |ctx, job, args| {
            let Some(mut req) = state.take() else {
                return Ok(Undefined);
            };
            if flag(ctx, &job, "settled")? {
                return Ok(Undefined);
            }
            match Envelope::parse(ctx, arg(args, 1)).and_then(|env| req.process(ctx, env)) {
                Ok(None) => step(ctx, job, req, arg(args, 0).clone()),
                Ok(Some(env)) => complete(ctx, &job, &req, Ok(env)),
                Err(e) => complete(ctx, &job, &req, Err(e)),
            }
        }),
    );
    let f = bind(ctx, f, &[job, body])?;
    ctx.member_set(&root(ctx, "network.pending"), &id, f)?;
    Ok(Undefined)
}
pub(super) fn pending(ctx: &mut Ctx, id: &str, callback: Value) -> Js<()> {
    ctx.member_set(&root(ctx, "network.pending"), id, callback)
}
fn deliver(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    let key = arg(args, 0).to_rust_string_lossy(ctx);
    let map = root(ctx, "network.pending");
    let f = ctx.member_get(&map, &key)?;
    if !f.is_callable() {
        return Ok(Undefined);
    }
    collections::reflect(ctx, "deleteProperty", &[map, Value::str(key)])?;
    let env = if op == "__resolveFetch" {
        arg(args, 1).clone()
    } else {
        Null
    };
    ctx.invoke(f, Undefined, &[env])
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let pending = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "network.pending", pending);
    ctx.set_realm_resource_for_host(&g, Rc::new(cors::Grants::default()));
    methods(
        ctx,
        &g,
        &[("__resolveFetch", 2), ("__rejectFetch", 2)],
        deliver,
    )?;
    let f = ctx.new_native_fn(
        "fetch",
        2,
        Rc::new(|ctx, _, args| fetch_request(ctx, args, true)),
    );
    hidden(ctx, &g, "fetch", f)?;
    xhr::install(ctx, &g)
}

pub(super) fn fetch_request(ctx: &mut Ctx, args: &[Value], intercept: bool) -> Js {
    let before = cookies::snapshot(ctx);
    match fetch::start(ctx, args, intercept) {
        Ok(p) => cookies::after_fetch(ctx, p, before),
        Err(e) => promise(ctx, Err(e)),
    }
}
