//! Each extension gets its own globals and wrapper cache over the page's live DOM.
use crate::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RunAt {
    Start,
    End,
    Idle,
}

#[derive(Clone)]
pub struct ContentWorld {
    pub id: usize,
    pub bridge: Option<ExtensionBridge>,
    pub page_url: Arc<str>,
    pub block_connections: bool,
}

type PrepareFrame = Arc<
    dyn Fn(u64, u64, &str, Option<&str>, &mut dom::Document) -> Vec<ContentScript> + Send + Sync,
>;
type FrameNotice = Arc<dyn Fn(u64, u64, &str, &str) + Send + Sync>;
#[derive(Clone)]
pub struct FrameScripts {
    pub prepare: PrepareFrame,
    pub notify: FrameNotice,
}

#[derive(Default)]
pub struct ContentPlan {
    pub scripts: Vec<ContentScript>,
    pub frames: Option<FrameScripts>,
}

pub struct ContentScript {
    /// None explicitly requests the page's MAIN world.
    pub world: Option<ContentWorld>,
    pub at: RunAt,
    pub source: Arc<str>,
}

#[derive(Default, Clone)]
pub(crate) struct Worlds(Vec<(usize, Realm)>);

pub(crate) struct WorldNetwork {
    fetch: Receiver<FetchCompletion>,
    sockets: Receiver<WsEvent>,
}

// Separate completion channels keep request IDs and responses local to the
// initiating world. Check the real document origin on every redirect hop.
fn world_state(page: &HostState, world: &ContentWorld) -> Rc<HostState> {
    let (tx, fetch) = std::sync::mpsc::channel();
    let (socket_tx, sockets) = std::sync::mpsc::channel();
    let origin = wurl::Url::parse(&world.page_url)
        .ok()
        .filter(|u| !world.block_connections && matches!(u.scheme(), "http" | "https"))
        .map(|u| u.origin());
    let request = page.request_fetcher.clone();
    let http = origin.clone();
    let request = Arc::new(move |method: &str, url: &str, body: &str, headers: &str| {
        let target = wurl::Url::parse(url).ok()?;
        if !matches!(target.scheme(), "http" | "https")
            || target.origin() != *http.as_ref()?
            || !target.username().is_empty()
            || !target.password().is_empty()
        {
            return None;
        }
        let mut headers: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(headers).ok()?;
        headers.insert("X-Lucid-No-Redirect".into(), serde_json::json!("1"));
        request(
            method,
            &target.href(),
            body,
            &serde_json::Value::Object(headers).to_string(),
        )
    });
    let connect = page.ws_connector.clone();
    let connector: WsConnector = Arc::new(move |url, id, events| {
        let target = wurl::Url::parse(&url).map_err(|_| "Invalid socket URL")?;
        let equivalent = match target.scheme() {
            "ws" => target.origin().replacen("ws:", "http:", 1),
            "wss" => target.origin().replacen("wss:", "https:", 1),
            _ => return Err("Invalid socket scheme".into()),
        };
        if Some(&equivalent) != origin.as_ref()
            || !target.username().is_empty()
            || !target.password().is_empty()
        {
            return Err("Connection outside allowed origin".into());
        }
        connect(url, id, events)
    });
    let mut state = HostState::with_fetcher(
        page.doc.clone(),
        Rc::new(|_| None),
        request,
        tx,
        connector,
        socket_tx,
        page.cookie_getter.clone(),
        page.cookie_setter.clone(),
    );
    Rc::get_mut(&mut state).unwrap().world_network = Some(WorldNetwork { fetch, sockets });
    state
}

