//! Execute WebDriver operations in the selected realm. Only the caller's
//! function body goes through the JS compiler. Arguments and results are data.
use super::*;
use WebDriverShadowError as Error;

type Reply = Result<String, Error>;

pub enum WebDriverCommand {
    Source,
    Find {
        selector: String,
        link: Option<(String, bool)>,
        all: bool,
    },
    Read {
        handle: usize,
        field: WebDriverRead,
    },
    Execute {
        body: String,
        arguments: String,
        completion: Option<std::sync::mpsc::Sender<Reply>>,
    },
}

pub enum WebDriverRead {
    Text,
    Attribute(String),
    Property(String),
    Css(String),
    Name,
    Rect,
}

impl Session {
    pub fn webdriver_command(
        &self,
        frame: Option<u64>,
        command: WebDriverCommand,
    ) -> (Reply, dom::Document, Vec<String>) {
        // Use the same task and microtask checkpoints as a console operation,
        // retaining protocol errors separately from JS display strings.
        let (tx, rx) = std::sync::mpsc::channel();
        let (out, doc, console) = self.run(move |ctx| {
            let result = iframe::in_frame(ctx, frame, move |ctx| dispatch(ctx, command))
                .unwrap_or(Err(Error::NoSuchWindow));
            let _ = tx.send(result);
            Ok(Value::Undefined)
        });
        let result = match out.error {
            Some(message) => Err(Error::Script(message)),
            None => rx.try_recv().unwrap_or(Err(Error::NoSuchWindow)),
        };
        (result, doc, console)
    }
}

fn script_error(ctx: &mut Ctx, err: Value) -> Error {
    Error::Script(err.to_rust_string_lossy(ctx))
}

fn dispatch(ctx: &mut Ctx, command: WebDriverCommand) -> Reply {
    let state = host_state(ctx);
    let value = match command {
        WebDriverCommand::Source => {
            let doc = state.doc.borrow();
            let html = doc
                .get(doc.root())
                .children
                .iter()
                .copied()
                .find(|&n| matches!(doc.get(n).data, dom::NodeData::Element(_)))
                .map(|id| outer_html(&doc, id))
                .unwrap_or_default();
            Value::str(html)
        }
        WebDriverCommand::Find {
            selector,
            link,
            all,
        } => {
            let (root, ids) = {
                let doc = state.doc.borrow();
                let root = doc.root();
                let matches = style::query_snapshot(&doc, root, &selector, doc.fragment_target())
                    .ok_or(Error::InvalidSelector)?;
                (root, matches.nodes)
            };
            let ids =
                collections::queries::scoped(ctx, root, ids).map_err(|e| script_error(ctx, e))?;
            let mut nodes = Vec::new();
            for id in ids {
                if let Some((text, partial)) = &link {
                    let actual = text_content(&state.doc.borrow(), id);
                    let matches = if *partial {
                        actual.contains(text)
                    } else {
                        actual.trim() == text.trim()
                    };
                    if !matches {
                        continue;
                    }
                }
                nodes.push(creation::document::wrap(ctx, id).map_err(|e| script_error(ctx, e))?);
                if !all {
                    break;
                }
            }
            if all {
                ctx.make_array(nodes)
            } else {
                nodes.pop().unwrap_or(Value::Null)
            }
        }
        WebDriverCommand::Read { handle, field } => {
            let node = shadow::element(ctx, handle)?;
            let id = shadow::node_id(ctx, &node)?;
            read(ctx, node, id, field).map_err(|e| script_error(ctx, e))?
        }
        WebDriverCommand::Execute {
            body,
            arguments,
            completion,
        } => execute(ctx, body, arguments, completion).map_err(|e| script_error(ctx, e))?,
    };
    serialize(ctx, value)
}

