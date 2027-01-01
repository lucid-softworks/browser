use super::*;
use block::{Block, Kind};

/// CSS Transitions matches the last applicable property and repeats the other lists.
fn transition_timing(
    before: &style::ComputedStyle,
    inline: &Block,
    name: &str,
    from: &str,
    to: &str,
) -> Option<(f64, f64, String, bool)> {
    let get = |key: &str, default: &str| {
        // Transition controls come from the after-change style. The last
        // flush may predate several inline writes in this same style change.
        inline
            .entries
            .get(key)
            .map(|(value, _)| value.clone())
            .or_else(|| before.extra_properties.get(key).cloned())
            .unwrap_or_else(|| default.to_string())
    };
    let properties = get("transition-property", "all");
    let index = syntax::split(&properties, |c| c == ',')
        .iter()
        .rposition(|p| *p == "all" || *p == name)?;
    let pick = |key: &str, default: &str| {
        let value = get(key, default);
        let list = syntax::split(&value, |c| c == ',');
        list.get(index % list.len().max(1))
            .copied()
            .unwrap_or(default)
            .to_string()
    };
    if style::discrete_animation_property(name, from, to)
        && pick("transition-behavior", "normal") != "allow-discrete"
    {
        return None;
    }
    let ms = |key: &str| {
        let time = pick(key, "0s");
        if let Some(ms) = time.strip_suffix("ms") {
            return ms.parse::<f64>().ok();
        }
        time.strip_suffix('s')?
            .parse::<f64>()
            .ok()
            .map(|n| n * 1000.)
    };
    let (duration, delay) = (ms("transition-duration")?, ms("transition-delay")?);
    (duration > 0. && duration + delay > 0.).then(|| {
        (
            duration,
            delay,
            pick("transition-timing-function", "ease"),
            pick("transition-behavior", "normal") == "allow-discrete",
        )
    })
}

