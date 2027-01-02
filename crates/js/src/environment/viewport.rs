//! Live CSSOM View metrics and MediaQueryList listeners.
use super::*;

struct Viewport {
    width: f64,
    height: f64,
    dpr: f64,
}
impl Viewport {
    fn current(ctx: &mut Ctx) -> Js<Self> {
        let number = |ctx: &mut Ctx, key: &str, default: f64| -> Js<f64> {
            let v = global(ctx, key)?;
            let n = ctx.coerce_number(&v)?;
            Ok(if n.is_nan() || n == 0. { default } else { n })
        };
        Ok(Self {
            width: number(ctx, "innerWidth", 0.)?,
            height: number(ctx, "innerHeight", 0.)?,
            dpr: number(ctx, "devicePixelRatio", 1.)?,
        })
    }
    fn matches(&self, query: &str) -> bool {
        query.trim().is_empty()
            || query.to_ascii_lowercase().split(',').any(|q| {
                let q = q
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace(")and ", ") and ");
                let neg = q.starts_with("not ");
                let q = q.strip_prefix("not ").unwrap_or(&q);
                let q = q.strip_prefix("only ").unwrap_or(q);
                neg != q.split(" and ").all(|part| self.feature(part.trim()))
            })
    }
    fn feature(&self, q: &str) -> bool {
        let Some(inner) = q.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
            return matches!(q, "all" | "screen");
        };
        let (name, val) = inner.split_once(':').unwrap_or((inner, ""));
        let (name, val) = (name.trim(), val.trim());
        let numeric = |s: &str| {
            s.trim()
                .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
                .parse::<f64>()
                .unwrap_or(f64::NAN)
        };
        let compare = |actual: f64, want: f64, tolerance: f64| {
            if name.starts_with("min-") {
                actual >= want
            } else if name.starts_with("max-") {
                actual <= want
            } else {
                actual == want || (actual - want).abs() < tolerance
            }
        };
        let pixels = || numeric(val) * if val.ends_with("em") { 16. } else { 1. };
        match name {
            "width" | "min-width" | "max-width" | "device-width" | "min-device-width"
            | "max-device-width" => compare(self.width, pixels(), 0.),
            "height" | "min-height" | "max-height" | "device-height" | "min-device-height"
            | "max-device-height" => compare(self.height, pixels(), 0.),
            "aspect-ratio" | "min-aspect-ratio" | "max-aspect-ratio" => {
                let ratio = val
                    .split_once('/')
                    .map_or_else(|| numeric(val), |(a, b)| numeric(a) / numeric(b));
                compare(
                    if self.height == 0. {
                        0.
                    } else {
                        self.width / self.height
                    },
                    ratio,
                    0.01,
                )
            }
            "orientation" => {
                val == if self.width >= self.height {
                    "landscape"
                } else {
                    "portrait"
                }
            }
            "resolution" | "min-resolution" | "max-resolution" => compare(
                self.dpr,
                numeric(val)
                    / if val.ends_with("dpi") {
                        96.
                    } else if val.ends_with("dpcm") {
                        37.8
                    } else {
                        1.
                    },
                0.01,
            ),
            "prefers-color-scheme" => {
                val.is_empty() || val == if color_scheme_dark() { "dark" } else { "light" }
            }
            "prefers-reduced-motion" => {
                let reduced = prefers_reduced_motion();
                if val.is_empty() {
                    reduced
                } else {
                    val == if reduced { "reduce" } else { "no-preference" }
                }
            }
            "prefers-contrast" => {
                let pref = prefers_contrast();
                if val.is_empty() {
                    pref != style::ContrastPreference::NoPreference
                } else {
                    val == match pref {
                        style::ContrastPreference::NoPreference => "no-preference",
                        style::ContrastPreference::More => "more",
                        style::ContrastPreference::Less => "less",
                        style::ContrastPreference::Custom => "custom",
                    }
                }
            }
            "forced-colors" => {
                let active = forced_colors();
                if val.is_empty() {
                    active
                } else {
                    val == if active { "active" } else { "none" }
                }
            }
            "hover" | "any-hover" => matches!(val, "" | "hover"),
            "pointer" | "any-pointer" => matches!(val, "" | "fine"),
            "display-mode" => val == "browser",
            "scripting" => matches!(val, "" | "enabled"),
            "update" => matches!(val, "" | "fast"),
            "color" => val.is_empty() || numeric(val) > 0.,
            "color-gamut" => val == "srgb",
            _ => false,
        }
    }
}
fn listeners(ctx: &mut Ctx, mql: &Value) -> Js {
    let registry = collections::root(ctx, "media.listeners");
    ctx.invoke(
        collections::root(ctx, "collections.get"),
        registry,
        std::slice::from_ref(mql),
    )
}
fn listen(ctx: &mut Ctx, mql: Value, op: &str, args: &[Value]) -> Js {
    let list = listeners(ctx, &mql)?;
    if list.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    if op == "dispatchEvent" {
        return Ok(Bool(false));
    }
    let event = op.ends_with("EventListener");
    if event && !matches!(arg(args,0),Value::Str(s) if &**s=="change") {
        return Ok(Undefined);
    }
    let callback = arg(args, usize::from(event));
    if !callback.is_callable() {
        return Ok(Undefined);
    }
    if op.starts_with("add") {
        invoke(ctx, &list, "push", std::slice::from_ref(callback))?;
    } else {
        let index = invoke(ctx, &list, "indexOf", std::slice::from_ref(callback))?;
        if index.as_num_opt().is_some_and(|i| i >= 0.) {
            invoke(ctx, &list, "splice", &[index, Num(1.)])?;
        }
    }
    Ok(Undefined)
}
fn update(ctx: &mut Ctx, mql: Value, query: &str, media: &str) -> Js {
    let now = Viewport::current(ctx)?.matches(query);
    if flag(ctx, &mql, "__last")? == now {
        return Ok(Undefined);
    }
    ctx.member_set(&mql, "__last", Bool(now))?;
    let ev = object(
        ctx,
        &[
            ("type", Value::str("change")),
            ("media", Value::str(media)),
            ("matches", Bool(now)),
            ("target", mql.clone()),
            ("currentTarget", mql.clone()),
            ("bubbles", Bool(false)),
            ("cancelable", Bool(false)),
        ],
    )?;
    let _ = invoke(ctx, &mql, "onchange", std::slice::from_ref(&ev));
    let list = listeners(ctx, &mql)?;
    let snapshot = ctx.invoke(collections::root(ctx, "collections.slice"), list, &[])?;
    let n = ctx
        .member_get(&snapshot, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    for i in 0..n {
        let cb = ctx.member_get(&snapshot, &i.to_string())?;
        let _ = ctx.invoke(cb, mql.clone(), std::slice::from_ref(&ev));
    }
    Ok(Undefined)
}
fn match_media(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let _host = enter_host(ctx);
    let q = arg(args, 0);
    let media: Rc<str> = css::recover_media_query_list(&ctx.coerce_string(q)?).into();
    let query = if matches!(q, Null | Undefined) {
        Rc::from("")
    } else {
        media.clone()
    };
    let mql = ctx.new_object_with_proto(&collections::root(ctx, "media.prototype"));
    ctx.member_set(&mql, "media", Value::str(&*media))?;
    ctx.member_set(&mql, "onchange", Null)?;
    let list = ctx.make_array(vec![]);
    ctx.invoke(
        collections::root(ctx, "collections.set"),
        collections::root(ctx, "media.listeners"),
        &[mql.clone(), list],
    )?;
    let now = Viewport::current(ctx)?.matches(&query);
    hidden(ctx, &mql, "__last", Bool(now))?;
    let q = query.clone();
    let get = ctx.new_native_fn(
        "get matches",
        0,
        Rc::new(move |ctx, _, _| Ok(Bool(Viewport::current(ctx)?.matches(&q)))),
    );
    ctx.define_accessor_value(&mql, "matches", Some(get), None, true);
    let f = ctx.new_native_fn(
        "__reeval",
        0,
        Rc::new(move |ctx, obj, _| update(ctx, obj, &query, &media)),
    );
    hidden(ctx, &mql, "__reeval", f)?;
    let registry = collections::root(ctx, "media.registry");
    invoke(ctx, &registry, "push", std::slice::from_ref(&mql))?;
    Ok(mql)
}
fn changed(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let _host = enter_host(ctx);
    let registry = collections::root(ctx, "media.registry");
    let n = ctx
        .member_get(&registry, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    for i in 0..n {
        let mql = ctx.member_get(&registry, &i.to_string())?;
        let _ = invoke(ctx, &mql, "__reeval", &[]);
    }
    Ok(Undefined)
}
const VISUAL: &str = "window.visualViewport";

fn install_visual_viewport(ctx: &mut Ctx, g: &Value) -> Js<()> {
    wrappers::Interfaces::new(ctx)?.install(ctx, "VisualViewport", Some("EventTarget"), true)?;
    let viewport = instance(ctx, "VisualViewport")?;
    events::handlers::target(ctx, &viewport)?;
    ctx.set_realm_value_for_host(g, VISUAL, viewport);
    let get = ctx.new_native_fn(
        "get visualViewport",
        0,
        Rc::new(|ctx, _, _| Ok(collections::root(ctx, VISUAL))),
    );
    ctx.define_accessor_value(g, "visualViewport", Some(get), None, true);
    let proto = prototype(ctx, "VisualViewport")?;
    for key in [
        "width",
        "height",
        "offsetLeft",
        "offsetTop",
        "pageLeft",
        "pageTop",
        "scale",
    ] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, this, _| {
                if !ctx.values_strict_equal(&this, &collections::root(ctx, VISUAL)) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                // Desktop has no independent pinch zoom or visual viewport pan.
                match key {
                    "width" => global(ctx, "innerWidth"),
                    "height" => global(ctx, "innerHeight"),
                    "pageLeft" => global(ctx, "scrollX"),
                    "pageTop" => global(ctx, "scrollY"),
                    "scale" => Ok(Num(1.)),
                    _ => Ok(Num(0.)),
                }
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    Ok(())
}

fn resize(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let before = Viewport::current(ctx)?;
    let g = ctx.global_this();
    for (i, names) in [
        "innerWidth outerWidth",
        "innerHeight outerHeight",
        "devicePixelRatio",
    ]
    .iter()
    .enumerate()
    {
        if let Some(n) = arg(args, i).as_num_opt().filter(|n| *n > 0.) {
            for key in names.split_whitespace() {
                ctx.member_set(&g, key, Num(n))?;
            }
        }
    }
    let after = Viewport::current(ctx)?;
    let _ = call(ctx, "__mediaChanged", &[]);
    if let Ok(e) =
        global(ctx, "Event").and_then(|ctor| ctx.construct_value(ctor, &[Value::str("resize")]))
    {
        let _ = call(ctx, "dispatchEvent", &[e]);
        if before.width != after.width || before.height != after.height {
            let viewport = collections::root(ctx, VISUAL);
            let event = event(ctx, "Event", "resize", &[])?;
            invoke(ctx, &viewport, "dispatchEvent", &[event])?;
        }
    }
    Ok(Undefined)
}
pub(super) fn scroll(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    let _host = enter_host(ctx);
    let first = arg(args, 0);
    let (x, y) = if first.as_obj().is_some() && !first.is_callable() {
        (
            ctx.member_get(first, "left")?,
            ctx.member_get(first, "top")?,
        )
    } else {
        (first.clone(), arg(args, 1).clone())
    };
    let state = host_state(ctx);
    let mut offset_xy = (state.viewport_scroll_x.get(), state.viewport_scroll_y.get());
    for (horizontal, value) in [(true, x), (false, y)] {
        if matches!(value, Undefined) {
            continue;
        }
        let mut offset = ctx.coerce_number(&value)?;
        if !offset.is_finite() {
            offset = 0.;
        }
        if op == "scrollBy" {
            let state = host_state(ctx);
            offset += f64::from(if horizontal {
                state.viewport_scroll_x.get()
            } else {
                state.viewport_scroll_y.get()
            });
        }
        let target = offset.max(0.).round() as f32;
        if horizontal {
            let state = host_state(ctx);
            crate::forced_layout::ensure_layout_fresh(&state);
            let reversed = crate::style_query::with_metric_styles(&state, None, |doc, styles| {
                layout::principal_style(doc, styles).1.is_some_and(|cs| {
                    if cs.writing_mode == style::WritingMode::HorizontalTb {
                        cs.direction == style::Direction::Rtl
                    } else {
                        cs.writing_mode.block_reversed()
                    }
                })
            });
            let viewport = Viewport::current(ctx)?.width as f32;
            // Initial script can scroll before the first frame has published
            // document dimensions. Include freshly laid-out overflow then.
            let range = state.layout_rects.borrow().values().fold(
                (state.doc_width.get() - viewport).max(0.),
                |range, &(x, _, w, _)| {
                    range.max(if reversed {
                        (-x).max(w - viewport)
                    } else {
                        x + w - viewport
                    })
                },
            );
            let target = if reversed {
                (offset.round() as f32).clamp(-range, 0.)
            } else {
                target.min(range)
            };
            state.viewport_scroll_x.set(target);
            offset_xy.0 = target;
            crate::set_pending_scroll_x(target);
        } else {
            state.viewport_scroll_y.set(target);
            offset_xy.1 = target;
            set_pending_scroll(target);
        }
    }
    super::scroll::viewport_markers(ctx, offset_xy);
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    install_visual_viewport(ctx, g)?;
    for k in ["screenX", "screenLeft", "screenY", "screenTop"] {
        let get = ctx.new_native_fn(
            k,
            0,
            Rc::new(move |ctx, _, _| {
                let _host = enter_host(ctx);
                let (x, y) = crate::window_position();
                Ok(Num(if matches!(k, "screenX" | "screenLeft") {
                    x
                } else {
                    y
                } as f64))
            }),
        );
        ctx.define_accessor_value(g, k, Some(get), None, false);
    }
    for k in ["scrollX", "pageXOffset", "scrollY", "pageYOffset"] {
        let f = ctx.new_native_fn(
            k,
            0,
            Rc::new(move |ctx, _, _| {
                let state = host_state(ctx);
                Ok(Num(f64::from(if matches!(k, "scrollX" | "pageXOffset") {
                    state.viewport_scroll_x.get()
                } else {
                    state.viewport_scroll_y.get()
                })))
            }),
        );
        ctx.define_accessor_value(g, k, Some(f), None, false);
    }
    methods(ctx, g, &[("scrollTo", 2), ("scrollBy", 2)], scroll)?;
    let f = global(ctx, "scrollTo")?;
    ctx.member_set(g, "scroll", f)?;
    let registry = ctx.make_array(vec![]);
    let weak = global(ctx, "WeakMap")?;
    let listeners = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(g, "media.registry", registry);
    ctx.set_realm_value_for_host(g, "media.listeners", listeners);
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "MediaQueryList", Some("EventTarget"), true)?;
    let proto = prototype(ctx, "MediaQueryList")?;
    methods(
        ctx,
        &proto,
        &[
            ("addEventListener", 2),
            ("removeEventListener", 2),
            ("addListener", 1),
            ("removeListener", 1),
            ("dispatchEvent", 0),
        ],
        listen,
    )?;
    ctx.set_realm_value_for_host(g, "media.prototype", proto);
    let f = ctx.new_native_fn("matchMedia", 1, Rc::new(match_media));
    ctx.member_set(g, "matchMedia", f)?;
    let f = ctx.new_native_fn("__mediaChanged", 0, Rc::new(changed));
    set_host_value(ctx, "__mediaChanged", f)?;
    let f = ctx.new_native_fn("__viewportChanged", 3, Rc::new(resize));
    set_host_value(ctx, "__viewportChanged", f)
}
