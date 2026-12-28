//! Resolve WebDriver handles in the selected realm. Only numeric IDs cross
//! the runtime thread boundary, and each document owns its root registry.
use super::*;
use WebDriverShadowError::*;

pub enum WebDriverShadow {
    PrepareScript,
    ContextArgument {
        handle: usize,
        frame: bool,
    },
    ElementArgument(usize),
    RootArgument(Option<u64>),
    Register(Option<usize>),
    Find {
        root: Option<u64>,
        using: String,
        value: String,
    },
}

#[derive(Debug)]
pub enum WebDriverShadowError {
    NoSuchWindow,
    NoSuchFrame,
    NoSuchElement,
    StaleElement,
    NoSuchRoot,
    DetachedRoot,
    InvalidSelector,
}

impl Session {
    pub fn webdriver_shadow(
        &self,
        frame: Option<u64>,
        command: WebDriverShadow,
    ) -> Result<u64, WebDriverShadowError> {
        let (reply, rx) = std::sync::mpsc::channel();
        self.tx
            .send(SessionCmd::WebDriverShadow {
                frame,
                command,
                reply,
            })
            .map_err(|_| NoSuchWindow)?;
        rx.recv_timeout(execution_budget())
            .unwrap_or(Err(NoSuchWindow))
    }
}

fn connected(ctx: &mut Ctx, node: &Value) -> bool {
    matches!(ctx.member_get(node, "isConnected"), Ok(Value::Bool(true)))
}

fn element(ctx: &mut Ctx, handle: usize) -> Result<Value, WebDriverShadowError> {
    let handles = ctx
        .member_get(&ctx.global_this(), "__wd_elements")
        .map_err(|_| NoSuchElement)?;
    let node = ctx
        .member_get(&handles, &handle.to_string())
        .map_err(|_| NoSuchElement)?;
    let raw = ctx.member_get(&node, "__node").map_err(|_| NoSuchElement)?;
    let id = wrappers::node_id(ctx, &raw).ok_or(NoSuchElement)?;
    let state = host_state(ctx);
    if !matches!(state.doc.borrow().get(id).data, dom::NodeData::Element(_)) {
        return Err(NoSuchElement);
    }
    let wrapper = state
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(|w| w.upgrade())
        .ok_or(NoSuchElement)?;
    if !ctx.values_strict_equal(&node, &wrapper) {
        return Err(NoSuchElement);
    }
    if !connected(ctx, &node) {
        return Err(StaleElement);
    }
    Ok(node)
}

pub(super) fn resolve(
    ctx: &mut Ctx,
    command: WebDriverShadow,
) -> Result<u64, WebDriverShadowError> {
    let state = host_state(ctx);
    match command {
        WebDriverShadow::Register(handle) => {
            let host = element(ctx, handle.ok_or(NoSuchElement)?)?;
            // The public shadowRoot getter intentionally hides closed roots.
            let root = ctx.member_get(&host, "__shadow").map_err(|_| NoSuchRoot)?;
            let raw = ctx.member_get(&root, "__node").map_err(|_| NoSuchRoot)?;
            let node = wrappers::node_id(ctx, &raw).ok_or(NoSuchRoot)?;
            Ok(root_token(ctx, node))
        }
        WebDriverShadow::PrepareScript => {
            prepare(ctx).map_err(|_| NoSuchWindow)?;
            Ok(0)
        }
        WebDriverShadow::ContextArgument { handle, frame } => {
            let error = if frame { NoSuchFrame } else { NoSuchWindow };
            let handles = ctx
                .member_get(&ctx.global_this(), "__wd_elements")
                .map_err(|_| NoSuchWindow)?;
            let value = ctx
                .member_get(&handles, &handle.to_string())
                .map_err(|_| NoSuchWindow)?;
            let matches = if frame {
                is_frame(ctx, &value)
            } else {
                ctx.values_strict_equal(&value, &ctx.global_this())
            };
            if !matches {
                return Err(error);
            }
            Ok(handle as u64)
        }
        WebDriverShadow::ElementArgument(handle) => {
            element(ctx, handle)?;
            Ok(handle as u64)
        }
        WebDriverShadow::RootArgument(root) | WebDriverShadow::Find { root, .. } => {
            let token = root.ok_or(NoSuchRoot)?;
            let id = state
                .webdriver_roots
                .borrow()
                .iter()
                .find_map(|(&node, &t)| (token == t).then_some(node))
                .ok_or(NoSuchRoot)?;
            let root = creation::document::wrap(ctx, id).map_err(|_| DetachedRoot)?;
            if !connected(ctx, &root) {
                return Err(DetachedRoot);
            }
            let element = match command {
                WebDriverShadow::Find { using, value, .. } => find(ctx, id, &using, &value)?,
                _ => root,
            };
            register(ctx, element)
        }
    }
}

fn register(ctx: &mut Ctx, element: Value) -> Result<u64, WebDriverShadowError> {
    // Share the realm's existing element table with script results and
    // document searches, including their object-identity semantics.
    let handles = ctx
        .member_get(&ctx.global_this(), "__wd_elements")
        .map_err(|_| NoSuchElement)?;
    let len = ctx
        .member_get(&handles, "length")
        .map_err(|_| NoSuchElement)?
        .as_num_opt()
        .ok_or(NoSuchElement)? as usize;
    for i in 0..len {
        let node = ctx
            .member_get_index(&handles, i)
            .map_err(|_| NoSuchElement)?;
        if ctx.values_strict_equal(&node, &element) {
            return Ok(i as u64);
        }
    }
    ctx.member_set(&handles, &len.to_string(), element)
        .map_err(|_| NoSuchElement)?;
    Ok(len as u64)
}