impl Worlds {
    pub fn install(ctx: &mut Ctx, scripts: &[ContentScript]) -> Self {
        let page = host_state(ctx);
        let mut worlds = page.worlds.borrow().clone().unwrap_or_default();
        let first = worlds.0.is_empty();
        for world in scripts.iter().filter_map(|s| s.world.as_ref()) {
            let id = world.id;
            if worlds.0.iter().any(|(i, _)| *i == id) {
                continue;
            }
            let Ok(realm) = Realm::new(ctx) else { continue };
            let mut state = world_state(&page, world);
            let child = Rc::get_mut(&mut state).unwrap();
            child.dom_version = page.dom_version.clone();
            child.peers = page.peers.clone();
            page.peers.borrow_mut().push(Rc::downgrade(&state));
            register_host_state(ctx, &realm.global, state);
            let url = world.page_url.clone();
            let bridge = world.bridge.clone();
            if with_realm(ctx, &realm, move |ctx| {
                let global = ctx.global_this();
                let _ = ctx.member_set(&global, "__contentWorld", Value::Bool(true));
                install_browser_environment(ctx, &url);
                install_event_relay(ctx);
                if let Some(bridge) = bridge {
                    bind(ctx, bridge);
                }
            })
            .is_ok()
            {
                worlds.0.push((id, realm));
            }
        }
        if !worlds.0.is_empty() {
            if first {
                install_event_relay(ctx);
                page.peers.borrow_mut().push(Rc::downgrade(&page));
            }
            *page.worlds.borrow_mut() = Some(worlds.clone());
        }
        worlds
    }

    pub fn run(
        &self,
        ctx: &mut Ctx,
        scripts: &[ContentScript],
        at: RunAt,
        results: &mut Vec<EvalOutput>,
    ) {
        for script in scripts.iter().filter(|s| s.at == at) {
            let source = script.source.clone();
            let output = match &script.world {
                None => Some(eval_source(ctx, &source, "<content-script>")),
                Some(world) => {
                    self.0
                        .iter()
                        .find(|(i, _)| *i == world.id)
                        .and_then(|(_, realm)| {
                            with_realm(ctx, realm, move |ctx| {
                                eval_source(ctx, &source, "<content-script>")
                            })
                            .ok()
                        })
                }
            };
            results.push(output.unwrap_or_else(|| EvalOutput {
                value: None,
                console: vec![],
                error: Some("Failed to enter content script realm".into()),
            }));
        }
    }

    pub fn dispatch(&self, ctx: &mut Ctx, source: &str, results: &mut Vec<EvalOutput>) {
        for (_, realm) in &self.0 {
            let source = source.to_owned();
            if let Ok(out) = with_realm(ctx, realm, move |ctx| {
                eval_source(ctx, &source, "<content-event>")
            }) {
                results.push(out);
            }
        }
    }
}

pub(crate) fn begin_drain(ctx: &mut Ctx) {
    if let Some(worlds) = host_state_opt(ctx).and_then(|s| s.worlds.borrow().clone()) {
        for (_, realm) in &worlds.0 {
            let _ = with_realm(ctx, realm, |ctx| {
                eval_internal(ctx, "__beginDrain()", "<content-timers>")
            });
        }
    }
}

/// Empty input polls for the next event. Requests and replies cross as JSON only.
pub type ExtensionBridge = Arc<dyn Fn(&str) -> String + Send + Sync>;

pub(crate) fn bind(ctx: &mut Ctx, endpoint: ExtensionBridge) {
    *host_state(ctx).extension.borrow_mut() = Some(endpoint.clone());
    let global = ctx.global_this();
    let call = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, _, args| {
            let Some(arg) = args.first() else {
                return Ok(Value::Undefined);
            };
            let input = arg.to_rust_string_lossy(ctx);
            Ok(Value::from_string(endpoint(&input)))
        }),
    );
    let _ = ctx.member_set(&global, "__extensionCall", call);
    eval_internal(
        ctx,
        concat!(
            "(function(){",
            include_str!("bootstrap/rtc.js"),
            "\n",
            include_str!("bootstrap/extensions.js"),
            "\n})();"
        ),
        "<extension-api>",
    );
}

