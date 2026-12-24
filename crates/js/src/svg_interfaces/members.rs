//! Install SVG WebIDL members once per realm. Keep callbacks for the remaining
//! animation and geometry code in a traced table, never inside native closures.
use super::*;
mod animation;
mod geometry;
mod matrix;
use Value::{Bool, Null, Num, Undefined};

type Js<T = Value> = Result<T, Value>;
type Callback = dyn Fn(&mut Ctx, Value, &[Value]) -> Js;

fn root(ctx: &Ctx, key: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), key)
        .expect("SVG realm intrinsic")
}
fn proto(ctx: &mut Ctx, name: &str) -> Js {
    let ctor = ctx.member_get(&ctx.global_this(), name)?;
    ctx.member_get(&ctor, "prototype")
}

fn checked(
    ctx: &Ctx,
    prototype: &Value,
    name: &str,
    arity: usize,
    callback: Rc<Callback>,
) -> Value {
    let weak = lumen::embed::WeakObject::new(prototype).expect("interface prototype");
    ctx.new_native_fn(
        name,
        arity,
        Rc::new(move |ctx, this, args| {
            let Some(expected) = weak.upgrade() else {
                return Err(ctx.make_error("TypeError", "Invalid receiver"));
            };
            let mut parent = ctx.prototype_of(&this);
            while ctx.object_addr(&parent) != ctx.object_addr(&expected) {
                if matches!(parent, Null) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                parent = ctx.prototype_of(&parent);
            }
            if args.len() < arity {
                return Err(ctx.make_error("TypeError", "Not enough arguments"));
            }
            callback(ctx, this, args)
        }),
    )
}

fn accessor(
    ctx: &Ctx,
    prototype: &Value,
    name: &str,
    get: Rc<Callback>,
    set: Option<Rc<Callback>>,
) {
    let getter = checked(ctx, prototype, &format!("get {name}"), 0, get);
    let setter = set.map(|f| checked(ctx, prototype, &format!("set {name}"), 1, f));
    ctx.define_accessor_value(prototype, name, Some(getter), setter, true);
}

fn operation(ctx: &mut Ctx, p: &Value, name: &str, n: usize, f: Rc<Callback>) -> Js<()> {
    let desc = ctx.new_object_with_proto(&Null);
    for prop in ["configurable", "writable", "enumerable"] {
        ctx.member_set(&desc, prop, Bool(true))?;
    }
    ctx.member_set(&desc, "value", checked(ctx, p, name, n, f))?;
    ctx.invoke(
        root(ctx, "browser.defineProperty"),
        Undefined,
        &[p.clone(), Value::str(name), desc],
    )?;
    Ok(())
}

fn wrap_script_members(ctx: &mut Ctx) -> Js<()> {
    let object = ctx.member_get(&ctx.global_this(), "Object")?;
    let names = ctx.member_get(&object, "getOwnPropertyNames")?;
    let descriptor = ctx.member_get(&object, "getOwnPropertyDescriptor")?;
    let mut functions = Vec::new();
    for &(interface, _) in INTERFACES {
        let p = proto(ctx, interface)?;
        let props = ctx.invoke(names.clone(), object.clone(), std::slice::from_ref(&p))?;
        let count = ctx
            .member_get(&props, "length")?
            .as_num_opt()
            .unwrap_or_default() as usize;
        for i in 0..count {
            let Value::Str(name) = ctx.member_get(&props, &i.to_string())? else {
                continue;
            };
            if &*name == "constructor" || name.starts_with("__") {
                continue;
            }
            let desc = ctx.invoke(
                descriptor.clone(),
                object.clone(),
                &[p.clone(), Value::Str(name.clone())],
            )?;
            if !ctx.member_get(&desc, "configurable")?.boolean_value(ctx) {
                continue;
            }
            let mut callback = |v: Value| -> Option<Rc<Callback>> {
                if !v.is_callable() {
                    return None;
                }
                let index = functions.len().to_string();
                functions.push(v);
                Some(Rc::new(move |ctx, this, args| {
                    let f = ctx.member_get(&root(ctx, "svg.callbacks"), &index)?;
                    ctx.invoke(f, this, args)
                }))
            };
            let method = ctx.member_get(&desc, "value")?;
            if let Some(f) = callback(method.clone()) {
                let n = ctx
                    .member_get(&method, "length")?
                    .as_num_opt()
                    .unwrap_or_default() as usize;
                operation(ctx, &p, &name, n, f)?;
            } else if let Some(get) = callback(ctx.member_get(&desc, "get")?) {
                let set = callback(ctx.member_get(&desc, "set")?);
                accessor(ctx, &p, &name, get, set);
            }
        }
    }
    let functions = ctx.make_array(functions);
    ctx.set_realm_value_for_host(&ctx.global_this(), "svg.callbacks", functions);
    Ok(())
}