struct Declaration {
    kind: Kind,
    cache: RefCell<Option<(Rc<str>, Block)>>,
}
impl Declaration {
    fn read(&self, ctx: &mut Ctx, target: &Value) -> Js<Block> {
        let rule = ctx.member_get(target, "__styleRule")?;
        let raw = if rule.as_obj().is_some() {
            ctx.member_get(&rule, "__body")?
        } else {
            let id = ctx.member_get(target, "__styleNode")?;
            let doc = global(ctx, "document")?;
            invoke(ctx, &doc, "__getAttr", &[id, Value::str("style")])?
        };
        let text = string(ctx, &raw)?;
        if let Some((s, block)) = &*self.cache.borrow() {
            if *s == text {
                return Ok(block.clone());
            }
        }
        let block = Block::parse(&text, self.kind);
        *self.cache.borrow_mut() = Some((text, block.clone()));
        Ok(block)
    }
    fn write(&self, ctx: &mut Ctx, target: &Value, block: Block, always: bool) -> Js {
        let text = block.text(false);
        if !always
            && self
                .cache
                .borrow()
                .as_ref()
                .is_some_and(|(_, prev)| prev.text(false) == text)
        {
            return Ok(Undefined);
        }
        let rule = ctx.member_get(target, "__styleRule")?;
        let v = Value::str(text.as_str());
        if rule.as_obj().is_some() {
            ctx.member_set(&rule, "__body", v)?;
            hidden(ctx, &rule, "__serializedBody", Undefined)?;
            let sheet = ctx.member_get(&rule, "__sheet")?;
            sheet::dirty(ctx, &sheet)?;
        } else {
            let id = ctx.member_get(target, "__styleNode")?;
            let doc = global(ctx, "document")?;
            let mut transitions = Vec::new();
            if let Some(node) = wrappers::node_id(ctx, &id) {
                before_change_style(&host_state(ctx), node, |before| {
                    if !before.extra_properties.contains_key("transition-duration")
                        && !block.entries.contains_key("transition-duration")
                    {
                        return;
                    }
                    let previous = self.cache.borrow();
                    for (name, (to, _)) in &block.entries {
                        if name.starts_with("transition")
                            || previous
                                .as_ref()
                                .and_then(|(_, old)| old.entries.get(name))
                                .is_some_and(|(value, _)| value == to)
                        {
                            continue;
                        }
                        let from = if name == "line-height" {
                            before.animation_line_height()
                        } else {
                            before.get_property(name)
                        };
                        if !from.is_empty() && &from != to {
                            if let Some(timing) = transition_timing(before, &block, name, &from, to)
                            {
                                transitions.push((name, from, to, timing));
                            }
                        }
                    }
                });
            }
            invoke(
                ctx,
                &doc,
                "__setAttr",
                &[id.clone(), Value::str("style"), v],
            )?;
            for (name, from, to, timing) in transitions {
                animation::start_transition(ctx, id.clone(), name, &from, to, timing)?;
            }
        }
        *self.cache.borrow_mut() = Some((text.into(), block));
        let _ = call(ctx, "__scheduleMODelivery", &[]);
        Ok(Undefined)
    }
    fn dispatch(&self, ctx: &mut Ctx, target: Value, op: &str, args: &[Value]) -> Js {
        let _host = enter_host(ctx);
        if op == "set cssText" {
            let text = string(ctx, arg(args, 0))?;
            return self.write(ctx, &target, Block::parse(&text, self.kind), true);
        }
        let mut block = self.read(ctx, &target)?;
        match op {
            "get length" => return Ok(Num(block.entries.len() as f64)),
            "get cssText" => return Ok(Value::str(block.text(true))),
            "item" => {
                let n = ctx.coerce_number(arg(args, 0))? as i64 as u32;
                return Ok(Value::str(
                    block
                        .entries
                        .get_index(n as usize)
                        .map_or("", |(k, _)| k.as_str()),
                ));
            }
            _ => {}
        }
        let name = syntax::property(&ctx.coerce_string(arg(args, 0))?);
        match op {
            "getPropertyValue" => Ok(Value::str(block.value(&name))),
            "getPropertyPriority" => Ok(Value::str(if block.important(&name) {
                "important"
            } else {
                ""
            })),
            "removeProperty" => {
                let old = block.value(&name);
                block.set(&name, "", false, false);
                self.write(ctx, &target, block, false)?;
                Ok(Value::str(old))
            }
            _ => {
                let value = string(ctx, arg(args, 1))?;
                let imp = string(ctx, arg(args, 2))?.eq_ignore_ascii_case("important");
                block.set(&name, &value, imp, false);
                self.write(ctx, &target, block, false)
            }
        }
    }
}
fn trap<const POSITION_TRY: bool>(ctx: &mut Ctx, _: Value, op: &'static str, args: &[Value]) -> Js {
    let [target, prop, ..] = args else {
        return Ok(Undefined);
    };
    let Value::Str(key) = prop else {
        return collections::reflect(ctx, op, &args[..args.len() - usize::from(op != "has")]);
    };
    if collections::reflect(ctx, "has", &args[..2])?.boolean_value(ctx) {
        return collections::reflect(ctx, op, &args[..if op == "set" { 3 } else { 2 }]);
    }
    if POSITION_TRY && !key.bytes().all(|b| b.is_ascii_digit()) {
        let supported = css::position_try_descriptor(&syntax::property(key));
        if op == "has" {
            return Ok(Bool(supported));
        }
        if !supported {
            return Ok(if op == "set" { Bool(true) } else { Undefined });
        }
    }
    match op {
        "has" => Ok(Bool(validation::known(&syntax::property(key)))),
        "set" => {
            invoke(ctx, target, "setProperty", &args[1..3])?;
            Ok(Bool(true))
        }
        _ => invoke(
            ctx,
            target,
            if !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()) {
                "item"
            } else {
                "getPropertyValue"
            },
            &args[1..2],
        ),
    }
}
pub(super) fn make(ctx: &mut Ctx, kind: Kind, fields: &[(&str, Value)]) -> Js {
    let (class, handler_key) = if kind == Kind::PositionTry {
        ("CSSPositionTryDescriptors", "cssom.positionTry")
    } else {
        ("CSSStyleDeclaration", "cssom.declaration")
    };
    let obj = instance(ctx, class)?;
    for (k, v) in fields {
        hidden(ctx, &obj, k, v.clone())?;
    }
    let decl = Rc::new(Declaration {
        kind,
        cache: RefCell::new(None),
    });
    let callback = |ctx: &mut Ctx, name: &'static str, n| {
        let decl = decl.clone();
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, target, args| decl.dispatch(ctx, target, name, args)),
        );
        bind(ctx, f, std::slice::from_ref(&obj))
    };
    for (op, n) in [
        ("getPropertyValue", 1),
        ("getPropertyPriority", 1),
        ("setProperty", 3),
        ("removeProperty", 1),
        ("item", 1),
    ] {
        let f = callback(ctx, op, n)?;
        hidden(ctx, &obj, op, f)?;
    }
    let length = callback(ctx, "get length", 0)?;
    let get = callback(ctx, "get cssText", 0)?;
    let set = callback(ctx, "set cssText", 1)?;
    ctx.define_accessor_value(&obj, "length", Some(length), None, false);
    ctx.define_accessor_value(&obj, "cssText", Some(get), Some(set), true);
    let handler = collections::root(ctx, handler_key);
    ctx.construct_value(collections::root(ctx, "computed.proxy"), &[obj, handler])
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let handler = ctx.new_object_with_proto(&Null);
    methods(
        ctx,
        &handler,
        &[("get", 3), ("set", 4), ("has", 2)],
        trap::<false>,
    )?;
    let g = ctx.global_this();
    ctx.set_realm_value_for_host(&g, "cssom.declaration", handler);
    let descriptors = ctx.new_object_with_proto(&Null);
    methods(
        ctx,
        &descriptors,
        &[("get", 3), ("set", 4), ("has", 2)],
        trap::<true>,
    )?;
    ctx.set_realm_value_for_host(&g, "cssom.positionTry", descriptors);
    let p = prototype(ctx, "Element")?;
    let get = ctx.new_native_fn(
        "get __styleObj",
        0,
        Rc::new(|ctx, el, _| {
            let id = ctx.member_get(&el, "__node")?;
            let state = reflection::wrapper_state(ctx, &el)?;
            let cached = ctx.member_get(&state, "__styleObj")?;
            if !matches!(cached, Undefined) {
                return Ok(cached);
            }
            let obj = make(ctx, Kind::Style, &[("__styleNode", id)])?;
            ctx.member_set(&state, "__styleObj", obj.clone())?;
            Ok(obj)
        }),
    );
    ctx.define_accessor_value(&p, "__styleObj", Some(get), None, false);
    Ok(())
}