const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";
const ROOT: &str = "shadow-6066-11e4-a52e-4f735466cecf";
const FRAME: &str = "frame-075b-4da1-b6ba-e579c2d3230a";
const WINDOW: &str = "window-fcc6-11e5-b4f8-330a88ab9d7f";

fn root_token(ctx: &mut Ctx, node: dom::NodeId) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let state = host_state(ctx);
    let mut registry = state.webdriver_roots.borrow_mut();
    *registry
        .entry(node)
        .or_insert_with(|| NEXT.fetch_add(1, Ordering::Relaxed))
}

fn is_frame(ctx: &mut Ctx, value: &Value) -> bool {
    let Ok(frame) = ctx.member_get(value, "frameElement") else {
        return false;
    };
    frame.as_obj().is_some()
        && ctx
            .member_get(&frame, "contentWindow")
            .is_ok_and(|win| ctx.values_strict_equal(&win, value))
}

// Substitute references before the JSON encoder descends into a window's
// cyclic object graph. This also preserves identity within nested results.
fn encode(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let value = args.get(1).cloned().unwrap_or(Value::Undefined);
    if matches!(value, Value::Undefined) || value.is_callable() {
        return Ok(Value::Null);
    }
    if value.as_obj().is_none() {
        return Ok(value);
    }
    let key = if ctx.values_strict_equal(&value, &ctx.global_this()) {
        WINDOW
    } else if is_frame(ctx, &value) {
        FRAME
    } else if let Some(id) = ctx
        .member_get(&value, "__node")
        .ok()
        .and_then(|v| wrappers::node_id(ctx, &v))
    {
        let state = host_state(ctx);
        let wrapper = state
            .node_wrappers
            .borrow()
            .get(&id)
            .and_then(|v| v.upgrade());
        if !wrapper.is_some_and(|w| ctx.values_strict_equal(&w, &value)) {
            return Ok(value);
        }
        let roots = global(ctx, "__shadowRootIds")?;
        if roots.as_obj().is_some()
            && matches!(
                ctx.member_get(&roots, &id.0.to_string()),
                Ok(Value::Bool(true))
            )
        {
            let token = root_token(ctx, id);
            return object(ctx, &[(ROOT, Value::str(format!("shadow-{token}")))]);
        }
        ELEMENT
    } else {
        if ctx.member_get(&value, "item")?.is_callable()
            && ctx.member_get(&value, "length")?.as_num_opt().is_some()
        {
            let array = global(ctx, "Array")?;
            return invoke(ctx, &array, "from", &[value]);
        }
        return Ok(value);
    };
    let handle = register(ctx, value).map_err(|_| Value::Null)?;
    object(ctx, &[(key, Value::str(handle.to_string()))])
}

fn prepare(ctx: &mut Ctx) -> Result<(), Value> {
    let window = ctx.global_this();
    if ctx
        .member_get(&ctx.global_this(), "__wd_elements")?
        .as_obj()
        .is_none()
    {
        let handles = ctx.make_array(Vec::new());
        wrappers::hidden(ctx, &window, "__wd_elements", handles)?;
    }
    let serialize = ctx.new_native_fn(
        "__wd_serialize",
        1,
        Rc::new(|ctx, _, args| {
            let json = global(ctx, "JSON")?;
            let replacer = ctx.new_native_fn("webdriverReference", 2, Rc::new(encode));
            let value = args.first().cloned().unwrap_or(Value::Null);
            invoke(ctx, &json, "stringify", &[value, replacer])
        }),
    );
    wrappers::hidden(ctx, &window, "__wd_serialize", serialize)
}

fn find(
    ctx: &mut Ctx,
    root: dom::NodeId,
    using: &str,
    value: &str,
) -> Result<Value, WebDriverShadowError> {
    let state = host_state(ctx);
    let tag = match using {
        "css selector" => {
            // Validate even when the root has no descendants.
            style::element_matches(&state.doc.borrow(), root, value).ok_or(InvalidSelector)?;
            "*"
        }
        "link text" | "partial link text" => "a",
        "tag name" => value,
        // Support descendant name tests without interpreting XPath as CSS.
        "xpath" => value
            .strip_prefix(".//")
            .or_else(|| value.strip_prefix("//"))
            .filter(|s| {
                !s.is_empty()
                    && (*s == "*"
                        || s.chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))
            })
            .ok_or(InvalidSelector)?,
        _ => return Err(InvalidSelector),
    };
    let ids = query_within(&state.doc.borrow(), root, "*");
    let ids = collections::queries::scoped(ctx, root, ids).map_err(|_| NoSuchElement)?;
    for id in ids {
        {
            let doc = state.doc.borrow();
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                continue;
            };
            if tag != "*" && !el.tag.eq_ignore_ascii_case(tag) {
                continue;
            }
            if using == "css selector"
                && !style::element_matches(&doc, id, value).ok_or(InvalidSelector)?
            {
                continue;
            }
        }
        let el = creation::document::wrap(ctx, id).map_err(|_| NoSuchElement)?;
        if matches!(using, "link text" | "partial link text") {
            let text = ctx
                .member_get(&el, "innerText")
                .map_err(|_| NoSuchElement)?
                .to_rust_string_lossy(ctx);
            if (using == "link text" && text.trim() != value)
                || (using == "partial link text" && !text.contains(value))
            {
                continue;
            }
        }
        return Ok(el);
    }
    Err(NoSuchElement)
}
