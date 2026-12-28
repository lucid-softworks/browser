//! SVG element attributes, document access, and animation event interfaces.
use super::*;
pub(super) const NS: &str = "http://www.w3.org/2000/svg";
/// SVG2 uses the unqualified attribute first. Re-evaluate the key for every
/// access because a retained SVGAnimatedString can outlive either attribute.
fn href_key(ctx: &mut Ctx, el: &Value) -> Js<String> {
    let id = aria::receiver(ctx, el)?;
    if let Some(key) = creation::by_ns(ctx, id, None, "href") {
        return Ok(key);
    }
    if let Some(key) = creation::by_ns(ctx, id, Some("http://www.w3.org/1999/xlink"), "href") {
        return Ok(key);
    }
    // Parsed SVG may store a qualified name without namespace metadata.
    Ok(creation::by_ns(ctx, id, None, "xlink:href").unwrap_or_else(|| "href".to_owned()))
}
pub(super) fn href(ctx: &mut Ctx, el: &Value) -> Js {
    let key = href_key(ctx, el)?;
    attr(ctx, el, &key)
}
pub(super) fn set_href(ctx: &mut Ctx, el: &Value, value: Value) -> Js {
    let key = href_key(ctx, el)?;
    write(ctx, el, &key, value)
}
pub(super) fn target(ctx: &mut Ctx, el: &Value) -> Js {
    if let Value::Str(h) = href(ctx, el)? {
        if let Some(id) = h.strip_prefix('#') {
            let doc = ctx.member_get(el, "ownerDocument")?;
            return invoke(ctx, &doc, "getElementById", &[Value::str(id)]);
        }
    }
    Ok(Null)
}
fn link(ctx: &mut Ctx, el: &Value) -> Js {
    let mut h = href(ctx, el)?;
    if matches!(h, Null | Undefined) {
        h = Value::str("")
    }
    let doc = ctx.member_get(el, "ownerDocument")?;
    let mut base = ctx.member_get(&doc, "baseURI")?;
    if !base.boolean_value(ctx) {
        base = ctx.member_get(&doc, "URL")?;
    }
    let ctor = ctx.member_get(&ctx.global_this(), "URL")?;
    ctx.construct_value(ctor, &[h, base])
}
fn events(ctx: &mut Ctx) -> Js<()> {
    for (class, field, slot) in [
        ("TimeEvent", "view", "__view"),
        ("TimeEvent", "detail", "__detail"),
        ("ShadowAnimation", "sourceAnimation", "__sourceAnimation"),
    ] {
        let p = proto(ctx, class)?;
        accessor(
            ctx,
            &p,
            field,
            Rc::new(move |ctx, obj, _| {
                let value = ctx.member_get(&obj, slot)?;
                Ok(if value.boolean_value(ctx) {
                    value
                } else if field == "detail" {
                    Num(0.)
                } else {
                    Null
                })
            }),
            None,
        );
    }
    let p = proto(ctx, "TimeEvent")?;
    operation(
        ctx,
        &p,
        "initTimeEvent",
        1,
        Rc::new(|ctx, obj, args| {
            let detail = ctx.coerce_number(args.get(2).unwrap_or(&Undefined))?;
            wrappers::hidden(ctx, &obj, "__view", args.get(1).cloned().unwrap_or(Null))?;
            wrappers::hidden(
                ctx,
                &obj,
                "__detail",
                Num(detail.trunc().rem_euclid(4294967296.) as u32 as i32 as f64),
            )?;
            Ok(Undefined)
        }),
    )?;
    let anim = proto(ctx, "SVGAnimationElement")?;
    accessor(
        ctx,
        &anim,
        "targetElement",
        Rc::new(|ctx, el, _| {
            if matches!(href(ctx,&el)?,Value::Str(s) if s.starts_with('#')) {
                target(ctx, &el)
            } else {
                ctx.member_get(&el, "parentElement")
            }
        }),
        None,
    );
    for field in ["onbegin", "onend", "onrepeat"] {
        accessor(
            ctx,
            &anim,
            field,
            Rc::new(move |ctx, el, _| {
                let map = ctx.member_get(&el, "__eh")?;
                if matches!(map, Undefined | Null) {
                    return Ok(Null);
                }
                let v = ctx.member_get(&map, field)?;
                Ok(if v.is_callable() { v } else { Null })
            }),
            Some(Rc::new(move |ctx, el, args| {
                let mut map = ctx.member_get(&el, "__eh")?;
                if matches!(map, Undefined | Null) {
                    map = ctx.new_object_with_proto(&Null);
                    wrappers::hidden(ctx, &el, "__eh", map.clone())?;
                }
                ctx.member_set(
                    &map,
                    field,
                    if args[0].is_callable() {
                        args[0].clone()
                    } else {
                        Null
                    },
                )?;
                Ok(Undefined)
            })),
        );
    }
    Ok(())
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    events(ctx)?;
    for (class, fields) in [
        ("SVGMarkerElement", "orient"),
        (
            "SVGAElement",
            "download ping rel hreflang type referrerPolicy",
        ),
        ("SVGStyleElement", "type media title"),
        ("SVGScriptElement", "type crossOrigin"),
        ("SVGImageElement", "crossOrigin"),
    ] {
        let p = proto(ctx, class)?;
        for key in fields.split_whitespace() {
            let name = match key {
                "crossOrigin" => "crossorigin",
                "referrerPolicy" => "referrerpolicy",
                _ => key,
            };
            let nullable = class == "SVGImageElement";
            accessor(
                ctx,
                &p,
                key,
                Rc::new(move |ctx, el, _| {
                    Ok(match attr(ctx, &el, name)? {
                        Null | Undefined if nullable => Null,
                        Null | Undefined => Value::str(""),
                        v => v,
                    })
                }),
                Some(Rc::new(move |ctx, el, args| {
                    let v = if nullable && matches!(args[0], Null | Undefined) {
                        Value::str("")
                    } else {
                        Value::str(ctx.coerce_string(&args[0])?)
                    };
                    write(ctx, &el, name, v)
                })),
            );
        }
    }
    let p = proto(ctx, "SVGAElement")?;
    for key in [
        "protocol", "username", "password", "host", "hostname", "port", "pathname", "search",
        "hash", "origin",
    ] {
        let set: Rc<Callback> = Rc::new(move |ctx, el, args| {
            if let Ok(url) = link(ctx, &el) {
                ctx.member_set(&url, key, args[0].clone())?;
                let h = ctx.member_get(&url, "href")?;
                set_href(ctx, &el, h)?;
            }
            Ok(Undefined)
        });
        accessor(
            ctx,
            &p,
            key,
            Rc::new(move |ctx, el, _| match link(ctx, &el) {
                Ok(url) => ctx.member_get(&url, key),
                Err(_) => Ok(Value::str("")),
            }),
            (key != "origin").then_some(set),
        );
    }
    let style = proto(ctx, "SVGStyleElement")?;
    accessor(
        ctx,
        &style,
        "disabled",
        Rc::new(|ctx, el, _| Ok(Bool(ctx.member_get(&el, "__disabled")?.boolean_value(ctx)))),
        Some(Rc::new(|ctx, el, args| {
            let v = args[0].boolean_value(ctx);
            wrappers::hidden(ctx, &el, "__disabled", Bool(v))?;
            Ok(Undefined)
        })),
    );
    let p = proto(ctx, "SVGUseElement")?;
    for key in ["instanceRoot", "animatedInstanceRoot"] {
        accessor(ctx, &p, key, Rc::new(|_, _, _| Ok(Null)), None);
    }
    let p = proto(ctx, "SVGMarkerElement")?;
    operation(
        ctx,
        &p,
        "setOrientToAuto",
        0,
        Rc::new(|ctx, el, _| write(ctx, &el, "orient", Value::str("auto"))),
    )?;
    operation(
        ctx,
        &p,
        "setOrientToAngle",
        1,
        Rc::new(|ctx, el, args| {
            let mut v = args[0].clone();
            if v.boolean_value(ctx) {
                let value = ctx.member_get(&v, "value")?;
                if !matches!(value, Undefined | Null) {
                    v = value
                }
            }
            let text = ctx.coerce_string(&v)?;
            write(ctx, &el, "orient", Value::str(text))
        }),
    )?;
    let p = proto(ctx, "Document")?;
    let get = ctx.new_native_fn(
        "get rootElement",
        0,
        Rc::new(|ctx, obj, _| {
            if ctx.member_get(&obj, "nodeType")?.as_num_opt() != Some(9.) {
                return Err(ctx.make_error("TypeError", "Illegal invocation"));
            }
            let el = ctx.member_get(&obj, "documentElement")?;
            if el.boolean_value(ctx)
                && matches!(ctx.member_get(&el,"namespaceURI")?,Value::Str(s) if &*s==NS)
            {
                Ok(el)
            } else {
                Ok(Null)
            }
        }),
    );
    ctx.define_accessor_value(&p, "rootElement", Some(get), None, true);
    let svg = proto(ctx, "SVGSVGElement")?;
    for (key, n) in [
        ("createSVGPoint", 0),
        ("createSVGRect", 0),
        ("createSVGMatrix", 0),
        ("createSVGTransform", 0),
        ("getElementById", 1),
        ("suspendRedraw", 1),
    ] {
        operation(
            ctx,
            &svg,
            key,
            n,
            Rc::new(move |ctx, el, args| match key {
                "createSVGPoint" => geometry::make(ctx, "SVGPoint", &[0.; 2]),
                "createSVGRect" => geometry::make(ctx, "SVGRect", &[0.; 4]),
                "createSVGMatrix" => matrix::Matrix::IDENTITY.object(ctx),
                "createSVGTransform" => matrix::make(ctx, "matrix", &matrix::Matrix::IDENTITY.0),
                "getElementById" => {
                    let doc = ctx.member_get(&el, "ownerDocument")?;
                    invoke(ctx, &doc, key, args)
                }
                _ => Ok(Num(0.)),
            }),
        )?;
    }
    accessor(
        ctx,
        &svg,
        "currentScale",
        Rc::new(|ctx, el, _| {
            let v = ctx.member_get(&el, "__curScale")?;
            Ok(if v.boolean_value(ctx) { v } else { Num(1.) })
        }),
        Some(Rc::new(|ctx, el, args| {
            let n = ctx.coerce_number(&args[0])?;
            wrappers::hidden(ctx, &el, "__curScale", Num(n))?;
            Ok(Undefined)
        })),
    );
    accessor(
        ctx,
        &svg,
        "currentTranslate",
        Rc::new(|ctx, el, _| {
            let mut point = ctx.member_get(&el, "__curTrans")?;
            if !point.boolean_value(ctx) {
                point = geometry::make(ctx, "SVGPoint", &[0., 0.])?;
                wrappers::hidden(ctx, &el, "__curTrans", point.clone())?;
            }
            Ok(point)
        }),
        None,
    );
    for (class, methods) in [
        (
            "SVGSVGElement",
            "unsuspendRedraw unsuspendRedrawAll forceRedraw deselectAll",
        ),
        (
            "SVGAnimationElement",
            "beginElement beginElementAt endElement endElementAt",
        ),
        ("SVGTextContentElement", "selectSubString"),
    ] {
        let p = proto(ctx, class)?;
        for method in methods.split_whitespace() {
            let arity = match method {
                "selectSubString" => 2,
                "beginElementAt" | "endElementAt" | "unsuspendRedraw" => 1,
                _ => 0,
            };
            operation(ctx, &p, method, arity, Rc::new(|_, _, _| Ok(Undefined)))?;
        }
    }
    Ok(())
}