fn read(ctx: &mut Ctx, node: Value, id: dom::NodeId, field: WebDriverRead) -> Result<Value, Value> {
    let state = host_state(ctx);
    match field {
        WebDriverRead::Text => Ok(Value::str(
            style_query::rendered_text(&state, id)
                .unwrap_or_else(|| text_content(&state.doc.borrow(), id)),
        )),
        WebDriverRead::Attribute(name) => {
            let getter = ctx
                .realm_value_for_host(&ctx.global_this(), "getAttribute")
                .ok_or(Value::Null)?;
            ctx.invoke(getter, node, &[Value::str(name)])
        }
        WebDriverRead::Property(name) => ctx.member_get(&node, &name),
        WebDriverRead::Css(name) => computed::property_value(ctx, node, name),
        WebDriverRead::Name => {
            let doc = state.doc.borrow();
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                return Ok(Value::Null);
            };
            Ok(Value::str(el.tag.to_ascii_lowercase()))
        }
        WebDriverRead::Rect => {
            let rect = environment::scroll::rect(ctx, node, "getBoundingClientRect", &[])?;
            let mut fields = Vec::new();
            for key in ["x", "y", "width", "height"] {
                fields.push((key, ctx.member_get(&rect, key)?));
            }
            object(ctx, &fields)
        }
    }
}

fn intrinsic(ctx: &mut Ctx, key: &str, args: &[Value]) -> Result<Value, Value> {
    let function = ctx
        .realm_value_for_host(&ctx.global_this(), key)
        .ok_or(Value::Null)?;
    ctx.invoke(function, Value::Undefined, args)
}

fn serialize(ctx: &mut Ctx, value: Value) -> Reply {
    let replacer = ctx.new_native_fn("webdriverReference", 2, Rc::new(shadow::encode));
    let json = intrinsic(ctx, "webdriver.stringify", &[value, replacer])
        .map_err(|e| script_error(ctx, e))?;
    Ok(json.to_rust_string_lossy(ctx))
}

// The protocol layer has already validated each reference and mapped it to
// a local handle. A JSON reviver restores live objects at arbitrary depth.
fn revive(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let value = args.get(1).cloned().unwrap_or(Value::Undefined);
    if value.as_obj().is_some() {
        let handle = ctx.member_get(&value, shadow::ELEMENT)?;
        if handle.is_string() && ctx.has_own_value(&value, &Value::str(shadow::ELEMENT))? {
            let handles = webdriver_handles(ctx);
            let key = handle.to_rust_string_lossy(ctx);
            return ctx.member_get(&handles, &key);
        }
    }
    Ok(value)
}

fn execute(
    ctx: &mut Ctx,
    body: String,
    arguments: String,
    completion: Option<std::sync::mpsc::Sender<Reply>>,
) -> Result<Value, Value> {
    let reviver = ctx.new_native_fn("webdriverArgument", 2, Rc::new(revive));
    let array = intrinsic(ctx, "webdriver.parse", &[Value::str(arguments), reviver])?;
    let len = ctx
        .member_get(&array, "length")?
        .as_num_opt()
        .ok_or(Value::Null)? as usize;
    let mut args = (0..len)
        .map(|i| ctx.member_get_index(&array, i))
        .collect::<Result<Vec<_>, _>>()?;
    let function = intrinsic(ctx, "webdriver.function", &[Value::str(body)])?;
    let Some(reply) = completion else {
        return ctx.invoke(function, Value::Null, &args);
    };
    // A timed-out invocation can never complete a later command. Take the
    // sender before serialization, which can re-enter the callback via getters.
    let reply = Rc::new(RefCell::new(Some(reply)));
    let callback = reply.clone();
    args.push(ctx.new_native_fn(
        "webdriverComplete",
        1,
        Rc::new(move |ctx, _, args| {
            let sender = callback.borrow_mut().take();
            if let Some(sender) = sender {
                let value = args.first().cloned().unwrap_or(Value::Null);
                let _ = sender.send(serialize(ctx, value));
            }
            Ok(Value::Undefined)
        }),
    ));
    if let Err(err) = ctx.invoke(function, Value::Null, &args) {
        if reply.borrow().is_some() {
            return Err(err);
        }
    }
    Ok(Value::Null)
}
