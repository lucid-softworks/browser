//! Native wrapper allocation and DOM interface selection.
use super::*;

const HTML_INTERFACES: &[&str] = &[
    "HTMLBaseElement",
    "HTMLParamElement",
    "HTMLDivElement",
    "HTMLSpanElement",
    "HTMLParagraphElement",
    "HTMLAnchorElement",
    "HTMLImageElement",
    "HTMLInputElement",
    "HTMLButtonElement",
    "HTMLSelectElement",
    "HTMLOptionElement",
    "HTMLOptGroupElement",
    "HTMLTextAreaElement",
    "HTMLFormElement",
    "HTMLLabelElement",
    "HTMLUListElement",
    "HTMLOListElement",
    "HTMLLIElement",
    "HTMLTableElement",
    "HTMLTableRowElement",
    "HTMLTableCellElement",
    "HTMLTableSectionElement",
    "HTMLTableColElement",
    "HTMLTableCaptionElement",
    "HTMLHeadingElement",
    "HTMLPreElement",
    "HTMLQuoteElement",
    "HTMLHRElement",
    "HTMLBRElement",
    "HTMLScriptElement",
    "HTMLStyleElement",
    "HTMLLinkElement",
    "HTMLMetaElement",
    "HTMLTitleElement",
    "HTMLHeadElement",
    "HTMLBodyElement",
    "HTMLFrameSetElement",
    "HTMLHtmlElement",
    "HTMLCanvasElement",
    "HTMLMediaElement",
    "HTMLSourceElement",
    "HTMLTrackElement",
    "HTMLIFrameElement",
    "HTMLEmbedElement",
    "HTMLObjectElement",
    "HTMLPictureElement",
    "HTMLTemplateElement",
    "HTMLSlotElement",
    "HTMLDataListElement",
    "HTMLFieldSetElement",
    "HTMLLegendElement",
    "HTMLDetailsElement",
    "HTMLDialogElement",
    "HTMLMenuElement",
    "HTMLMapElement",
    "HTMLAreaElement",
    "HTMLDListElement",
    "HTMLDataElement",
    "HTMLTimeElement",
    "HTMLOutputElement",
    "HTMLProgressElement",
    "HTMLMeterElement",
    "HTMLModElement",
    "HTMLFrameElement",
    "HTMLFontElement",
    "HTMLDirectoryElement",
    "HTMLMarqueeElement",
];

pub(crate) fn html_interface(tag: &str) -> &'static str {
    match tag {
        "frame" => "HTMLFrameElement",
        "font" => "HTMLFontElement",
        "dir" => "HTMLDirectoryElement",
        "marquee" => "HTMLMarqueeElement",
        "base" => "HTMLBaseElement",
        "param" => "HTMLParamElement",
        "blockquote" | "q" => "HTMLQuoteElement",
        "br" => "HTMLBRElement",
        "caption" => "HTMLTableCaptionElement",
        "col" | "colgroup" => "HTMLTableColElement",
        "data" => "HTMLDataElement",
        "datalist" => "HTMLDataListElement",
        "del" | "ins" => "HTMLModElement",
        "details" => "HTMLDetailsElement",
        "dl" => "HTMLDListElement",
        "hr" => "HTMLHRElement",
        "legend" => "HTMLLegendElement",
        "map" => "HTMLMapElement",
        "menu" => "HTMLMenuElement",
        "meter" => "HTMLMeterElement",
        "optgroup" => "HTMLOptGroupElement",
        "picture" => "HTMLPictureElement",
        "pre" => "HTMLPreElement",
        "progress" => "HTMLProgressElement",
        "slot" => "HTMLSlotElement",
        "source" => "HTMLSourceElement",
        "tbody" | "thead" | "tfoot" => "HTMLTableSectionElement",
        "time" => "HTMLTimeElement",
        "track" => "HTMLTrackElement",
        "dialog" => "HTMLDialogElement",
        "div" => "HTMLDivElement",
        "span" => "HTMLSpanElement",
        "p" => "HTMLParagraphElement",
        "a" => "HTMLAnchorElement",
        "area" => "HTMLAreaElement",
        "img" => "HTMLImageElement",
        "input" => "HTMLInputElement",
        "button" => "HTMLButtonElement",
        "select" => "HTMLSelectElement",
        "option" => "HTMLOptionElement",
        "textarea" => "HTMLTextAreaElement",
        "form" => "HTMLFormElement",
        "fieldset" => "HTMLFieldSetElement",
        "label" => "HTMLLabelElement",
        "output" => "HTMLOutputElement",
        "ul" => "HTMLUListElement",
        "ol" => "HTMLOListElement",
        "li" => "HTMLLIElement",
        "table" => "HTMLTableElement",
        "tr" => "HTMLTableRowElement",
        "td" => "HTMLTableCellElement",
        "th" => "HTMLTableCellElement",
        "canvas" => "HTMLCanvasElement",
        "video" => "HTMLVideoElement",
        "audio" => "HTMLAudioElement",
        "iframe" => "HTMLIFrameElement",
        "template" => "HTMLTemplateElement",
        "object" => "HTMLObjectElement",
        "embed" => "HTMLEmbedElement",
        "h1" => "HTMLHeadingElement",
        "h2" => "HTMLHeadingElement",
        "h3" => "HTMLHeadingElement",
        "h4" => "HTMLHeadingElement",
        "h5" => "HTMLHeadingElement",
        "h6" => "HTMLHeadingElement",
        "body" => "HTMLBodyElement",
        "frameset" => "HTMLFrameSetElement",
        "html" => "HTMLHtmlElement",
        "head" => "HTMLHeadElement",
        "script" => "HTMLScriptElement",
        "style" => "HTMLStyleElement",
        "link" => "HTMLLinkElement",
        "meta" => "HTMLMetaElement",
        "title" => "HTMLTitleElement",
        _ => "HTMLElement",
    }
}

