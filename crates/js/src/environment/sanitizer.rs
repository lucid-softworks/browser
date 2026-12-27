//! Parse in a private arena. Never serialize and reparse the filtered tree.
use super::*;
use dom::{Document, NodeData, NodeId};

const HTML: &str = "http://www.w3.org/1999/xhtml";
const SVG: &str = "http://www.w3.org/2000/svg";
const MATH: &str = "http://www.w3.org/1998/Math/MathML";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    local: String,
    ns: String,
}
impl Name {
    fn read(ctx: &mut Ctx, v: &Value, element: bool) -> Js<Self> {
        let mut ns = if element { HTML } else { "" }.to_owned();
        let local = if v.as_obj().is_some() {
            let name = ctx.member_get(v, "name")?;
            if matches!(name, Undefined) {
                return Err(invalid(ctx));
            }
            let local = ctx.coerce_string(&name)?.to_string();
            match ctx.member_get(v, "namespace")? {
                Undefined => (),
                Null => ns.clear(),
                v => ns = ctx.coerce_string(&v)?.to_string(),
            }
            local
        } else {
            ctx.coerce_string(v)?.to_string()
        };
        Ok(Self { local, ns })
    }
    fn data(&self) -> bool {
        self.ns.is_empty() && self.local.starts_with("data-")
    }
    fn root(&self) -> bool {
        matches!(
            (self.ns.as_str(), self.local.as_str()),
            (HTML, "html") | (SVG, "svg") | (MATH, "math")
        )
    }
}

