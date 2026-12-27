//! Interface groups installed together once their base prototypes exist.
use super::*;
use wrappers::Interfaces;

const DOM_INTERFACES: &[&str] = &[
    "HTMLCollection",
    "NodeList",
    "DOMTokenList",
    "NamedNodeMap",
    "DOMStringMap",
    "DOMRectList",
    "CSSStyleDeclaration",
    "StyleSheetList",
    "MediaList",
    "CSSRuleList",
    "DOMRect",
    "DOMRectReadOnly",
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMQuad",
    "DOMException",
    "DOMParser",
    "XMLSerializer",
    "XPathResult",
    "XPathEvaluator",
    "MutationRecord",
    "AnimationEffect",
    "KeyframeEffect",
    "Animation",
    "AnimationTimeline",
    "CSSStyleValue",
    "StylePropertyMap",
    "Selection",
    "TextMetrics",
    "HTMLFormControlsCollection",
    "RadioNodeList",
    "NodeIterator",
    "TreeWalker",
];

const CSS_INTERFACES: &[(&str, Option<&str>)] = &[
    ("StyleSheet", None),
    ("CSSStyleSheet", Some("StyleSheet")),
    ("CSSRule", None),
    ("CSSStyleRule", Some("CSSRule")),
    ("CSSGroupingRule", Some("CSSRule")),
    ("CSSScopeRule", Some("CSSGroupingRule")),
    ("CSSConditionRule", Some("CSSGroupingRule")),
    ("CSSMediaRule", Some("CSSConditionRule")),
    ("CSSSupportsRule", Some("CSSConditionRule")),
    ("CSSContainerRule", Some("CSSConditionRule")),
    ("CSSImportRule", Some("CSSRule")),
    ("CSSFontFaceRule", Some("CSSRule")),
    ("CSSPositionTryRule", Some("CSSRule")),
    ("CSSPositionTryDescriptors", Some("CSSStyleDeclaration")),
    ("CSSCounterStyleRule", Some("CSSRule")),
    ("CSSPageRule", Some("CSSGroupingRule")),
    ("CSSKeyframesRule", Some("CSSRule")),
    ("CSSKeyframeRule", Some("CSSRule")),
    ("CSSNamespaceRule", Some("CSSRule")),
    ("CSSFontFeatureValuesRule", Some("CSSRule")),
];
const RULE_TYPES: &[(&str, u8)] = &[
    ("STYLE_RULE", 1),
    ("CHARSET_RULE", 2),
    ("IMPORT_RULE", 3),
    ("MEDIA_RULE", 4),
    ("FONT_FACE_RULE", 5),
    ("PAGE_RULE", 6),
    ("KEYFRAMES_RULE", 7),
    ("KEYFRAME_RULE", 8),
    ("MARGIN_RULE", 9),
    ("NAMESPACE_RULE", 10),
    ("COUNTER_STYLE_RULE", 11),
    ("SUPPORTS_RULE", 12),
    ("FONT_FEATURE_VALUES_RULE", 14),
    ("VIEWPORT_RULE", 15),
];

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    let classes = Interfaces::new(ctx)?;
    classes.install(ctx, "ElementInternals", None, false)?;
    classes.install(ctx, "HTMLElement", Some("Element"), false)?;
    classes.install(ctx, "ValidityState", None, false)?;
    wrappers::install_html(ctx, &classes)?;
    collections::files::install(ctx)?;
    classes.install(ctx, "MathMLElement", Some("Element"), false)?;
    classes.install(ctx, "HTMLUnknownElement", Some("HTMLElement"), false)?;
    classes.install(ctx, "Window", Some("EventTarget"), false)?;
    environment::peer::install(ctx)?;
    environment::audio::install(ctx)?;
    let win = ctx.member_get(global, "Window")?;
    let proto = ctx.member_get(&win, "prototype")?;
    collections::reflect(ctx, "setPrototypeOf", &[global.clone(), proto])?;
    classes.install(ctx, "AbstractRange", None, false)?;
    classes.install(ctx, "TimeRanges", None, true)?;
    for &name in DOM_INTERFACES {
        classes.install(ctx, name, None, false)?;
    }
    environment::matrix::install(ctx)?;
    // Canvas roundRect accepts DOMPoint instances as elliptical radii.
    let point = environment::constructor(ctx, "DOMPoint", 0, |ctx, obj, args| {
        for (i, key) in ["x", "y", "z", "w"].iter().enumerate() {
            let n = match args.get(i) {
                None | Some(Value::Undefined) => {
                    if i == 3 {
                        1.
                    } else {
                        0.
                    }
                }
                Some(v) => ctx.coerce_number(v)?,
            };
            ctx.member_set(obj, key, Value::Num(n))?;
        }
        Ok(Value::Undefined)
    })?;
    ctx.member_set(global, "DOMPoint", point)?;
    svg_interfaces::install(ctx)?;
    events::handlers::install_global_properties(ctx)?;
    reflection::tokens::install(ctx)?;
    traversal::install(ctx)?;
    for &(name, parent) in CSS_INTERFACES {
        classes.install(ctx, name, parent, false)?;
    }
    classes.constants(ctx, "CSSRule", RULE_TYPES)?;
    let ctor = ctx.member_get(global, "CSSStyleDeclaration")?;
    let p = ctx.member_get(&ctor, "prototype")?;
    let array = ctx.member_get(global, "Array")?;
    let a = ctx.member_get(&array, "prototype")?;
    let values = ctx.member_get(&a, "values")?;
    let symbol = ctx.member_get(global, "Symbol")?;
    let it = ctx.member_get(&symbol, "iterator")?;
    let desc = ctx.new_object_with_proto(&Value::Null);
    ctx.member_set(&desc, "value", values)?;
    ctx.member_set(&desc, "configurable", Value::Bool(true))?;
    ctx.member_set(&desc, "writable", Value::Bool(true))?;
    collections::reflect(ctx, "defineProperty", &[p, it, desc])?;
    let ctor = ctx.member_get(global, "Element")?;
    let p = ctx.member_get(&ctor, "prototype")?;
    let get = ctx.new_native_fn(
        "get style",
        0,
        Rc::new(|ctx, el, _| ctx.member_get(&el, "__styleObj")),
    );
    let set = ctx.new_native_fn(
        "set style",
        1,
        Rc::new(|ctx, el, args| {
            let style = ctx.member_get(&el, "__styleObj")?;
            if style.as_obj().is_some() {
                let v = match args.first() {
                    None | Some(Value::Null | Value::Undefined) => Value::str(""),
                    Some(v) => Value::str(ctx.coerce_string(v)?),
                };
                ctx.member_set(&style, "cssText", v)?;
            }
            Ok(Value::Undefined)
        }),
    );
    ctx.define_accessor_value(&p, "style", Some(get), Some(set), true);
    Ok(())
}
