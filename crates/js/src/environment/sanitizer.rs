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

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Config {
    elements: Rules<Element>,
    attrs: Rules<Name>,
    replace: Vec<Name>,
    comments: bool,
    data: bool,
    javascript_urls: bool,
    instructions: Rules<String>,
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
            javascript_urls: false,
            instructions: Rules {
                allow: true,
                entries: vec![],
            },
        }
    }
}
impl Config {
    pub(crate) fn stream_options(ctx: &mut Ctx, opts: &Value, safe: bool) -> Js<Self> {
        let options = dictionary(ctx, opts)?;
        let value = ctx.member_get(&options, "sanitizer")?;
        if !safe && matches!(value, Undefined) {
            return Self::read(ctx, &Null);
        }
        if let Some(config) = instance(ctx, &value)? {
            return Ok(config);
        }
        Self::read(ctx, &value)
    }
    pub(crate) fn options(ctx: &mut Ctx, options: &Value) -> Js<Self> {
        Self::stream_options(ctx, options, true)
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
            javascript_urls: boolean(ctx, v, "javascriptURLs")?.unwrap_or(true),
            instructions: Rules::read(
                ctx,
                v,
                "processingInstructions",
                "removeProcessingInstructions",
                |ctx, x, _| target(ctx, x),
            )?,
        })
    }
    fn attribute(&self, local: Option<&Rules<Name>>, key: &str, value: &str, safe: bool) -> bool {
        if safe
            && (events::handlers::HANDLERS.contains(&key)
                || events::handlers::WINDOW.contains(&key)
                || matches!(key, "srcdoc" | "is" | "onbegin" | "onrepeat" | "onend"))
        {
            return false;
        }
        if (safe || !self.javascript_urls)
            && matches!(
                key,
                "href" | "xlink:href" | "action" | "formaction" | "src" | "data"
            )
            && value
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
        let tag = tag.to_owned();
        self.append_stream(doc, target, html, &tag, true, &mut Default::default());
    }
    pub(crate) fn append_stream(
        &self,
        doc: &mut Document,
        target: NodeId,
        html: &str,
        tag: &str,
        safe: bool,
        emitted: &mut std::collections::HashMap<NodeId, NodeId>,
    ) {
        // Even text nodes become executable content in a script context.
        if safe && tag == "script" {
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
            // Replaying an open prefix allocates the same source IDs. Reuse
            // previously published nodes even if script moved them elsewhere.
            if let Some(&live) = emitted.get(&id) {
                stack.extend(node.children.iter().rev().map(|&c| (c, live)));
                continue;
            }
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
                    if safe
                        && matches!(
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
                        )
                    {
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
                            .retain(|k, v| self.attribute(entry.map(|e| &e.attrs), k, v, safe));
                    }
                }
                NodeData::ProcessingInstruction(pi)
                    if self.instructions.entries.contains(&pi.target)
                        == self.instructions.allow => {}
                NodeData::Comment(_) if self.comments => (),
                NodeData::Text(text) => {
                    if let Some(&last) = doc.get(parent).children.last() {
                        if let NodeData::Text(previous) = &mut doc.get_mut(last).data {
                            previous.push_str(text);
                            emitted.insert(id, last);
                            continue;
                        }
                    }
                }
                _ => continue,
            }
            let dst = if unwrap {
                parent
            } else {
                let live = doc.append_child(parent, data);
                emitted.insert(id, live);
                live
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

fn target(ctx: &mut Ctx, value: &Value) -> Js<String> {
    let t = if value.as_obj().is_some() {
        let t = ctx.member_get(value, "target")?;
        if matches!(t, Undefined) {
            return Err(invalid(ctx));
        }
        t
    } else {
        value.clone()
    };
    Ok(ctx.coerce_string(&t)?.to_string())
}

fn array<T>(ctx: &mut Ctx, list: &[T], convert: impl Fn(&mut Ctx, &T) -> Js) -> Js {
    let entries = list
        .iter()
        .map(|item| convert(ctx, item))
        .collect::<Js<Vec<_>>>()?;
    Ok(ctx.make_array(entries))
}
impl Name {
    fn value(&self, ctx: &mut Ctx) -> Js {
        let ns = if self.ns.is_empty() {
            Null
        } else {
            Value::str(self.ns.as_str())
        };
        object(
            ctx,
            &[("name", Value::str(self.local.as_str())), ("namespace", ns)],
        )
    }
}
impl Rules<Name> {
    fn write(&self, ctx: &mut Ctx, obj: &Value) -> Js<()> {
        let a = array(ctx, &self.entries, |ctx, n| n.value(ctx))?;
        ctx.member_set(
            obj,
            if self.allow {
                "attributes"
            } else {
                "removeAttributes"
            },
            a,
        )?;
        Ok(())
    }
}
impl<T: PartialEq> Rules<T> {
    fn update(&mut self, value: T, allow: bool) {
        if allow != self.allow {
            self.entries.retain(|x| *x != value)
        } else if !self.entries.contains(&value) {
            self.entries.push(value)
        }
    }
}
impl Config {
    fn snapshot(&self, ctx: &mut Ctx) -> Js {
        let elements = array(ctx, &self.elements.entries, |ctx, e| {
            let obj = e.name.value(ctx)?;
            if self.elements.allow {
                e.attrs.write(ctx, &obj)?
            }
            Ok(obj)
        })?;
        let replace = array(ctx, &self.replace, |ctx, n| n.value(ctx))?;
        let instructions = array(ctx, &self.instructions.entries, |ctx, target| {
            object(ctx, &[("target", Value::str(target.as_str()))])
        })?;
        let obj = object(
            ctx,
            &[
                (
                    if self.elements.allow {
                        "elements"
                    } else {
                        "removeElements"
                    },
                    elements,
                ),
                ("replaceWithChildrenElements", replace),
                (
                    if self.instructions.allow {
                        "processingInstructions"
                    } else {
                        "removeProcessingInstructions"
                    },
                    instructions,
                ),
                ("comments", Bool(self.comments)),
                ("javascriptURLs", Bool(self.javascript_urls)),
            ],
        )?;
        self.attrs.write(ctx, &obj)?;
        if self.attrs.allow {
            ctx.member_set(&obj, "dataAttributes", Bool(self.data))?;
        }
        Ok(obj)
    }
    fn store(&self, ctx: &mut Ctx, obj: &Value) -> Js {
        let snapshot = self.snapshot(ctx)?;
        ctx.invoke(
            collections::root(ctx, "collections.set"),
            collections::root(ctx, "sanitizer.config"),
            &[obj.clone(), snapshot],
        )
    }
    fn edit_element(&mut self, ctx: &mut Ctx, op: &str, v: &Value) -> Js<()> {
        let allow = op == "allowElement";
        let replace = op == "replaceElementWithChildren";
        let e = Element::read(ctx, v, allow)?;
        if replace && e.name.root() {
            return Ok(());
        }
        if replace {
            if !self.replace.contains(&e.name) {
                self.replace.push(e.name.clone())
            }
        } else {
            self.replace.retain(|n| *n != e.name)
        }
        let entries = &mut self.elements.entries;
        if replace || allow != self.elements.allow {
            entries.retain(|old| old.name != e.name);
        } else if let Some(old) = entries.iter_mut().find(|old| old.name == e.name) {
            *old = e;
        } else {
            entries.push(e)
        }
        Ok(())
    }
}

// Keep canonical dictionaries private to the realm. A get() call constructs
// fresh nested arrays, so edits to a returned snapshot cannot alter policy.
fn instance(ctx: &mut Ctx, obj: &Value) -> Js<Option<Config>> {
    if obj.as_obj().is_none() {
        return Ok(None);
    }
    let stored = ctx.invoke(
        collections::root(ctx, "collections.get"),
        collections::root(ctx, "sanitizer.config"),
        std::slice::from_ref(obj),
    )?;
    if matches!(stored, Undefined) {
        return Ok(None);
    }
    Ok(Some(Config::read(ctx, &stored)?))
}
fn method(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let Some(mut config) = instance(ctx, &obj)? else {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    };
    if op == "get" {
        return config.snapshot(ctx);
    }
    let Some(v) = args.first() else {
        return Err(ctx.make_error("TypeError", "Missing sanitizer argument"));
    };
    let before = config.clone();
    match op {
        "setComments" => config.comments = v.boolean_value(ctx),
        "setDataAttributes" if config.attrs.allow => {
            config.data = v.boolean_value(ctx);
            if config.data {
                config.attrs.entries.retain(|n| !n.data());
                for e in &mut config.elements.entries {
                    if e.attrs.allow {
                        e.attrs.entries.retain(|n| !n.data())
                    }
                }
            }
        }
        "setJavascriptURLs" => config.javascript_urls = v.boolean_value(ctx),
        "allowElement" | "removeElement" | "replaceElementWithChildren" => {
            config.edit_element(ctx, op, v)?
        }
        "allowProcessingInstruction" | "removeProcessingInstruction" => config
            .instructions
            .update(target(ctx, v)?, op == "allowProcessingInstruction"),
        "allowAttribute" | "removeAttribute" => {
            let n = Name::read(ctx, v, false)?;
            let allow = op == "allowAttribute";
            if !(config.data && n.data()) {
                for e in &mut config.elements.entries {
                    if e.attrs.allow == allow || !allow {
                        e.attrs.entries.retain(|a| *a != n)
                    }
                }
                config.attrs.update(n, allow);
            }
        }
        _ => (),
    }
    if before == config {
        return Ok(Bool(false));
    }
    config.store(ctx, &obj)?;
    Ok(Bool(true))
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let weak = global(ctx, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(g, "sanitizer.config", map);
    let ctor = constructor(ctx, "Sanitizer", 0, |ctx, obj, args| {
        Config::read(ctx, arg(args, 0))?.store(ctx, obj)
    })?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &proto,
        &[
            ("get", 0),
            ("setComments", 1),
            ("setDataAttributes", 1),
            ("setJavascriptURLs", 1),
            ("allowElement", 1),
            ("removeElement", 1),
            ("replaceElementWithChildren", 1),
            ("allowAttribute", 1),
            ("removeAttribute", 1),
            ("allowProcessingInstruction", 1),
            ("removeProcessingInstruction", 1),
        ],
        method,
    )?;
    hidden(ctx, g, "Sanitizer", ctor)
}