/// Intrinsics and reusable descriptors for installing a realm's interface objects.
pub(super) struct Interfaces {
    global: Value,
    define: Value,
    set_proto: Value,
    tag: Value,
    builtin: Value,
    readonly: Value,
    constant: Value,
}

impl Interfaces {
    pub(super) fn new(ctx: &mut Ctx) -> Result<Self, Value> {
        let global = ctx.global_this();
        let object = ctx.member_get(&global, "Object")?;
        let symbol = ctx.member_get(&global, "Symbol")?;
        let mut descriptor = |writable, enumerable, configurable| {
            let d = ctx.new_object_with_proto(&Value::Null);
            ctx.member_set(&d, "writable", Value::Bool(writable))?;
            ctx.member_set(&d, "enumerable", Value::Bool(enumerable))?;
            ctx.member_set(&d, "configurable", Value::Bool(configurable))?;
            Ok::<_, Value>(d)
        };
        Ok(Self {
            global,
            builtin: descriptor(true, false, true)?,
            readonly: descriptor(false, false, true)?,
            constant: descriptor(false, true, false)?,
            define: ctx.member_get(&object, "defineProperty")?,
            set_proto: ctx.member_get(&object, "setPrototypeOf")?,
            tag: ctx.member_get(&symbol, "toStringTag")?,
        })
    }

    pub(super) fn builtin(
        &self,
        ctx: &mut Ctx,
        obj: &Value,
        name: &str,
        value: Value,
    ) -> Result<(), Value> {
        if name.starts_with("__") && ctx.values_strict_equal(obj, &self.global) {
            // Internal host entries never belong on the page global.
            return set_host_value(ctx, name, value);
        }
        self.property(ctx, obj, Value::str(name), value, &self.builtin)
    }

    fn property(
        &self,
        ctx: &mut Ctx,
        obj: &Value,
        key: Value,
        value: Value,
        desc: &Value,
    ) -> Result<(), Value> {
        ctx.member_set(desc, "value", value)?;
        ctx.invoke(
            self.define.clone(),
            Value::Undefined,
            &[obj.clone(), key, desc.clone()],
        )?;
        Ok(())
    }