fn invoke(ctx: &mut Ctx, obj: &Value, name: &str, args: &[Value]) -> Js {
    let f = ctx.member_get(obj, name)?;
    ctx.invoke(f, obj.clone(), args)
}
fn attr(ctx: &mut Ctx, el: &Value, name: &str) -> Js {
    let id = ctx.member_get(el, "__node")?;
    ctx.invoke(root(ctx, "svg.getAttr"), Undefined, &[id, Value::str(name)])
}
fn write(ctx: &mut Ctx, el: &Value, name: &str, value: Value) -> Js {
    let id = ctx.member_get(el, "__node")?;
    ctx.invoke(
        root(ctx, "svg.setAttr"),
        Undefined,
        &[id, Value::str(name), value],
    )
}

#[derive(Clone, Copy)]
enum Property {
    Length(&'static str),
    Factory(&'static str),
    Text,
    Integer,
    Boolean,
    Enum(&'static str, usize),
}

fn property(ctx: &mut Ctx, el: &Value, name: &str, kind: Property) -> Js {
    let mut cache = ctx.member_get(el, "__svgCache")?;
    if matches!(cache, Undefined | Null) {
        cache = ctx.new_object_with_proto(&Null);
        wrappers::hidden(ctx, el, "__svgCache", cache.clone())?;
    }
    let cached = ctx.member_get(&cache, name)?;
    if !matches!(cached, Undefined) {
        return Ok(cached);
    }
    let value = match kind {
        Property::Length(_) | Property::Factory(_) => {
            let (factory, extra) = match kind {
                Property::Length(default) => ("makeAnimatedLength", Value::str(default)),
                Property::Factory(f) => (f, Bool(name == "rotate")),
                _ => unreachable!(),
            };
            let extra = if factory == "makeAnimatedNumber" {
                Num(0.)
            } else {
                extra
            };
            invoke(
                ctx,
                &root(ctx, "svg.factories"),
                factory,
                &[el.clone(), Value::str(name), extra],
            )?
        }
        _ => {
            let interface = match kind {
                Property::Text => "SVGAnimatedString",
                Property::Integer => "SVGAnimatedInteger",
                Property::Boolean => "SVGAnimatedBoolean",
                _ => "SVGAnimatedEnumeration",
            };
            let attribute = match name {
                "className" => "class",
                "href" if matches!(attr(ctx, el, "href")?, Null | Undefined) => "xlink:href",
                _ => name,
            }
            .to_owned();
            let obj = ctx.new_object_with_proto(&root(ctx, interface));
            wrappers::hidden(ctx, &obj, "__element", el.clone())?;
            let read = attribute.clone();
            let get = ctx.new_native_fn(
                "get",
                0,
                Rc::new(move |ctx, this, _| {
                    let el = ctx.member_get(&this, "__element")?;
                    let value = attr(ctx, &el, &read)?;
                    let raw = match &value {
                        Value::Str(v) => &**v,
                        _ => "",
                    };
                    Ok(match kind {
                        Property::Boolean => Bool(raw == "true"),
                        Property::Integer => {
                            let n = ctx.invoke(
                                root(ctx, "svg.parseInt"),
                                Undefined,
                                &[value, Num(10.)],
                            )?;
                            Num(n.as_num_opt().filter(|v| !v.is_nan()).unwrap_or_default())
                        }
                        Property::Enum(keywords, default) => {
                            let index = if matches!(value, Undefined | Null) {
                                default
                            } else {
                                keywords
                                    .split_whitespace()
                                    .position(|s| s == raw)
                                    .map_or(0, |i| i + 1)
                            };
                            Num(index as f64)
                        }
                        _ => Value::str(raw),
                    })
                }),
            );
            let set = ctx.new_native_fn(
                "set",
                1,
                Rc::new(move |ctx, this, args| {
                    let el = ctx.member_get(&this, "__element")?;
                    let v = args.first().unwrap_or(&Undefined);
                    let value = match kind {
                        Property::Boolean => Value::str(if v.boolean_value(ctx) {
                            "true"
                        } else {
                            "false"
                        }),
                        Property::Integer => Value::str(
                            ((ctx.coerce_number(v)? % 4294967296.) as i64 as i32).to_string(),
                        ),
                        Property::Enum(keywords, _) => {
                            let n = ctx.coerce_number(v)? as usize;
                            let key = n
                                .checked_sub(1)
                                .and_then(|i| keywords.split_whitespace().nth(i))
                                .ok_or_else(|| {
                                    ctx.make_error("TypeError", "Invalid enumeration value")
                                })?;
                            Value::str(key)
                        }
                        _ if matches!(v, Null | Undefined) => Value::str(""),
                        _ => Value::str(ctx.coerce_string(v)?),
                    };
                    write(ctx, &el, &attribute, value)
                }),
            );
            wrappers::hidden(ctx, &obj, "__bget", get.clone())?;
            wrappers::hidden(ctx, &obj, "__aget", get)?;
            wrappers::hidden(ctx, &obj, "__bset", set)?;
            obj
        }
    };
    ctx.member_set(&cache, name, value.clone())?;
    Ok(value)
}

fn reflected(ctx: &mut Ctx, interface: &str, names: &'static str, kind: Property) -> Js<()> {
    let p = proto(ctx, interface)?;
    for name in names.split_whitespace() {
        accessor(
            ctx,
            &p,
            name,
            Rc::new(move |ctx, this, _| property(ctx, &this, name, kind)),
            None,
        );
    }
    Ok(())
}

fn install_reflections(ctx: &mut Ctx) -> Js<()> {
    use Property::*;
    for (tags, fields, default) in [
        ("rect", "x y width height rx ry", "0"),
        ("circle", "cx cy r", "0"),
        ("ellipse", "cx cy rx ry", "0"),
        ("line", "x1 y1 x2 y2", "0"),
        ("image use foreignobject pattern", "x y width height", "0"),
        ("svg", "x y", "0"),
        ("svg", "width height", "100%"),
        ("mask filter", "x y", "-10%"),
        ("mask filter", "width height", "120%"),
        ("marker", "refX refY", "0"),
        ("marker", "markerWidth markerHeight", "3"),
        ("lineargradient", "x1 y1 y2", "0%"),
        ("lineargradient", "x2", "100%"),
        ("radialgradient", "cx cy r fx fy", "50%"),
        ("radialgradient", "fr", "0%"),
        ("textpath", "startOffset", "0"),
    ] {
        for tag in tags.split_whitespace() {
            reflected(
                ctx,
                interface(tag).expect("SVG tag"),
                fields,
                Length(default),
            )?;
        }
    }
    const UNITS: &str = "userSpaceOnUse objectBoundingBox";
    for (tags, names, keywords, default) in [
        (
            "fecolormatrix",
            "type",
            "matrix saturate hueRotate luminanceToAlpha",
            1,
        ),
        (
            "fecomposite",
            "operator",
            "over in out atop xor arithmetic",
            1,
        ),
        ("feconvolvematrix", "edgeMode", "duplicate wrap none", 1),
        (
            "fedisplacementmap",
            "xChannelSelector yChannelSelector",
            "R G B A",
            4,
        ),
        ("femorphology", "operator", "erode dilate", 1),
        ("feturbulence", "type", "fractalNoise turbulence", 2),
        ("feturbulence", "stitchTiles", "stitch noStitch", 2),
        ("filter", "filterUnits", UNITS, 2),
        ("filter", "primitiveUnits", UNITS, 1),
        ("clippath", "clipPathUnits", UNITS, 1),
        ("mask", "maskUnits", UNITS, 2),
        ("mask", "maskContentUnits", UNITS, 1),
        ("pattern", "patternUnits", UNITS, 2),
        ("pattern", "patternContentUnits", UNITS, 1),
        (
            "fefuncr fefuncg fefuncb fefunca",
            "type",
            "identity table discrete linear gamma",
            1,
        ),
        ("textpath", "method", "align stretch", 1),
        ("textpath", "spacing", "auto exact", 2),
        ("marker", "markerUnits", "userSpaceOnUse strokeWidth", 2),
    ] {
        for tag in tags.split_whitespace() {
            reflected(
                ctx,
                interface(tag).expect("SVG tag"),
                names,
                Enum(keywords, default),
            )?;
        }
    }
    for (interface, names, kind) in [
        ("SVGGradientElement", "gradientUnits", Enum(UNITS, 2)),
        (
            "SVGGradientElement",
            "spreadMethod",
            Enum("pad reflect repeat", 1),
        ),
        (
            "SVGTextContentElement",
            "lengthAdjust",
            Enum("spacing spacingAndGlyphs", 1),
        ),
        ("SVGTextContentElement", "textLength", Length("0")),
        ("SVGElement", "className", Text),
        ("SVGAElement", "target", Text),
        (
            "SVGFEConvolveMatrixElement",
            "orderX orderY targetX targetY",
            Integer,
        ),
        ("SVGFEConvolveMatrixElement", "preserveAlpha", Boolean),
        (
            "SVGGraphicsElement",
            "transform",
            Factory("makeAnimatedTransformListAttr"),
        ),
        (
            "SVGGradientElement",
            "gradientTransform",
            Factory("makeAnimatedTransformListAttr"),
        ),
        (
            "SVGPatternElement",
            "patternTransform",
            Factory("makeAnimatedTransformListAttr"),
        ),
        (
            "SVGTextPositioningElement",
            "x y dx dy rotate",
            Factory("makeAnimatedItemList"),
        ),
        ("SVGStopElement", "offset", Factory("makeAnimatedNumber")),
        (
            "SVGMarkerElement",
            "orientAngle",
            Factory("makeOrientAngle"),
        ),
        ("SVGMarkerElement", "orientType", Factory("makeOrientType")),
    ] {
        reflected(ctx, interface, names, kind)?;
    }
    for name in [
        "SVGGraphicsElement",
        "SVGAnimationElement",
        "SVGClipPathElement",
        "SVGPatternElement",
        "SVGMaskElement",
    ] {
        reflected(
            ctx,
            name,
            "requiredExtensions systemLanguage",
            Factory("makeStringList"),
        )?;
    }
    reflected(ctx, "SVGGradientElement", "href", Text)?;
    for tag in [
        "a", "use", "image", "pattern", "textpath", "mpath", "feimage", "script",
    ] {
        reflected(ctx, interface(tag).expect("SVG tag"), "href", Text)?;
    }
    for tag in [
        "svg", "symbol", "marker", "pattern", "view", "image", "feimage",
    ] {
        let name = interface(tag).expect("SVG tag");
        if tag != "image" && tag != "feimage" {
            reflected(ctx, name, "viewBox", Factory("makeAnimatedRect"))?;
        }
        reflected(ctx, name, "preserveAspectRatio", Factory("makeAnimatedPAR"))?;
    }
    for name in ["SVGPolylineElement", "SVGPolygonElement"] {
        reflected(ctx, name, "points animatedPoints", Factory("makePointList"))?;
    }
    let p = proto(ctx, "SVGElement")?;
    for name in ["ownerSVGElement", "viewportElement"] {
        accessor(
            ctx,
            &p,
            name,
            Rc::new(move |ctx, this, _| {
                let mut node = ctx.member_get(&this, "parentNode")?;
                while ctx
                    .member_get(&node, "nodeType")
                    .ok()
                    .and_then(|n| n.as_num_opt())
                    == Some(1.)
                {
                    if matches!(ctx.member_get(&node,"namespaceURI")?,Value::Str(s) if &*s=="http://www.w3.org/2000/svg")
                        && matches!(ctx.member_get(&node,"__localName")?,Value::Str(s) if &*s=="svg" || (name=="viewportElement" && &*s=="symbol"))
                    {
                        return Ok(node);
                    }
                    node = ctx.member_get(&node, "parentNode")?;
                }
                Ok(Null)
            }),
            None,
        );
    }
    Ok(())
}

fn install_values(ctx: &mut Ctx) -> Js<()> {
    for name in [
        "SVGAnimatedLength",
        "SVGAnimatedRect",
        "SVGAnimatedAngle",
        "SVGAnimatedPreserveAspectRatio",
        "SVGAnimatedTransformList",
        "SVGAnimatedLengthList",
        "SVGAnimatedNumberList",
    ] {
        let p = proto(ctx, name)?;
        for (field, slot) in [("baseVal", "__base"), ("animVal", "__anim")] {
            accessor(
                ctx,
                &p,
                field,
                Rc::new(move |ctx, this, _| ctx.member_get(&this, slot)),
                None,
            );
        }
    }
    for name in [
        "SVGAnimatedString",
        "SVGAnimatedInteger",
        "SVGAnimatedNumber",
        "SVGAnimatedBoolean",
        "SVGAnimatedEnumeration",
    ] {
        let p = proto(ctx, name)?;
        ctx.set_realm_value_for_host(&ctx.global_this(), name, p.clone());
        accessor(
            ctx,
            &p,
            "baseVal",
            Rc::new(|ctx, this, _| invoke(ctx, &this, "__bget", &[])),
            Some(Rc::new(|ctx, this, args| {
                invoke(ctx, &this, "__bset", args)
            })),
        );
        accessor(
            ctx,
            &p,
            "animVal",
            Rc::new(|ctx, this, _| invoke(ctx, &this, "__aget", &[])),
            None,
        );
    }
    for name in [
        "SVGLengthList",
        "SVGNumberList",
        "SVGStringList",
        "SVGPointList",
        "SVGTransformList",
    ] {
        let p = proto(ctx, name)?;
        for prop in ["numberOfItems", "length"] {
            accessor(
                ctx,
                &p,
                prop,
                Rc::new(|ctx, this, _| {
                    let list = ctx.member_get(&this, "__l")?;
                    invoke(ctx, &list, "len", &[])
                }),
                None,
            );
        }
        for (method, op, arity, index) in [
            ("getItem", "get", 1, Some(0)),
            ("clear", "clear", 0, None),
            ("initialize", "init", 1, None),
            ("appendItem", "append", 1, None),
            ("insertItemBefore", "insert", 2, None),
            ("removeItem", "remove", 1, Some(0)),
            ("replaceItem", "replace", 2, Some(1)),
        ] {
            operation(
                ctx,
                &p,
                method,
                arity,
                Rc::new(move |ctx, this, args| {
                    let list = ctx.member_get(&this, "__l")?;
                    if let Some(i) = index {
                        let n = invoke(ctx, &list, "len", &[])?
                            .as_num_opt()
                            .unwrap_or_default();
                        let pos = ctx.coerce_number(&args[i])?;
                        if pos < 0. || pos >= n {
                            let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
                            return Err(ctx.construct_value(
                                ctor,
                                &[Value::str("index"), Value::str("IndexSizeError")],
                            )?);
                        }
                    }
                    invoke(ctx, &list, op, &args[..arity])
                }),
            )?;
        }
    }
    Ok(())
}

pub(super) fn prepare(ctx: &mut Ctx) -> Js<()> {
    let helpers = ctx.new_object_with_proto(&Null);
    animation::prepare(ctx, &helpers)?;
    geometry::prepare(ctx, &helpers)?;
    matrix::prepare(ctx, &helpers)?;
    ctx.member_set(&ctx.global_this(), "__svgMath", helpers)?;
    Ok(())
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let global = ctx.global_this();
    for (key, name) in [
        ("svg.nodeFor", "__nodeFor"),
        ("svg.factories", "__svgFactories"),
        ("svg.getAttr", "__getAttr"),
        ("svg.setAttr", "__setAttr"),
        ("svg.parseInt", "parseInt"),
    ] {
        let value = ctx.member_get(&global, name)?;
        ctx.set_realm_value_for_host(&global, key, value);
    }
    eval_loop::remove_globals(ctx, &["__svgFactories"])?;
    wrap_script_members(ctx)?;
    animation::install(ctx)?;
    geometry::install(ctx)?;
    matrix::install(ctx)?;
    install_values(ctx)?;
    install_reflections(ctx)
}
