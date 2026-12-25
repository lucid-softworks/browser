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
    "DOMMatrix",
    "DOMMatrixReadOnly",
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
    "VisualViewport",
    "Selection",
    "TextMetrics",
    "TimeRanges",
    "ValidityState",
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
    ("CSSConditionRule", Some("CSSGroupingRule")),
    ("CSSMediaRule", Some("CSSConditionRule")),
    ("CSSSupportsRule", Some("CSSConditionRule")),
    ("CSSContainerRule", Some("CSSConditionRule")),
    ("CSSImportRule", Some("CSSRule")),
    ("CSSFontFaceRule", Some("CSSRule")),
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
    let define = ctx.new_native_fn(
        "__defineInterface",
        2,
        Rc::new(|ctx, _, args| {
            let Some(Value::Str(name)) = args.first() else {
                return Ok(Value::Undefined);
            };
            Interfaces::new(ctx)?.define(ctx, name, args.get(1), false)
        }),
    );
    ctx.member_set(global, "__defineInterface", define)?;
    let svg = ctx.new_native_fn(
        "__installSvgInterfaces",
        0,
        Rc::new(|ctx, _, _| {
            let classes = Interfaces::new(ctx)?;
            for &name in DOM_INTERFACES {
                classes.install(ctx, name, None, false)?;
            }
            svg_interfaces::install(ctx)?;
            reflection::tokens::install(ctx)?;
            traversal::install(ctx)?;
            Ok(Value::Undefined)
        }),
    );
    ctx.member_set(global, "__installSvgInterfaces", svg)?;
    let css = ctx.new_native_fn(
        "__installCssInterfaces",
        0,
        Rc::new(|ctx, _, _| {
            let classes = Interfaces::new(ctx)?;
            for &(name, parent) in CSS_INTERFACES {
                classes.install(ctx, name, parent, false)?;
            }
            classes.constants(ctx, "CSSRule", RULE_TYPES)?;
            Ok(Value::Undefined)
        }),
    );
    ctx.member_set(global, "__installCssInterfaces", css)
}