    pub(super) fn constants<N: Copy + Into<f64>>(
        &self,
        ctx: &mut Ctx,
        name: &str,
        constants: &[(&str, N)],
    ) -> Result<(), Value> {
        let ctor = ctx.member_get(&self.global, name)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        for &(key, n) in constants {
            for obj in [&ctor, &proto] {
                self.property(
                    ctx,
                    obj,
                    Value::str(key),
                    Value::Num(n.into()),
                    &self.constant,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn install(
        &self,
        ctx: &mut Ctx,
        name: &str,
        parent: Option<&str>,
        illegal: bool,
    ) -> Result<(), Value> {
        let base = parent
            .map(|name| ctx.member_get(&self.global, name))
            .transpose()?;
        self.define(ctx, name, base.as_ref(), illegal).map(|_| ())
    }

    pub(super) fn define(
        &self,
        ctx: &mut Ctx,
        name: &str,
        parent: Option<&Value>,
        illegal: bool,
    ) -> Result<Value, Value> {
        // Some base interfaces already carry methods installed by earlier native bindings.
        // Keep their prototype objects so previously created wrappers stay valid.
        let existing = ctx.member_get(&self.global, name)?;
        let proto = if existing.is_callable() {
            ctx.member_get(&existing, "prototype")?
        } else {
            Value::Obj(ctx.new_object())
        };
        let ctor = if existing.is_callable() && !illegal {
            // Preserve custom JS constructor bodies and the methods already
            // present on their prototypes.
            self.property(
                ctx,
                &existing,
                Value::str("name"),
                Value::str(name),
                &self.readonly,
            )?;
            let desc = ctx.new_object_with_proto(&Value::Null);
            ctx.member_set(&desc, "writable", Value::Bool(false))?;
            ctx.invoke(
                self.define.clone(),
                Value::Undefined,
                &[existing.clone(), Value::str("prototype"), desc],
            )?;
            existing
        } else {
            // Native constructors must return their own instance. The constructor
            // already traces its prototype, so avoid capturing a strong GC edge.
            let instance_proto = lumen::embed::WeakObject::new(&proto);
            let ctor = ctx.new_native_fn(
                name,
                if name == "ShadowAnimation" { 2 } else { 0 },
                Rc::new(move |ctx, _, _| {
                    if illegal {
                        Err(ctx.make_error("TypeError", "Illegal constructor"))
                    } else if ctx.is_constructing() {
                        let proto = instance_proto
                            .as_ref()
                            .and_then(|w| w.upgrade())
                            .ok_or_else(|| ctx.make_error("TypeError", "Missing prototype"))?;
                        Ok(ctx.new_object_with_proto(&proto))
                    } else {
                        Ok(Value::Undefined)
                    }
                }),
            );
            ctx.set_constructor_prototype(&ctor, &proto);
            self.property(
                ctx,
                &self.global,
                Value::str(name),
                ctor.clone(),
                &self.builtin,
            )?;
            ctor
        };
        if let Some(base) = parent {
            if base.is_callable() {
                let base_proto = ctx.member_get(base, "prototype")?;
                for pair in [[proto.clone(), base_proto], [ctor.clone(), base.clone()]] {
                    ctx.invoke(self.set_proto.clone(), Value::Undefined, &pair)?;
                }
            }
        }
        self.property(
            ctx,
            &proto,
            self.tag.clone(),
            Value::str(name),
            &self.readonly,
        )?;
        if let Some(prototypes) = ctx.realm_value_for_host(&self.global, "browser.prototypes") {
            ctx.member_set(&prototypes, name, proto)?;
        }
        Ok(ctor)
    }
}

fn is_svg(ns: &Value) -> bool {
    matches!(ns, Value::Str(s) if &**s == "http://www.w3.org/2000/svg")
}

fn apply_prototype(ctx: &mut Ctx, wrapper: &Value, id: dom::NodeId) -> Result<(), Value> {
    let state = host_state(ctx);
    let kind = node_type(&state.doc.borrow().get(id).data);
    let name = match kind {
        1 => {
            let ns = ctx.member_get(wrapper, "namespaceURI")?;
            let svg = is_svg(&ns);
            let tag = ctx.member_get(wrapper, if svg { "localName" } else { "tagName" })?;
            let tag = tag.to_rust_string_lossy(ctx).to_ascii_lowercase();
            if svg {
                svg_interfaces::interface(&tag).unwrap_or("SVGElement")
            } else {
                html_interface(&tag)
            }
        }
        3 => "Text",
        4 => "CDATASection",
        7 => "ProcessingInstruction",
        8 => "Comment",
        10 => "DocumentType",
        11 => "DocumentFragment",
        _ => return Ok(()),
    };
    set_interface(ctx, wrapper, name)
}

fn set_interface(ctx: &mut Ctx, wrapper: &Value, name: &str) -> Result<(), Value> {
    let prototypes = collections::root(ctx, "browser.prototypes");
    let proto = ctx.member_get(&prototypes, name)?;
    if proto.as_obj().is_some() {
        let set = collections::root(ctx, "browser.setPrototype");
        ctx.invoke(set, Value::Undefined, &[wrapper.clone(), proto])?;
    }
    Ok(())
}

// These getters only retain primitive data. Holding a JS object inside a
// native closure would hide an edge from Lumen's wrapper garbage collector.
pub(crate) fn getter(ctx: &Ctx, obj: &Value, key: &str, value: Value) {
    let get = ctx.new_native_fn(
        &format!("get {key}"),
        0,
        Rc::new(move |_, _, _| Ok(value.clone())),
    );
    ctx.define_accessor_value(obj, key, Some(get), None, false);
}

enum ElementName {
    Svg(String),
    Html(String),
}

pub(crate) fn arena_name(ctx: &mut Ctx, data: &dom::NodeData) -> Value {
    use dom::NodeData::*;
    match data {
        Element(e)
            if matches!(
                e.namespace.as_deref(),
                Some("http://www.w3.org/1998/Math/MathML" | "http://www.w3.org/2000/svg")
            ) =>
        {
            js_str(ctx, html::element_local_name(e))
        }
        Element(e) => js_str(ctx, &e.tag.to_ascii_lowercase().to_uppercase()),
        Text(_) => Value::str("#text"),
        Comment(_) => Value::str("#comment"),
        Document => Value::str("#document"),
        DocumentFragment => Value::str("#document-fragment"),
        Cdata(_) => Value::str("#cdata-section"),
        ProcessingInstruction(p) => js_str(ctx, &p.target),
        DocumentType(d) => js_str(ctx, &d.name),
    }
}

pub(crate) fn qualified_name(ctx: &mut Ctx, meta: &Value) -> Result<Value, Value> {
    let tag = ctx.member_get(meta, "qualifiedName")?;
    if matches!(ctx.member_get(meta, "isHTML")?, Value::Bool(true)) {
        let upper = tag.to_rust_string_lossy(ctx).to_ascii_uppercase();
        return Ok(js_str(ctx, &upper));
    }
    Ok(tag)
}

fn node_fields(
    ctx: &mut Ctx,
    obj: &Value,
    id: dom::NodeId,
    meta: &Value,
) -> Result<Option<ElementName>, Value> {
    use dom::NodeData::*;
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let data = &doc.get(id).data;
    let kind = node_type(data);
    navigation::install(ctx, obj, id);
    getter(ctx, obj, "nodeType", Value::Num(kind.into()));
    let mut ns = Value::Null;
    let mut prefix = Value::Null;
    let mut local = Value::Null;
    let mut tag = Value::str("");
    let name = arena_name(ctx, data);
    match data {
        Element(e) => {
            local = js_str(ctx, html::element_local_name(e));
            ns = js_str(
                ctx,
                e.namespace
                    .as_deref()
                    .unwrap_or("http://www.w3.org/1999/xhtml"),
            );
            tag = name.clone();
        }
        ProcessingInstruction(_) => getter(ctx, obj, "target", name.clone()),
        _ => {}
    }
    drop(doc);
    // createElementNS and XML factories preserve case and qualified names
    // separately from the HTML parser's arena tag.
    let name = if kind == 1 && meta.as_obj().is_some() {
        let mut string = |key| {
            Ok::<_, Value>(match ctx.member_get(meta, key)? {
                s @ Value::Str(_) => s,
                _ => Value::Null,
            })
        };
        ns = string("namespaceURI")?;
        local = string("localName")?;
        prefix = string("prefix")?;
        tag = qualified_name(ctx, meta)?;
        tag.clone()
    } else {
        name
    };
    // Keep the normalized name for native initialization. Reading it back
    // through the public getters would enter Lumen again for every element.
    let element = if is_svg(&ns) {
        let normalized = local.to_rust_string_lossy(ctx).to_ascii_lowercase();
        hidden(ctx, obj, "__localName", Value::str(&normalized))?;
        Some(ElementName::Svg(normalized))
    } else if matches!(&ns, Value::Str(s) if &**s=="http://www.w3.org/1999/xhtml") {
        Some(ElementName::Html(
            tag.to_rust_string_lossy(ctx).to_ascii_lowercase(),
        ))
    } else {
        None
    };
    for (key, value) in [
        ("tagName", tag),
        ("nodeName", name),
        ("namespaceURI", ns),
        ("localName", local),
        ("prefix", prefix),
    ] {
        getter(ctx, obj, key, value);
    }
    Ok(element)
}

pub(super) fn node_id(ctx: &mut Ctx, value: &Value) -> Option<dom::NodeId> {
    let n = value.as_num_opt()?;
    (n >= 0. && n.fract() == 0. && n < host_state(ctx).doc.borrow().len() as f64)
        .then_some(dom::NodeId(n as usize))
}

pub(super) fn wrap(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [number, meta, ..] = args else {
        return Ok(Value::Null);
    };
    let Some(id) = node_id(ctx, number) else {
        return Ok(Value::Null);
    };
    let state = host_state(ctx);
    if let Some(cached) = state
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(|w| w.upgrade())
    {
        return Ok(cached);
    }
    wrap_new(ctx, &state, id, meta)
}

/// The caller allocated the node or established a cache miss.
// The realm roots keep these objects traced. Borrow their weak handles together
// so creating a wrapper needs only one realm resource lookup.
struct WrapperBindings {
    realm: HandleRealm,
    prototypes: lumen::embed::WeakObject,
    anchors: lumen::embed::WeakObject,
    add: lumen::embed::WeakObject,
    node: lumen::embed::WeakObject,
    token: lumen::embed::WeakObject,
}

impl WrapperBindings {
    fn current(ctx: &Ctx) -> Rc<Self> {
        ctx.realm_resource_for_host(&ctx.global_this())
            .expect("wrapper bindings")
    }

    // Lumen retains WeakSet entries until it traces the DOM groups and sweeps
    // unreachable keys. This keeps an otherwise unreferenced sibling's expandos
    // alive until the tree is traced without defining a self-reference on every
    // wrapper. Neither the set nor its captured intrinsic is exposed to script.
    fn anchor(&self, ctx: &mut Ctx, obj: &Value) -> Result<(), Value> {
        let set = self.anchors.upgrade().expect("rooted wrapper set");
        let add = self.add.upgrade().expect("rooted WeakSet.add");
        ctx.invoke(add, set, std::slice::from_ref(obj)).map(|_| ())
    }
}

pub(super) fn wrap_new(
    ctx: &mut Ctx,
    state: &HostState,
    id: dom::NodeId,
    meta: &Value,
) -> Result<Value, Value> {
    // Nodes with no qualified-name overrides can use shared prototype
    // accessors. Avoid allocating a set of closures for each new wrapper.
    let simple = match &state.doc.borrow().get(id).data {
        dom::NodeData::Element(e) if e.namespace.is_none() && matches!(meta, Value::Undefined) => {
            Some((
                html_interface(&e.tag),
                environment::elements::controls::initialization(&e.tag),
            ))
        }
        dom::NodeData::Text(_) => Some(("Text", None)),
        dom::NodeData::Comment(_) => Some(("Comment", None)),
        _ => None,
    };
    let bindings = WrapperBindings::current(ctx);
    let (obj, element) = if let Some((class, _)) = &simple {
        let proto = ctx.member_get(
            &bindings.prototypes.upgrade().expect("rooted prototypes"),
            class,
        )?;
        (
            bindings.realm.target(
                &proto,
                NODE_HANDLE,
                u32::try_from(id.0).expect("node index"),
            ),
            None,
        )
    } else {
        let obj = Value::Obj(ctx.new_object());
        let element = node_fields(ctx, &obj, id, meta)?;
        (obj, element)
    };
    bindings.anchor(ctx, &obj)?;
    if simple.is_some() {
        // Keep compatibility with bindings that still consume numeric IDs.
        // Native methods can read the branded handle without invoking script.
        let getter = bindings.node.upgrade().expect("rooted node getter");
        ctx.define_accessor_value(&obj, "__node", Some(getter), None, false);
    } else {
        hidden(ctx, &obj, "__node", Value::Num(id.0 as f64))?;
    }
    let token = bindings.token.upgrade().expect("rooted token getter");
    ctx.define_accessor_value(&obj, "__nodeRealmToken", Some(token), None, false);
    // Publish before enrichment, which can re-enter the DOM for this node.
    if let Some(weak) = lumen::embed::WeakObject::new(&obj) {
        state.node_wrappers.borrow_mut().insert(id, weak);
    }
    let obj = if let Some((_, init)) = simple {
        if let Some(init) = init {
            init(ctx, &obj)?;
        }
        // The native brand identifies an EventTarget even before it has
        // any listeners. Allocate its registry only on first use.
        obj
    } else {
        initialize(ctx, id, obj, element)?
    };
    if matches!(&state.doc.borrow().get(id).data, dom::NodeData::Element(e) if !e.attrs.is_empty())
    {
        environment::elements::controls::attributes(ctx, &obj, id)?;
    }
    Ok(obj)
}
pub(super) fn initialize_deferred(
    ctx: &mut Ctx,
    id: dom::NodeId,
    target: &Value,
    proxy: Value,
) -> Result<(), Value> {
    let element = node_fields(ctx, target, id, &Value::Undefined)?;

    WrapperBindings::current(ctx).anchor(ctx, &proxy)?;
    initialize(ctx, id, target.clone(), element)?;
    let owner = ctx.member_get(target, "__listeners")?;
    events::handlers::register_target(ctx, &proxy, owner)?;
    // Handler slots are keyed by the receiver. Install them on the same
    // proxy that script and event dispatch see, after it becomes a target.
    environment::elements::controls::attributes(ctx, &proxy, id)
}
fn initialize(
    ctx: &mut Ctx,
    id: dom::NodeId,
    obj: Value,
    element: Option<ElementName>,
) -> Result<Value, Value> {
    use environment::elements::controls;
    match element {
        Some(ElementName::Svg(tag)) => {
            set_interface(
                ctx,
                &obj,
                svg_interfaces::interface(&tag).unwrap_or("SVGElement"),
            )?;
            if let Some(init) = controls::initialization(&tag) {
                init(ctx, &obj)?;
            }
        }
        Some(ElementName::Html(tag)) => {
            set_interface(ctx, &obj, html_interface(&tag))?;
            if let Some(init) = controls::initialization(&tag) {
                init(ctx, &obj)?;
            }
        }
        None => apply_prototype(ctx, &obj, id)?,
    }
    events::handlers::init_listeners(ctx, &obj)?;

    Ok(obj)
}
pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    let prototypes = ctx.new_object_with_proto(&Value::Null);
    ctx.set_realm_value_for_host(global, "browser.prototypes", prototypes);
    let object = ctx.member_get(global, "Object")?;
    let define = ctx.member_get(&object, "defineProperty")?;
    ctx.set_realm_value_for_host(global, "browser.defineProperty", define);
    let symbol = ctx.member_get(global, "Symbol")?;
    let anchor = ctx.invoke(symbol, Value::Undefined, &[])?;
    let weak_set = ctx.member_get(global, "WeakSet")?;
    let anchors = ctx.construct_value(weak_set, &[])?;
    let add = ctx.member_get(&anchors, "add")?;
    ctx.set_realm_value_for_host(global, "browser.wrapperSet", anchors);
    ctx.set_realm_value_for_host(global, "browser.wrapperAdd", add);
    let getter = ctx.new_native_fn(
        "get __node",
        0,
        Rc::new(|ctx, obj, _| {
            Ok(ctx
                .host_handle_id(&obj, NODE_HANDLE)
                .map_or(Value::Undefined, |id| Value::Num(id as u32 as f64)))
        }),
    );
    ctx.set_realm_value_for_host(global, "browser.nodeIdGetter", getter);
    creation::install(ctx, global)?;
    // A shared getter avoids a defineProperty call for every wrapper.
    // Retain the token through a traced property, never a Rust strong edge.
    let token = collections::root(ctx, "browser.nodeToken");
    let weak = lumen::embed::WeakObject::new(&token).expect("node token");
    let getter = ctx.new_native_fn(
        "get __nodeRealmToken",
        0,
        Rc::new(move |_, _, _| Ok(weak.upgrade().unwrap_or(Value::Undefined))),
    );
    let desc = ctx.new_object_with_proto(&Value::Null);
    ctx.member_set(&desc, "value", token)?;
    ctx.invoke(
        collections::root(ctx, "browser.defineProperty"),
        Value::Undefined,
        &[getter.clone(), anchor, desc],
    )?;
    ctx.set_realm_value_for_host(global, "browser.nodeTokenGetter", getter);
    let binding = |key| {
        lumen::embed::WeakObject::new(&collections::root(ctx, key)).expect("wrapper intrinsic")
    };
    let bindings = WrapperBindings {
        realm: HandleRealm::current(ctx),
        prototypes: binding("browser.prototypes"),
        anchors: binding("browser.wrapperSet"),
        add: binding("browser.wrapperAdd"),
        node: binding("browser.nodeIdGetter"),
        token: binding("browser.nodeTokenGetter"),
    };
    ctx.set_realm_resource_for_host(global, Rc::new(bindings));
    let lookup = ctx.new_native_fn(
        "__nodeFor",
        1,
        Rc::new(
            |ctx, _, args| match args.first().and_then(|v| node_id(ctx, v)) {
                Some(id) => creation::document::wrap(ctx, id),
                None => Ok(Value::Null),
            },
        ),
    );
    set_host_value(ctx, "__nodeFor", lookup)?;
    let document = ctx.member_get(global, "document")?;
    let weak = lumen::embed::WeakObject::new(&document).unwrap();
    host_state(ctx)
        .node_wrappers
        .borrow_mut()
        .insert(dom::NodeId(0), weak);
    let canon = ctx.new_native_fn(
        "__canonNode",
        1,
        Rc::new(|ctx, _, args| {
            let Some(obj) = args.first() else {
                return Ok(Value::Undefined);
            };
            if obj.as_obj().is_some() {
                let raw = ctx.member_get(obj, "__node")?;
                if let Some(id) = node_id(ctx, &raw) {
                    let state = host_state(ctx);
                    let mut cache = state.node_wrappers.borrow_mut();
                    if let Some(current) = cache.get(&id).and_then(|v| v.upgrade()) {
                        return Ok(current);
                    }
                    if let Some(weak) = lumen::embed::WeakObject::new(obj) {
                        cache.insert(id, weak);
                    }
                }
            }
            Ok(obj.clone())
        }),
    );
    set_host_value(ctx, "__canonNode", canon)?;
    let cached = host_get(ctx, "__cachedNode");
    set_host_value(ctx, "__nodeById", cached)?;
    Ok(())
}

pub(super) fn install_html(ctx: &mut Ctx, interfaces: &Interfaces) -> Result<(), Value> {
    for name in HTML_INTERFACES {
        environment::custom::html_constructor(ctx, name)?;
        interfaces.install(ctx, name, Some("HTMLElement"), false)?;
    }
    for name in ["HTMLAudioElement", "HTMLVideoElement"] {
        environment::custom::html_constructor(ctx, name)?;
        interfaces.install(ctx, name, Some("HTMLMediaElement"), false)?;
    }
    let element = ctx.member_get(&interfaces.global, "Element")?;
    let proto = ctx.member_get(&element, "prototype")?;
    aria::install(ctx, &proto);
    collections::queries::install_methods(ctx, &proto, 1)?;
    let frag = ctx.member_get(&interfaces.global, "DocumentFragment")?;
    let frag = ctx.member_get(&frag, "prototype")?;
    collections::queries::install_methods(ctx, &frag, 11)?;
    mutations::install(ctx)?;
    environment::focus::install(ctx, &proto)?;
    environment::canvas::install(ctx)?;
    environment::activation::forms::install(ctx)?;
    creation::install_attributes(ctx, &proto, interfaces)?;
    install_metrics(ctx, &proto)?;
    environment::scroll::install(ctx, &proto)?;
    node_properties::install(ctx, &proto, node_properties::Interface::Element);
    install_string_reflections(ctx, &interfaces.global)?;
    environment::dataset::install(ctx, &proto);
    environment::elements::install(ctx)?;
    events::handlers::install_body(ctx)?;
    // Build global reflection descriptors once. Only the HTMLOrSVGElement
    // mixin belongs on the common Element prototype.
    let html = ctx.member_get(&interfaces.global, "HTMLElement")?;
    let html_proto = ctx.member_get(&html, "prototype")?;
    reflection::globals(ctx, &proto, &html_proto)?;
    events::handlers::install_event_target(ctx)
}

// CSSOM View uses the viewport for the document element in standards
// mode and the body in quirks mode. Neither depends on the page layout.
pub(crate) fn uses_viewport_client_size(doc: &dom::Document, id: dom::NodeId) -> bool {
    let Some(root) = navigation::related(doc, doc.root(), navigation::Relation::Child(false), true)
    else {
        return false;
    };
    if !doc.quirks_mode {
        return id == root;
    }
    doc.get(id).parent == Some(root)
        && doc.get(root).children.iter().copied().find(|&n| {
            matches!(&doc.get(n).data, dom::NodeData::Element(el) if el.tag == "body" || el.tag == "frameset")
        }) == Some(id)
}

fn install_metrics(ctx: &mut Ctx, proto: &Value) -> Result<(), Value> {
    for (name, field) in [
        ("offsetWidth", "ow"),
        ("offsetHeight", "oh"),
        ("offsetTop", "ot"),
        ("offsetLeft", "ol"),
        ("clientWidth", "cw"),
        ("clientHeight", "ch"),
        ("clientLeft", "cl"),
        ("clientTop", "ct"),
        ("scrollWidth", "sw"),
        ("scrollHeight", "sh"),
        ("offsetParent", "op"),
    ] {
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, this, _| {
                let global = ctx.global_this();
                let id = Value::Num(aria::receiver(ctx, &this)?.0 as f64);
                if matches!(field, "cw" | "ch")
                    && node_id(ctx, &id).is_some_and(|n| {
                        uses_viewport_client_size(&host_state(ctx).doc.borrow(), n)
                    })
                {
                    let _host = environment::enter_host(ctx);
                    let (width, height, _) = device_metrics();
                    let state = host_state(ctx);
                    let gutter =
                        crate::style_query::with_metric_styles(&state, None, |doc, styles| {
                            doc.get(doc.root())
                                .children
                                .iter()
                                .find_map(|id| styles.get(id))
                                .map(|s| s.scrollbar_gutters(true, [false; 2]))
                                .unwrap_or_default()
                        });
                    let client = if field == "cw" {
                        width - f64::from(gutter.left + gutter.right)
                    } else {
                        height - f64::from(gutter.top + gutter.bottom)
                    };
                    return Ok(Value::Num(client.max(0.)));
                }
                if matches!(field, "ow" | "oh" | "sw" | "sh") {
                    let _host = environment::enter_host(ctx);
                    let state = host_state(ctx);
                    if let Some(n) = node_id(ctx, &id) {
                        let offset = matches!(field, "ow" | "oh");
                        if offset {
                            if let Some((width, height)) =
                                crate::forced_layout::isolated_size(&state, n)
                            {
                                let size = if field == "ow" { width } else { height };
                                return Ok(Value::Num(size.round() as f64));
                            }
                        }
                        // Border-box sizes and viewport overflow are already in
                        // the layout snapshot. Neither needs offsetParent styles.
                        if offset || environment::scroll::viewport_owner(ctx, n) {
                            crate::forced_layout::ensure_layout_fresh(&state);
                            if let Some(&(_, _, w, h)) = state.layout_rects.borrow().get(&n.0) {
                                let size = match field {
                                    "ow" => w,
                                    "oh" => h,
                                    "sw" => state.doc_width.get().max(w),
                                    _ => state.doc_height.get().max(h),
                                }
                                .round();
                                // A laid-out empty body has a real zero offset height.
                                if offset || size != 0. {
                                    return Ok(Value::Num(size as f64));
                                }
                            }
                        }
                    }
                }
                let metrics = host_get(ctx, "__elemMetrics");
                let overflow = matches!(field, "sw" | "sh");
                let metrics = ctx.invoke(
                    metrics,
                    Value::Undefined,
                    &[id.clone(), Value::Bool(overflow)],
                )?;
                let value = if metrics.as_obj().is_some() {
                    ctx.member_get(&metrics, field)?
                } else if field == "op" {
                    Value::Num(-1.)
                } else {
                    Value::Num(0.)
                };
                if field == "op" {
                    if value.as_num_opt().unwrap_or(-1.) < 0. {
                        return Ok(Value::Null);
                    }
                    let wrap = host_get(ctx, "__nodeFor");
                    return ctx.invoke(wrap, Value::Undefined, &[value]);
                }
                if matches!(field, "ot" | "ol") {
                    return environment::scroll::sticky(ctx, &this, field == "ot", value);
                }
                if value.as_num_opt() == Some(0.)
                    && matches!(field, "ow" | "oh" | "sw" | "sh")
                    && (!matches!(field, "sw" | "sh")
                        || node_id(ctx, &id)
                            .is_some_and(|n| environment::scroll::viewport_owner(ctx, n)))
                {
                    for key in ["__documentElementId", "__bodyId"] {
                        let root = host_get(ctx, key);
                        if ctx.invoke(root, Value::Undefined, &[])?.as_num_opt() == id.as_num_opt()
                        {
                            let size = ctx.member_get(
                                &global,
                                if field.ends_with('w') {
                                    "innerWidth"
                                } else {
                                    "innerHeight"
                                },
                            )?;
                            if size.as_num_opt().unwrap_or_default() > 0. {
                                return Ok(size);
                            }
                            break;
                        }
                    }
                }
                Ok(value)
            }),
        );
        ctx.define_accessor_value(proto, name, Some(get), None, true);
    }
    Ok(())
}

pub(super) fn hidden(ctx: &mut Ctx, obj: &Value, key: &str, value: Value) -> Result<(), Value> {
    let define = ctx
        .realm_value_for_host(&ctx.global_this(), "browser.defineProperty")
        .expect("wrapper intrinsics");
    // Workers also define hidden slots, without installing the DOM. Cache
    // on first use in each realm. A null prototype prevents user getters
    // during descriptor conversion, which completes before any proxy trap.
    let global = ctx.global_this();
    let desc = match ctx.realm_value_for_host(&global, "browser.hiddenDescriptor") {
        Some(desc) => desc,
        None => {
            let desc = ctx.new_object_with_proto(&Value::Null);
            ctx.member_set(&desc, "writable", Value::Bool(true))?;
            ctx.member_set(&desc, "configurable", Value::Bool(true))?;
            ctx.set_realm_value_for_host(&global, "browser.hiddenDescriptor", desc.clone());
            desc
        }
    };
    ctx.member_set(&desc, "value", value)?;
    let result = ctx.invoke(
        define,
        Value::Undefined,
        &[obj.clone(), Value::str(key), desc.clone()],
    );
    // Never keep the last wrapper or callback alive through the realm.
    ctx.member_set(&desc, "value", Value::Undefined)?;
    result.map(|_| ())
}

/// DOMString reflection for the common HTML container interfaces. Legacy
/// body color attributes convert null to an empty string.
fn install_string_reflections(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    for (ctor, names) in [
        (
            "HTMLBodyElement",
            &["text", "link", "vLink", "aLink", "bgColor", "background"][..],
        ),
        ("HTMLHtmlElement", &["version"]),
        ("HTMLFrameSetElement", &["cols", "rows"]),
        ("HTMLHeadingElement", &["align"]),
        ("HTMLParagraphElement", &["align"]),
        ("HTMLDivElement", &["align"]),
    ] {
        let class = ctx.member_get(global, ctor)?;
        let proto = ctx.member_get(&class, "prototype")?;
        for &name in names {
            let attr = name.to_ascii_lowercase();
            let key = attr.clone();
            let nullable = ctor == "HTMLBodyElement" && name != "background";
            let get = ctx.new_native_fn(
                &format!("get {name}"),
                0,
                Rc::new(move |ctx, obj, _| {
                    let number = ctx.member_get(&obj, "__node")?;
                    let id = node_id(ctx, &number)
                        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                    let state = host_state(ctx);
                    let doc = state.doc.borrow();
                    let dom::NodeData::Element(el) = &doc.get(id).data else {
                        return Err(ctx.make_error("TypeError", "Illegal invocation"));
                    };
                    Ok(el
                        .attrs
                        .get(&key)
                        .map_or_else(|| Value::str(""), |v| js_str(ctx, v)))
                }),
            );
            let set = ctx.new_native_fn(
                &format!("set {name}"),
                1,
                Rc::new(move |ctx, obj, args| {
                    let number = ctx.member_get(&obj, "__node")?;
                    let id = node_id(ctx, &number)
                        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                    let arg = args.first().unwrap_or(&Value::Undefined);
                    let value = if nullable && matches!(arg, Value::Null) {
                        String::new()
                    } else {
                        decode_lumen_string(&ctx.coerce_string(arg)?)
                    };
                    style_query::set_dom_attribute(&host_state(ctx), id, attr.clone(), value);
                    Ok(Value::Undefined)
                }),
            );
            ctx.define_accessor_value(&proto, name, Some(get), Some(set), true);
        }
    }
    Ok(())
}
