//! Realm-local SVG interface bindings and live attribute reflection.
use super::*;
mod animation;
mod elements;
mod geometry;
pub(crate) mod graphics;
mod matrix;
mod path;
pub(crate) mod presentation;
mod values;
pub(crate) use graphics::client_rect;
pub(crate) use values::items::changed as list_changed;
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
    Transform,
    Items,
    Number(f64),
    Fraction,
    OrientAngle,
    OrientType,
    Strings,
    Rect,
    Aspect,
    Points,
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
        Property::Text | Property::Boolean | Property::Integer | Property::Enum(..) => {
            let interface = match kind {
                Property::Text => "SVGAnimatedString",
                Property::Integer => "SVGAnimatedInteger",
                Property::Boolean => "SVGAnimatedBoolean",
                _ => "SVGAnimatedEnumeration",
            };
            let attribute = match name {
                "className" => "class",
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
                    let value = if read == "href" {
                        elements::href(ctx, &el)?
                    } else {
                        attr(ctx, &el, &read)?
                    };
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
                            // Invalid and missing keywords both use this property's initial value.
                            let index = keywords
                                .split_whitespace()
                                .position(|s| s == raw)
                                .map_or(default, |i| i + 1);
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
                    if attribute == "href" {
                        elements::set_href(ctx, &el, value)
                    } else {
                        write(ctx, &el, &attribute, value)
                    }
                }),
            );
            wrappers::hidden(ctx, &obj, "__bget", get.clone())?;
            wrappers::hidden(ctx, &obj, "__aget", get)?;
            wrappers::hidden(ctx, &obj, "__bset", set)?;
            obj
        }
        _ => values::create(ctx, el, name, kind)?,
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
    // SVGFilterPrimitiveStandardAttributes is a mixin. Light sources and
    // component-transfer functions do not define a primitive subregion.
    const PRIMITIVES: &str = "feblend fecolormatrix fecomponenttransfer fecomposite \
        feconvolvematrix fediffuselighting fedisplacementmap fedropshadow feflood \
        fegaussianblur feimage femerge femorphology feoffset fespecularlighting \
        fetile feturbulence";
    for tag in PRIMITIVES.split_whitespace() {
        let interface = interface(tag).expect("SVG filter primitive");
        reflected(ctx, interface, "x y", Length("0%"))?;
        reflected(ctx, interface, "width height", Length("100%"))?;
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
        ("feblend","mode","normal multiply screen darken lighten overlay color-dodge color-burn hard-light soft-light difference exclusion hue saturation color luminosity",1),
        ("feconvolvematrix", "edgeMode", "duplicate wrap none", 1),
        ("fegaussianblur", "edgeMode", "duplicate wrap none", 3),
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
        ("SVGGraphicsElement", "transform", Transform),
        ("SVGGradientElement", "gradientTransform", Transform),
        ("SVGPatternElement", "patternTransform", Transform),
        ("SVGTextPositioningElement", "x y dx dy rotate", Items),
        ("SVGStopElement", "offset", Fraction),
        (
            "SVGComponentTransferFunctionElement",
            "slope amplitude exponent",
            Number(1.),
        ),
        (
            "SVGComponentTransferFunctionElement",
            "intercept offset",
            Number(0.),
        ),
        ("SVGFECompositeElement", "k1 k2 k3 k4", Number(0.)),
        ("SVGFEConvolveMatrixElement", "divisor", Number(1.)),
        (
            "SVGFEConvolveMatrixElement",
            "bias kernelUnitLengthX kernelUnitLengthY",
            Number(0.),
        ),
        (
            "SVGFEDiffuseLightingElement",
            "surfaceScale diffuseConstant",
            Number(1.),
        ),
        (
            "SVGFEDiffuseLightingElement",
            "kernelUnitLengthX kernelUnitLengthY",
            Number(0.),
        ),
        ("SVGFEDisplacementMapElement", "scale", Number(0.)),
        ("SVGFEDistantLightElement", "azimuth elevation", Number(0.)),
        (
            "SVGFEDropShadowElement",
            "dx dy stdDeviationX stdDeviationY",
            Number(2.),
        ),
        (
            "SVGFEGaussianBlurElement",
            "stdDeviationX stdDeviationY",
            Number(0.),
        ),
        ("SVGFEMorphologyElement", "radiusX radiusY", Number(0.)),
        ("SVGFEOffsetElement", "dx dy", Number(0.)),
        ("SVGFEPointLightElement", "x y z", Number(0.)),
        (
            "SVGFESpecularLightingElement",
            "surfaceScale specularConstant specularExponent",
            Number(1.),
        ),
        (
            "SVGFESpecularLightingElement",
            "kernelUnitLengthX kernelUnitLengthY",
            Number(0.),
        ),
        (
            "SVGFESpotLightElement",
            "x y z pointsAtX pointsAtY pointsAtZ limitingConeAngle",
            Number(0.),
        ),
        ("SVGFESpotLightElement", "specularExponent", Number(1.)),
        (
            "SVGFETurbulenceElement",
            "baseFrequencyX baseFrequencyY seed",
            Number(0.),
        ),
        ("SVGMarkerElement", "orientAngle", OrientAngle),
        ("SVGMarkerElement", "orientType", OrientType),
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
        reflected(ctx, name, "requiredExtensions systemLanguage", Strings)?;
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
            reflected(ctx, name, "viewBox", Rect)?;
        }
        reflected(ctx, name, "preserveAspectRatio", Aspect)?;
    }
    for name in ["SVGPolylineElement", "SVGPolygonElement"] {
        reflected(ctx, name, "points animatedPoints", Points)?;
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
    values::install(ctx)
}

pub(super) fn prepare(ctx: &mut Ctx) -> Js<()> {
    animation::prepare(ctx);
    geometry::prepare(ctx)?;
    matrix::prepare(ctx)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let global = ctx.global_this();
    for (key, name) in [
        ("svg.nodeFor", "__nodeFor"),
        ("svg.getAttr", "__getAttr"),
        ("svg.setAttr", "__setAttr"),
        ("svg.parseInt", "parseInt"),
    ] {
        let value = if name.starts_with("__") {
            host_get(ctx, name)
        } else {
            ctx.member_get(&global, name)?
        };
        ctx.set_realm_value_for_host(&global, key, value);
    }
    graphics::install(ctx)?;
    elements::install(ctx)?;
    animation::install(ctx)?;
    geometry::install(ctx)?;
    matrix::install(ctx)?;
    path::install(ctx)?;
    install_values(ctx)?;
    install_reflections(ctx)
}
