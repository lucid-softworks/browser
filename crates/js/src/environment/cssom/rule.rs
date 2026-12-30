use super::*;
use block::Kind;
const COUNTER: &[&str] = &[
    "system",
    "symbols",
    "additiveSymbols",
    "negative",
    "prefix",
    "suffix",
    "range",
    "pad",
    "speakAs",
    "fallback",
];
pub(super) fn class(kind: &str) -> (&'static str, u8) {
    match kind {
        "style" => ("CSSStyleRule", 1),
        "@import" => ("CSSImportRule", 3),
        "@media" => ("CSSMediaRule", 4),
        "@font-face" => ("CSSFontFaceRule", 5),
        "@property" => ("CSSPropertyRule", 0),
        "@position-try" => ("CSSPositionTryRule", 0),
        "@page" => ("CSSPageRule", 6),
        "@keyframes" | "@-webkit-keyframes" => ("CSSKeyframesRule", 7),
        "keyframe" => ("CSSKeyframeRule", 8),
        "@namespace" => ("CSSNamespaceRule", 10),
        "@counter-style" => ("CSSCounterStyleRule", 11),
        "@supports" => ("CSSSupportsRule", 12),
        "@font-feature-values" => ("CSSFontFeatureValuesRule", 14),
        "@container" => ("CSSContainerRule", 0),
        "@scope" => ("CSSScopeRule", 0),
        _ => ("CSSRule", 0),
    }
}
fn group_edit(ctx: &mut Ctx, parent: Value, op: &'static str, args: &[Value]) -> Js {
    let sheet = ctx.member_get(&parent, "__sheet")?;
    list::edit(ctx, &sheet, &parent, op, args)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let base = prototype(ctx, "CSSRule")?;
    let list = prototype(ctx, "CSSRuleList")?;
    let array = prototype(ctx, "Array")?;
    let values = ctx.member_get(&array, "values")?;
    install_iterator(ctx, &list, values)?;
    properties(
        ctx,
        &base,
        &["type", "parentStyleSheet", "parentRule", "cssText"],
        &[],
        property,
    );
    for (name, read, write) in [
        (
            "CSSStyleRule",
            &["style", "selectorText"][..],
            &["style", "selectorText"][..],
        ),
        (
            "CSSPageRule",
            &["style", "selectorText"],
            &["style", "selectorText"],
        ),
        (
            "CSSKeyframeRule",
            &["style", "keyText"],
            &["style", "keyText"],
        ),
        (
            "CSSKeyframesRule",
            &["name", "cssRules", "length"],
            &["name"],
        ),
        (
            "CSSMediaRule",
            &["media", "conditionText"],
            &["media", "conditionText"],
        ),
        ("CSSSupportsRule", &["conditionText"], &[]),
        (
            "CSSContainerRule",
            &["conditionText", "containerName", "containerQuery"],
            &[],
        ),
        ("CSSGroupingRule", &["cssRules"], &[]),
        ("CSSScopeRule", &["start", "end"], &[]),
        (
            "CSSImportRule",
            &["media", "href", "supportsText", "layerName", "styleSheet"],
            &["media"],
        ),
        ("CSSNamespaceRule", &["namespaceURI", "prefix"], &[]),
        ("CSSFontFaceRule", &["style"], &[]),
        (
            "CSSPropertyRule",
            &["name", "syntax", "inherits", "initialValue"],
            &[],
        ),
        ("CSSPositionTryRule", &["style", "name"], &["style"]),
        ("CSSCounterStyleRule", &["name"], &["name"]),
        ("CSSFontFeatureValuesRule", &["fontFamily"], &["fontFamily"]),
    ] {
        let p = prototype(ctx, name)?;
        properties(ctx, &p, read, write, property);
        match name {
            "CSSGroupingRule" => {
                methods(ctx, &p, &[("insertRule", 2), ("deleteRule", 1)], group_edit)?
            }
            "CSSKeyframesRule" => methods(
                ctx,
                &p,
                &[("appendRule", 1), ("findRule", 1), ("deleteRule", 1)],
                list::keyframes,
            )?,
            "CSSCounterStyleRule" => properties(ctx, &p, COUNTER, COUNTER, property),
            _ => {}
        }
    }
    Ok(())
}
pub(super) fn make(
    ctx: &mut Ctx,
    sheet: &Value,
    parent: &Value,
    parsed: parse::Rule<'_>,
    frame: bool,
    depth: usize,
) -> Js {
    let kind = if frame { "keyframe" } else { &parsed.kind };
    let (name, ty) = class(kind);
    let r = instance(ctx, name)?;
    if let Some(scope) = parsed.scope {
        hidden(ctx, &r, "__start", scope.start.map_or(Null, Value::str))?;
        hidden(ctx, &r, "__end", scope.end.map_or(Null, Value::str))?;
    }
    for (key, v) in [
        ("__sheet", sheet.clone()),
        ("__parent", parent.clone()),
        ("__kind", Value::str(kind)),
        ("__prelude", Value::str(parsed.prelude)),
        ("__body", Value::str(parsed.body)),
        ("__type", Num(ty.into())),
    ] {
        hidden(ctx, &r, key, v)?;
    }
    if let Some(p) = parsed.property {
        let mut text = format!(
            "@property {} {{ syntax: {}; inherits: {};",
            syntax::escape(&p.name),
            syntax::quote(&p.syntax),
            p.inherits
        );
        if let Some(value) = &p.initial_value {
            text.push_str(&format!(" initial-value: {value};"));
        }
        text.push_str(" }");
        for (key, v) in [
            ("__name", Value::str(p.name)),
            ("__syntax", Value::str(p.syntax)),
            ("__inherits", Bool(p.inherits)),
            ("__initialValue", p.initial_value.map_or(Null, Value::str)),
            ("__cssText", Value::str(text)),
        ] {
            hidden(ctx, &r, key, v)?;
        }
    }
    match kind {
        "style" | "@font-face" | "@position-try" | "@counter-style" | "@page" | "keyframe" => {
            let mode = match kind {
                "@font-face" => Kind::FontFace,
                "@counter-style" => Kind::Descriptor,
                "@page" => Kind::Page,
                "@position-try" => Kind::PositionTry,
                "keyframe" => Kind::Keyframe,
                _ => Kind::Style,
            };
            let style = declaration::make(ctx, mode, &[("__styleRule", r.clone())])?;
            if kind == "@font-face" {
                tag(ctx, &style, "CSSFontFaceDescriptors")?;
            }
            hidden(ctx, &r, "__style", style)?;
        }
        "@scope" | "@media" | "@container" | "@supports" | "@keyframes" | "@-webkit-keyframes" => {
            if ty == 4 {
                let m = media::make(ctx, &Null, sheet, parsed.prelude)?;
                hidden(ctx, &r, "__media", m)?;
            }
            let list = list::new(ctx)?;
            hidden(ctx, &r, "__rules", list)?;
            list::replace(ctx, sheet, &r, parsed.body, false, depth + 1)?;
        }
        "@import" => {
            let info = parse::import(parsed.prelude);
            let m = media::make(ctx, &Null, sheet, info.media)?;
            hidden(ctx, &r, "__media", m)?;
        }
        "@font-feature-values" => {
            if let Some(family) = features::families(parsed.prelude) {
                hidden(ctx, &r, "__prelude", Value::str(&family))?;
            }
            features::install(ctx, &r, sheet, parsed.body)?;
        }
        _ => {}
    }
    Ok(r)
}
fn property(ctx: &mut Ctx, r: Value, key: &'static str, value: Option<&Value>) -> Js {
    let sheet = ctx.member_get(&r, "__sheet")?;
    match key {
        "type" => return ctx.member_get(&r, "__type"),
        "start" => return ctx.member_get(&r, "__start"),
        "end" => return ctx.member_get(&r, "__end"),
        "parentRule" => return ctx.member_get(&r, "__parent"),
        "parentStyleSheet" => return Ok(sheet),
        "cssRules" => return ctx.member_get(&r, "__rules"),
        "length" => {
            let list = ctx.member_get(&r, "__rules")?;
            return ctx.member_get(&list, "length");
        }
        "media" | "style" => {
            let obj = ctx.member_get(&r, if key == "media" { "__media" } else { "__style" })?;
            if let Some(v) = value {
                ctx.member_set(
                    &obj,
                    if key == "media" {
                        "mediaText"
                    } else {
                        "cssText"
                    },
                    v.clone(),
                )?;
            }
            return Ok(obj);
        }
        "styleSheet" => {
            let cached = ctx.member_get(&r, "__imported")?;
            if cached.as_obj().is_some() {
                return Ok(cached);
            }
            let imported = sheet::imported(ctx, &r)?;
            hidden(ctx, &r, "__imported", imported.clone())?;
            return Ok(imported);
        }
        _ => {}
    }
    let kind = field(ctx, &r, "__kind")?;
    if kind.as_ref() == "@property" {
        return ctx.member_get(&r, &format!("__{key}"));
    }
    let pre = field(ctx, &r, "__prelude")?;
    let s = pre.trim();
    if kind.as_ref() == "@counter-style" && COUNTER.contains(&key) {
        let style = ctx.member_get(&r, "__style")?;
        let prop = Value::str(syntax::property(key));
        if let Some(v) = value {
            return invoke(ctx, &style, "setProperty", &[prop, v.clone()]);
        }
        return invoke(ctx, &style, "getPropertyValue", &[prop]);
    }
    if let Some(v) = value {
        let text = string(ctx, v)?;
        let next = match key {
            "conditionText" => None,
            "fontFamily" => features::families(&text),
            "selectorText" if kind.as_ref() == "@page" => parse::page(&text),
            "selectorText" => list::namespaces(ctx, &sheet)?.normalize(&text),
            _ => Some(text.to_string()),
        };
        if let Some(next) = next {
            hidden(ctx, &r, "__prelude", Value::str(next))?;
            sheet::dirty(ctx, &sheet)?;
        }
        return Ok(Undefined);
    }
    Ok(match key {
        "cssText" => Value::str(serialize(ctx, &r, &kind, s)?),
        "selectorText" if kind.as_ref() == "@page" => parse::page(s).map_or(Null, Value::str),
        "selectorText" => Value::str(
            list::namespaces(ctx, &sheet)?
                .normalize(s)
                .unwrap_or_else(|| s.into()),
        ),
        "name" if kind.contains("keyframes") => Value::str(syntax::quoted(s).unwrap_or(s)),
        "name" | "fontFamily" | "keyText" => Value::str(s),
        "conditionText" if kind.as_ref() == "@media" => {
            let media = ctx.member_get(&r, "__media")?;
            ctx.member_get(&media, "mediaText")?
        }
        "conditionText" => Value::str(s),
        "containerName" => Value::str(parse::container(s).0),
        "containerQuery" => Value::str(parse::container(s).1),
        "href" => Value::str(parse::import(s).href),
        "layerName" => parse::import(s).layer.map_or(Null, Value::str),
        "supportsText" => parse::import(s).supports.map_or(Null, Value::str),
        "prefix" => Value::str(selector::namespace(s).0),
        "namespaceURI" => Value::str(selector::namespace(s).1),
        _ => Undefined,
    })
}
fn serialize(ctx: &mut Ctx, r: &Value, kind: &str, s: &str) -> Js<String> {
    let mut head = kind.to_string();
    let mut suffix = s.to_string();
    match kind {
        "@scope" => {
            if let Value::Str(start) = ctx.member_get(r, "__start")? {
                head.push_str(&format!(" ({start})"));
            }
            if let Value::Str(end) = ctx.member_get(r, "__end")? {
                head.push_str(&format!(" to ({end})"));
            }
            let inner = list::serialize(ctx, r, true)?;
            return Ok(format!("{head} {{\n{inner}}}"));
        }
        "@font-feature-values" => return features::serialize(ctx, r, s),
        "@namespace" => {
            let (prefix, uri) = selector::namespace(s);
            if !prefix.is_empty() {
                head.push(' ');
                head.push_str(prefix)
            }
            return Ok(format!("{head} url({});", syntax::quote(uri)));
        }
        "@import" => {
            let info = parse::import(s);
            head.push_str(&format!(" url({})", syntax::quote(&info.href)));
            if let Some(layer) = info.layer {
                head.push_str(" layer");
                if !layer.is_empty() {
                    head.push_str(&format!("({layer})"))
                }
            }
            if let Some(q) = info.supports {
                head.push_str(&format!(" supports({q})"))
            }
            let m = ctx.member_get(r, "__media")?;
            let text = field(ctx, &m, "mediaText")?;
            if !text.is_empty() {
                head.push(' ');
                head.push_str(&text)
            }
            return Ok(format!("{head};"));
        }
        "@keyframes" | "@-webkit-keyframes" | "@media" | "@container" | "@supports" => {
            if kind.contains("keyframes") {
                head = "@keyframes".into();
                suffix = parse::animation_name(s)
            } else if kind == "@media" {
                suffix = field(ctx, r, "conditionText")?.to_string()
            }
            let inner = list::serialize(ctx, r, true)?;
            return Ok(format!("{head} {suffix} {{\n{inner}}}"));
        }
        "style" => head = field(ctx, r, "selectorText")?.to_string(),
        "keyframe" => head = s.to_string(),
        "@page" => {
            if let Some(p) = parse::page(s).filter(|p| !p.is_empty()) {
                head.push(' ');
                head.push_str(&p)
            }
        }
        "@font-face" => {}
        "@counter-style" | "@position-try" => head = format!("{head} {s}"),
        _ => {
            let body = field(ctx, r, "__body")?;
            return Ok(if body.is_empty() {
                format!("{head} {s};")
            } else {
                format!("{head} {s} {{ {} }}", body.trim())
            });
        }
    }
    let style = ctx.member_get(r, "__style")?;
    // Updating one declaration serializes its owning sheet. Reuse unchanged
    // declaration blocks while recomputing selectors in their namespace.
    let body = if kind == "style" {
        if let cached @ Value::Str(_) = ctx.member_get(r, "__serializedBody")? {
            string(ctx, &cached)?
        } else {
            let text = field(ctx, &style, "cssText")?;
            hidden(ctx, r, "__serializedBody", Value::str(text.as_ref()))?;
            text
        }
    } else {
        field(ctx, &style, "cssText")?
    };
    Ok(if body.is_empty() {
        format!("{head} {{ }}")
    } else {
        format!("{head} {{ {body} }}")
    })
}