fn invalid(ctx: &mut Ctx) -> Value {
    ctx.make_error("TypeError", "Invalid sanitizer configuration")
}
fn list(ctx: &mut Ctx, v: &Value, k: &str) -> Js<Option<Vec<Value>>> {
    let l = ctx.member_get(v, k)?;
    if matches!(l, Undefined) {
        return Ok(None);
    }
    if l.as_obj().is_none() || matches!(ctx.member_get(&l, "length")?, Undefined) {
        return Err(invalid(ctx));
    }
    Ok(Some(items(ctx, &l)?))
}
fn boolean(ctx: &mut Ctx, v: &Value, k: &str) -> Js<Option<bool>> {
    Ok(match ctx.member_get(v, k)? {
        Undefined => None,
        x => Some(x.boolean_value(ctx)),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rules<T> {
    allow: bool,
    entries: Vec<T>,
}
impl<T: PartialEq> Rules<T> {
    fn read(
        ctx: &mut Ctx,
        v: &Value,
        allow_key: &str,
        remove_key: &str,
        parse: impl Fn(&mut Ctx, &Value, bool) -> Js<T>,
    ) -> Js<Self> {
        let a = list(ctx, v, allow_key)?;
        let b = list(ctx, v, remove_key)?;
        if a.is_some() && b.is_some() {
            return Err(invalid(ctx));
        }
        let allow = a.is_some();
        let mut entries = Vec::new();
        for x in a.or(b).unwrap_or_default() {
            let item = parse(ctx, &x, allow)?;
            if entries.contains(&item) {
                return Err(invalid(ctx));
            }
            entries.push(item);
        }
        Ok(Self { allow, entries })
    }
}
fn attrs(ctx: &mut Ctx, v: &Value) -> Js<Rules<Name>> {
    Rules::read(ctx, v, "attributes", "removeAttributes", |ctx, x, _| {
        Name::read(ctx, x, false)
    })
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Element {
    name: Name,
    attrs: Rules<Name>,
}
impl Element {
    fn read(ctx: &mut Ctx, v: &Value, allow: bool) -> Js<Self> {
        let name = Name::read(ctx, v, true)?;
        let attrs = if allow && v.as_obj().is_some() {
            attrs(ctx, v)?
        } else {
            Rules {
                allow: false,
                entries: vec![],
            }
        };
        Ok(Self { name, attrs })
    }
}

pub(crate) struct Config {
    elements: Rules<Element>,
    attrs: Rules<Name>,
    replace: Vec<Name>,
    comments: bool,
    data: bool,
}
impl Default for Config {
    fn default() -> Self {
        // Built-in safe default configuration, grouped by namespace and local
        // attributes. Source: https://wicg.github.io/sanitizer-api/#built-in-safe-default-configuration
        // Names checked against WPT sanitizer-api/sanitizer-default-config.html.
        fn allowed(names: &str) -> Rules<Name> {
            Rules {
                allow: true,
                entries: names
                    .split_ascii_whitespace()
                    .map(|s| Name {
                        local: s.into(),
                        ns: String::new(),
                    })
                    .collect(),
            }
        }
        let mut entries = Vec::new();
        const GROUPS: &[(&str, &str, &str)] = &[
            (MATH, "a", "href hreflang type"),
            (MATH, "math merror mfrac mi mmultiscripts mn", ""),
            (MATH, "mo", "fence form largeop lspace maxsize minsize movablelimits rspace separator stretchy symmetric"),
            (MATH, "mover", "accent"),
            (MATH, "mpadded", "depth height lspace voffset width"),
            (MATH, "mphantom mprescripts mroot mrow ms", ""),
            (MATH, "mspace", "depth height width"),
            (MATH, "msqrt mstyle msub msubsup msup mtable", ""),
            (MATH, "mtd", "columnspan rowspan"),
            (MATH, "mtext mtr", ""),
            (MATH, "munder", "accentunder"),
            (MATH, "munderover", "accent accentunder"),
            (MATH, "semantics", ""),
            (HTML, "a", "href hreflang type"),
            (HTML, "abbr address article aside b bdi bdo", ""),
            (HTML, "blockquote", "cite"),
            (HTML, "body br caption cite code", ""),
            (HTML, "col colgroup", "span"),
            (HTML, "data", "value"),
            (HTML, "dd", ""),
            (HTML, "del", "cite datetime"),
            (HTML, "dfn div dl dt em figcaption figure footer h1 h2 h3 h4 h5 h6 head header hgroup hr html i", ""),
            (HTML, "ins", "cite datetime"),
            (HTML, "kbd", ""),
            (HTML, "li", "value"),
            (HTML, "main mark menu nav", ""),
            (HTML, "ol", "reversed start type"),
            (HTML, "p pre q rp rt ruby s samp search section small span strong sub sup table tbody", ""),
            (HTML, "td", "colspan headers rowspan"),
            (HTML, "tfoot", ""),
            (HTML, "th", "abbr colspan headers rowspan scope"),
            (HTML, "thead", ""),
            (HTML, "time", "datetime"),
            (HTML, "title tr u ul var wbr", ""),
            (SVG, "a", "href hreflang type"),
            (SVG, "circle", "cx cy pathLength r"),
            (SVG, "defs desc", ""),
            (SVG, "ellipse", "cx cy pathLength rx ry"),
            (SVG, "foreignObject", "height width x y"),
            (SVG, "g", ""),
            (SVG, "line", "pathLength x1 x2 y1 y2"),
            (SVG, "marker", "markerHeight markerUnits markerWidth orient preserveAspectRatio refX refY viewBox"),
            (SVG, "metadata", ""),
            (SVG, "path", "d pathLength"),
            (SVG, "polygon polyline", "pathLength points"),
            (SVG, "rect", "height pathLength rx ry width x y"),
            (SVG, "svg", "height preserveAspectRatio viewBox width x y"),
            (SVG, "text", "dx dy lengthAdjust rotate textLength x y"),
            (SVG, "textPath", "lengthAdjust method path side spacing startOffset textLength"),
            (SVG, "title", ""),
            (SVG, "tspan", "dx dy lengthAdjust rotate textLength x y"),
        ];
        for &(ns, tags, local) in GROUPS {
            entries.extend(tags.split_ascii_whitespace().map(|s| Element {
                name: Name {
                    local: s.into(),
                    ns: ns.into(),
                },
                attrs: allowed(local),
            }));
        }
        Self {
            elements: Rules {
                allow: true,
                entries,
            },
            attrs: allowed(
                "alignment-baseline baseline-shift clip-path clip-rule color \
                color-interpolation cursor dir direction display displaystyle \
                dominant-baseline fill fill-opacity fill-rule font-family font-size \
                font-size-adjust font-stretch font-style font-variant font-weight lang \
                letter-spacing marker-end marker-mid marker-start mathbackground mathcolor \
                mathsize opacity paint-order pointer-events scriptlevel shape-rendering \
                stop-color stop-opacity stroke stroke-dasharray stroke-dashoffset \
                stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity stroke-width \
                text-anchor text-decoration text-overflow text-rendering title transform \
                transform-origin unicode-bidi vector-effect visibility white-space \
                word-spacing writing-mode",
            ),
            replace: vec![],
            comments: false,
            data: false,
        }
    }
}
impl Config {
    pub(crate) fn options(ctx: &mut Ctx, options: &Value) -> Js<Self> {
        let options = dictionary(ctx, options)?;
        let value = ctx.member_get(&options, "sanitizer")?;
        Self::read(ctx, &value)
    }
    fn read(ctx: &mut Ctx, v: &Value) -> Js<Self> {
        if matches!(v, Undefined) || matches!(v,Value::Str(s) if s.as_ref()=="default") {
            return Ok(Self::default());
        }
        if !matches!(v, Null) && v.as_obj().is_none() {
            return Err(invalid(ctx));
        }
        let obj = dictionary(ctx, v)?;
        let v = &obj;
        let elements = Rules::read(ctx, v, "elements", "removeElements", Element::read)?;
        let attrs = attrs(ctx, v)?;
        let data = boolean(ctx, v, "dataAttributes")?;
        if !attrs.allow && data.is_some() {
            return Err(invalid(ctx));
        }
        let data = data.unwrap_or(attrs.allow);
        if data && attrs.entries.iter().any(Name::data) {
            return Err(invalid(ctx));
        }
        for (i, e) in elements.entries.iter().enumerate() {
            if elements.entries[..i]
                .iter()
                .any(|other| other.name == e.name)
            {
                return Err(invalid(ctx));
            }
            for a in &e.attrs.entries {
                let global = attrs.entries.contains(a) || (data && a.data());
                if global == (!attrs.allow || e.attrs.allow) {
                    return Err(invalid(ctx));
                }
            }
        }
        let mut replace = vec![];
        for x in list(ctx, v, "replaceWithChildrenElements")?.unwrap_or_default() {
            let n = Name::read(ctx, &x, true)?;
            if n.root() || replace.contains(&n) || elements.entries.iter().any(|e| e.name == n) {
                return Err(invalid(ctx));
            }
            replace.push(n);
        }
        Ok(Self {
            elements,
            attrs,
            replace,
            comments: boolean(ctx, v, "comments")?.unwrap_or(true),
            data,
        })
    }
    fn attribute(&self, local: Option<&Rules<Name>>, key: &str, value: &str) -> bool {
        if events::handlers::HANDLERS.contains(&key)
            || events::handlers::WINDOW.contains(&key)
            || matches!(key, "srcdoc" | "is" | "onbegin" | "onrepeat" | "onend")
        {
            return false;
        }
        if matches!(
            key,
            "href" | "xlink:href" | "action" | "formaction" | "src" | "data"
        ) && value
            .trim_start_matches(|c: char| c <= ' ')
            .replace(['\t', '\n', '\r'], "")
            .to_ascii_lowercase()
            .starts_with("javascript:")
        {
            return false;
        }
        let n = if let Some(k) = key.strip_prefix("xlink:") {
            Name {
                local: k.into(),
                ns: "http://www.w3.org/1999/xlink".into(),
            }
        } else {
            Name {
                local: key.into(),
                ns: String::new(),
            }
        };
        if let Some(r) = local {
            if r.entries.contains(&n) {
                return r.allow;
            }
            if r.allow && !self.attrs.allow {
                return false;
            }
        }
        self.attrs.entries.contains(&n) == self.attrs.allow || (self.data && n.data())
    }
    pub(crate) fn append(&self, doc: &mut Document, target: NodeId, html: &str) {
        let tag = match &doc.get(target).data {
            NodeData::Element(e) => e.tag.as_str(),
            _ => "body",
        };
        // Even text nodes become executable content in a script context.
        if tag == "script" {
            return;
        }
        let unwrap_tables = self
            .replace
            .iter()
            .any(|n| n.ns == HTML && n.local == "table");
        let mut frag = html::parse_fragment(html, tag, unwrap_tables);
        let mut stack = vec![(frag.root(), target)];
        while let Some((id, parent)) = stack.pop() {
            let node = frag.get_mut(id);
            let mut data = std::mem::replace(&mut node.data, NodeData::DocumentFragment);
            let mut unwrap = false;
            match &mut data {
                NodeData::Document => unwrap = true,
                NodeData::Element(e)
                    if e.namespace.is_none()
                        && matches!(e.tag.as_str(), "html" | "head" | "body") =>
                {
                    unwrap = true
                }
                NodeData::Element(e) => {
                    let ns = e.namespace.as_deref().unwrap_or(HTML);
                    if matches!(
                        e.tag.as_str(),
                        "script"
                            | "iframe"
                            | "object"
                            | "embed"
                            | "frame"
                            | "base"
                            | "use"
                            | "animate"
                            | "set"
                            | "animatetransform"
                            | "animatemotion"
                    ) {
                        continue;
                    }
                    let name = Name {
                        local: match (ns, e.tag.as_str()) {
                            (SVG, "foreignobject") => "foreignObject".into(),
                            (SVG, "textpath") => "textPath".into(),
                            _ => e.tag.clone(),
                        },
                        ns: ns.into(),
                    };
                    unwrap = self.replace.contains(&name);
                    if unwrap && e.tag == "template" {
                        continue;
                    }
                    if !unwrap {
                        let entry = self.elements.entries.iter().find(|e| e.name == name);
                        if entry.is_some() != self.elements.allow {
                            continue;
                        }
                        e.attrs
                            .retain(|k, v| self.attribute(entry.map(|e| &e.attrs), k, v));
                    }
                }
                NodeData::Comment(_) if self.comments => (),
                NodeData::Text(text) => {
                    if let Some(&last) = doc.get(parent).children.last() {
                        if let NodeData::Text(previous) = &mut doc.get_mut(last).data {
                            previous.push_str(text);
                            continue;
                        }
                    }
                }
                _ => continue,
            }
            let dst = if unwrap {
                parent
            } else {
                doc.append_child(parent, data)
            };
            stack.extend(node.children.iter().rev().map(|&c| (c, dst)));
        }
    }
}
pub(crate) fn set_html(ctx: &mut Ctx, target: NodeId, args: &[Value]) -> Js {
    let Some(input) = args.first() else {
        return Err(ctx.make_error("TypeError", "setHTML requires input"));
    };
    let html = primitives::decode_lumen_string(&ctx.coerce_string(input)?);
    let config = Config::options(ctx, arg(args, 1))?;
    let state = host_state(ctx);
    crate::iframe::detach_subtree(ctx, target, false);
    state.bump_dom_version();
    state.note_document_names(target);
    let mut doc = state.doc.borrow_mut();
    dom_helpers::clear_light_dom(&mut doc, target);
    config.append(&mut doc, target, &html);
    for child in doc.get(target).children.clone().into_iter().rev() {
        if elements::controls::inserted(&mut doc, child) {
            break;
        }
    }
    drop(doc);
    state.note_document_names(target);
    Ok(Undefined)
}
