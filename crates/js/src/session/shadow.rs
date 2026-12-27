//! Resolve WebDriver handles in the selected realm. Only numeric IDs cross
//! the runtime thread boundary, and each document owns its root registry.
use super::*;
use WebDriverShadowError::*;

pub enum WebDriverShadow {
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

pub(super) fn resolve(
    ctx: &mut Ctx,
    command: WebDriverShadow,
) -> Result<u64, WebDriverShadowError> {
    let state = host_state(ctx);
    match command {
        WebDriverShadow::Register(handle) => {
            let id = handle.ok_or(NoSuchElement)?;
            let handles = global(ctx, "__wd_elements").map_err(|_| NoSuchElement)?;
            let host = ctx
                .member_get(&handles, &id.to_string())
                .map_err(|_| NoSuchElement)?;
            if host.as_obj().is_none() {
                return Err(NoSuchElement);
            }
            if !connected(ctx, &host) {
                return Err(StaleElement);
            }
            // The public shadowRoot getter intentionally hides closed roots.
            let root = ctx.member_get(&host, "__shadow").map_err(|_| NoSuchRoot)?;
            let raw = ctx.member_get(&root, "__node").map_err(|_| NoSuchRoot)?;
            let node = wrappers::node_id(ctx, &raw).ok_or(NoSuchRoot)?;
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let mut registry = state.webdriver_roots.borrow_mut();
            Ok(*registry
                .entry(node)
                .or_insert_with(|| NEXT.fetch_add(1, Ordering::Relaxed)))
        }
        WebDriverShadow::Find { root, using, value } => {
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
            let element = find(ctx, id, &using, &value)?;
            // Share the realm's existing element table with script results and
            // document searches, including their object-identity semantics.
            let handles = global(ctx, "__wd_elements").map_err(|_| NoSuchElement)?;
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
    }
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