// Each document owns its peers. Pass bounded serialized data, never object
// references or executable source, and release the queue before running JS.
fn install_event_relay(ctx: &mut Ctx) {
    let global = ctx.global_this();
    let relay = ctx.new_native_fn(
        "",
        1,
        Rc::new(|ctx, _, args| {
            let Some(arg) = args.first() else {
                return Ok(Value::Undefined);
            };
            let payload: Rc<str> = arg.to_rust_string_lossy(ctx).into();
            if payload.len() <= 65536 {
                let state = host_state(ctx);
                for peer in state
                    .peers
                    .borrow()
                    .iter()
                    .filter_map(std::rc::Weak::upgrade)
                {
                    if !Rc::ptr_eq(&peer, &state) {
                        let mut queue = peer.world_events.borrow_mut();
                        if queue.len() < 64 {
                            queue.push(payload.clone());
                        }
                    }
                }
            }
            Ok(Value::Undefined)
        }),
    );
    let _ = ctx.member_set(&global, "__relayDocumentEvent", relay);
}

fn deliver_world_events(ctx: &mut Ctx) -> bool {
    let Some(state) = host_state_opt(ctx) else {
        return false;
    };
    let events = state.world_events.take();
    let ran = !events.is_empty();
    for event in events {
        crate::worker::call_global_fn(
            ctx,
            "__receiveDocumentEvent",
            &[Value::from_string(event.to_string())],
        );
        ctx.drain_microtasks_for_host();
    }
    ran
}

type MainJob = (ExtensionBridge, serde_json::Value);
fn deliver(ctx: &mut Ctx, jobs: &mut Vec<MainJob>) -> bool {
    let Some(endpoint) = host_state_opt(ctx).and_then(|s| s.extension.borrow().clone()) else {
        return false;
    };
    let mut ran = false;
    for _ in 0..32 {
        let message = endpoint("");
        if message.is_empty() {
            break;
        }
        if message.contains(r#""type":"mainInject""#) {
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(&message) {
                if event["type"] == "mainInject" {
                    jobs.push((endpoint.clone(), event));
                    ran = true;
                    continue;
                }
            }
        }
        crate::worker::call_global_fn(ctx, "__extensionEvent", &[Value::from_string(message)]);
        ctx.drain_microtasks_for_host();
        ran = true;
    }
    ran
}

pub(crate) fn pump(ctx: &mut Ctx) -> (bool, usize) {
    let mut in_flight = 0;
    let mut jobs = Vec::new();
    let mut did_work = deliver(ctx, &mut jobs);
    let Some(worlds) = host_state_opt(ctx).and_then(|s| s.worlds.borrow().clone()) else {
        return (did_work, 0);
    };
    did_work |= deliver_world_events(ctx);
    for (_, realm) in &worlds.0 {
        let (worked, newly_queued, pending_fetches) = with_realm(ctx, realm, |ctx| {
            let mut jobs = Vec::new();
            let state = host_state(ctx);
            let network = state.world_network.as_ref().is_some_and(|io| {
                resolve_completed_fetches(ctx, Some(&io.fetch))
                    | deliver_ws_events(ctx, Some(&io.sockets))
            });
            if network {
                ctx.drain_microtasks_for_host();
            }
            let delivered = deliver(ctx, &mut jobs) | deliver_world_events(ctx) | network;
            let pending = !host_state(ctx).mutations.borrow().is_empty();
            if pending {
                eval_internal(ctx, "__deliverMutations()", "<content-observers>");
            }
            (
                run_due_timers(ctx) || pending || delivered,
                jobs,
                state.in_flight.get(),
            )
        })
        .unwrap_or_default();
        did_work |= worked;
        jobs.extend(newly_queued);
        in_flight += pending_fetches;
    }
    // Only the native host keeps the reply handle. The page receives source
    // text and no bridge, extension globals, or references to another realm.
    for (endpoint, event) in jobs {
        let result = if let Some(id) = event["userWorld"].as_u64().map(|v| v as usize) {
            let world = ContentWorld {
                id,
                bridge: None,
                block_connections: event["blockConnections"] == true,
                page_url: event["url"].as_str().unwrap_or_default().into(),
            };
            let worlds = Worlds::install(
                ctx,
                &[ContentScript {
                    world: Some(world),
                    source: "".into(),
                    at: RunAt::Idle,
                }],
            );
            let job = (endpoint.clone(), event.clone());
            worlds
                .0
                .iter()
                .find(|(key, _)| *key == id)
                .ok_or_else(|| "User world unavailable".to_string())
                .and_then(|(_, realm)| {
                    with_realm(ctx, realm, move |ctx| inject(ctx, job.0, job.1))
                        .map_err(|_| "Could not enter user world".to_string())?
                })
        } else {
            inject(ctx, endpoint.clone(), event.clone())
        };
        if let Err(error) = result {
            endpoint(&serde_json::json!({"op":"respond","args":{"request":event["request"],"error":error}}).to_string());
        }
    }
    (did_work, in_flight)
}

// The target can return a promise. Its callback can only resolve this request,
// and receives no reference to the native extension bridge or another realm.
fn inject(
    ctx: &mut Ctx,
    endpoint: ExtensionBridge,
    event: serde_json::Value,
) -> Result<(), String> {
    use serde_json::{json, Value as Json};
    let source = event["source"].as_str().ok_or("Missing injection source")?;
    let frame = event["frameId"].as_u64().unwrap_or_default();
    let request = event["request"]
        .as_u64()
        .ok_or("Missing injection request")?;
    let reply = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, _, args| {
            let Some(data) = args.first() else {
                return Ok(Value::Undefined);
            };
            let raw = data.to_rust_string_lossy(ctx);
            let data = serde_json::from_str::<Json>(&raw)
                .unwrap_or_else(|_| json!({"error":"Invalid injection result"}));
            endpoint(
                &json!({"op":"respond","args":{"request":request,"error":data["error"],
            "value":[{"frameId":frame,"result":data["value"]}]}})
                .to_string(),
            );
            Ok(Value::Undefined)
        }),
    );
    let result = eval_value(ctx, source).map_err(|e| e.to_rust_string_lossy(ctx))?;
    let settle = eval_value(
        ctx,
        r#"(function(result,reply){
        Promise.resolve(result).then(value=>reply(JSON.stringify({value})))
          .catch(error=>reply(JSON.stringify({error:String(error)})));
    })"#,
    )
    .map_err(|e| e.to_rust_string_lossy(ctx))?;
    ctx.invoke(settle, Value::Undefined, &[result, reply])
        .map_err(|e| e.to_rust_string_lossy(ctx))?;
    ctx.drain_microtasks_for_host();
    Ok(())
}

pub(crate) fn debug_command(
    ctx: &mut Ctx,
    owner: u64,
    request: &str,
    tx: std::sync::mpsc::Sender<String>,
) {
    let sender = RefCell::new(Some(tx.clone()));
    let reply = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, _, args| {
            let Some(tx) = sender.take() else {
                return Ok(Value::Undefined);
            };
            let output = args
                .first()
                .map(|v| v.to_rust_string_lossy(ctx))
                .unwrap_or_default();
            let _ = tx.send(if output.len() <= 2 * 1024 * 1024 {
                output
            } else {
                r#"{"error":"Evaluation result too large"}"#.into()
            });
            Ok(Value::Undefined)
        }),
    );
    if let Err(error) = settle_evaluation(ctx, owner, request, reply) {
        let _ = tx.send(serde_json::json!({"error":error}).to_string());
    }
}

fn settle_evaluation(ctx: &mut Ctx, owner: u64, request: &str, reply: Value) -> Result<(), String> {
    let global = ctx.global_this();
    let dispatch = if let Some(f) = ctx.realm_value_for_host(&global, "browser.debugger") {
        f
    } else {
        let f = eval_value(ctx, include_str!("bootstrap/debugger.js"))
            .map_err(|e| e.to_rust_string_lossy(ctx))?;
        ctx.set_realm_value_for_host(&global, "browser.debugger", f.clone());
        f
    };
    ctx.invoke(
        dispatch,
        Value::Undefined,
        &[
            Value::from_string(owner.to_string()),
            Value::from_string(request.into()),
            reply,
        ],
    )
    .map_err(|e| e.to_rust_string_lossy(ctx))?;
    ctx.drain_microtasks_for_host();
    Ok(())
}
