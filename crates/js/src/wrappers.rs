//! Native wrapper allocation and DOM interface selection.
use super::*;

const HTML_INTERFACES: &[&str] = &[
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
    "HTMLVideoElement",
    "HTMLAudioElement",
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
    "HTMLFontElement",
    "HTMLDirectoryElement",
    "HTMLMarqueeElement",
];

fn html_interface(tag: &str) -> &'static str {
    match tag {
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
        "label" => "HTMLLabelElement",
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

    // The bootstrap supplies realm-local functions, including non-enumerable
    // partial-update methods. Keep them visible to the JS garbage collector.
    fn methods(&self, ctx: &mut Ctx, interface: &str, source: &Value) -> Result<(), Value> {
        let ctor = ctx.member_get(&self.global, interface)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        let object = ctx.member_get(&self.global, "Object")?;
        let own = ctx.member_get(&object, "getOwnPropertyNames")?;
        let names = ctx.invoke(own, Value::Undefined, std::slice::from_ref(source))?;
        let count = ctx
            .member_get(&names, "length")?
            .as_num_opt()
            .unwrap_or_default() as usize;
        for i in 0..count {
            let key = ctx.member_get(&names, &i.to_string())?;
            let name = key.to_rust_string_lossy(ctx);
            let method = ctx.member_get(source, &name)?;
            self.property(ctx, &proto, key, method, &self.builtin)?;
        }
        Ok(())
    }

    pub(super) fn constants(
        &self,
        ctx: &mut Ctx,
        name: &str,
        constants: &[(&str, u8)],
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
        // Some base interfaces already carry methods installed by browser_env.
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
    let global = ctx.global_this();
    let ctor = ctx.member_get(&global, name)?;
    if ctor.is_callable() {
        let proto = ctx.member_get(&ctor, "prototype")?;
        if proto.as_obj().is_some() {
            if let Some(set) = ctx.realm_value_for_host(&global, "browser.setPrototype") {
                ctx.invoke(set, Value::Undefined, &[wrapper.clone(), proto])?;
            }
        }
    }
    Ok(())
}

// These getters only retain primitive data. Holding a JS object inside a
// native closure would hide an edge from Lumen's wrapper garbage collector.
fn getter(ctx: &Ctx, obj: &Value, key: &str, value: Value) {
    let get = ctx.new_native_fn(
        &format!("get {key}"),
        0,
        Rc::new(move |_, _, _| Ok(value.clone())),
    );
    ctx.define_accessor_value(obj, key, Some(get), None, true);
}

fn node_fields(ctx: &mut Ctx, obj: &Value, id: dom::NodeId, meta: &Value) -> Result<(), Value> {
    use dom::NodeData::*;
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let data = &doc.get(id).data;
    let kind = node_type(data);
    navigation::install(ctx, obj, id);
    if kind != 1 {
        node_properties::install(ctx, obj, false);
    }
    getter(ctx, obj, "nodeType", Value::Num(kind.into()));
    let mut ns = Value::Null;
    let mut prefix = Value::Null;
    let mut local = Value::Null;
    let mut tag = Value::str("");
    let name = match data {
        Element(e) => {
            let tag_name = e.tag.to_ascii_lowercase();
            local = js_str(ctx, &tag_name);
            ns = js_str(
                ctx,
                e.namespace
                    .as_deref()
                    .unwrap_or("http://www.w3.org/1999/xhtml"),
            );
            tag = js_str(ctx, &tag_name.to_uppercase());
            tag.clone()
        }
        Text(_) => Value::str("#text"),
        Comment(_) => Value::str("#comment"),
        Document => Value::str("#document"),
        DocumentFragment => Value::str("#document-fragment"),
        Cdata(_) => Value::str("#cdata-section"),
        ProcessingInstruction(p) => {
            let target = js_str(ctx, &p.target);
            getter(ctx, obj, "target", target.clone());
            target
        }
        DocumentType(d) => {
            for (key, value) in [
                ("name", &d.name),
                ("publicId", &d.public_id),
                ("systemId", &d.system_id),
            ] {
                let value = js_str(ctx, value);
                getter(ctx, obj, key, value);
            }
            js_str(ctx, &d.name)
        }
    };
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
        tag = string("qualifiedName")?;
        if matches!(ctx.member_get(meta, "isHTML")?, Value::Bool(true)) {
            let upper = tag.to_rust_string_lossy(ctx).to_ascii_uppercase();
            tag = js_str(ctx, &upper);
        }
        tag.clone()
    } else {
        name
    };
    if is_svg(&ns) {
        // SMIL, geometry and hit testing use a normalized, unprefixed name.
        let normalized = local.to_rust_string_lossy(ctx).to_ascii_lowercase();
        let global = ctx.global_this();
        if let Some(define) = ctx.realm_value_for_host(&global, "browser.defineProperty") {
            let desc = ctx.new_object_with_proto(&Value::Null);
            ctx.member_set(&desc, "value", Value::str(normalized))?;
            ctx.member_set(&desc, "writable", Value::Bool(true))?;
            ctx.member_set(&desc, "configurable", Value::Bool(true))?;
            ctx.invoke(
                define,
                Value::Undefined,
                &[obj.clone(), Value::str("__localName"), desc],
            )?;
        }
    }
    for (key, value) in [
        ("tagName", tag),
        ("nodeName", name),
        ("namespaceURI", ns),
        ("localName", local),
        ("prefix", prefix),
    ] {
        getter(ctx, obj, key, value);
    }
    Ok(())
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
    if let Some(target) = args.get(2) {
        // Deferred HTMLCollection proxies initialize their plain backing object.
        node_fields(ctx, target, id, meta)?;
        return Ok(Value::Undefined);
    }
    let state = host_state(ctx);
    if let Some(cached) = state
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(|w| w.upgrade())
    {
        return Ok(cached);
    }
    let obj = Value::Obj(ctx.new_object());
    node_fields(ctx, &obj, id, meta)?;
    let global = ctx.global_this();
    let token = ctx
        .realm_value_for_host(&global, "browser.nodeToken")
        .expect("node realm token");
    // The cache is weak. Keep a traced cycle until Lumen checks the whole
    // DOM tree as a GC group, otherwise refcounting drops a sibling's expando
    // or custom-element state as soon as its last script variable disappears.
    anchor(ctx, &obj)?;
    hidden(ctx, &obj, "__node", number.clone())?;
    hidden(ctx, &obj, "__nodeRealmToken", token)?;
    // Publish before enrichment, which can re-enter the DOM for this node.
    // During early bootstrap only the canonicalization hook is available.
    let enrich = ctx.member_get(&global, "__enrichElement")?;
    if enrich.is_callable() {
        if let Some(weak) = lumen::embed::WeakObject::new(&obj) {
            state.node_wrappers.borrow_mut().insert(id, weak);
        }
        // Attribute-free SVG nodes need no inline handlers or HTML-specific
        // initialization. All their IDL properties now live on prototypes.
        let bare_svg = matches!(&state.doc.borrow().get(id).data, dom::NodeData::Element(el) if el.attrs.is_empty())
            && is_svg(&ctx.member_get(&obj, "namespaceURI")?);
        let character_or_fragment = matches!(
            state.doc.borrow().get(id).data,
            dom::NodeData::Text(_)
                | dom::NodeData::Comment(_)
                | dom::NodeData::Cdata(_)
                | dom::NodeData::ProcessingInstruction(_)
                | dom::NodeData::DocumentFragment
        );
        // These HTML interfaces have only prototype-backed properties.
        // Inline handlers and popovers still need per-instance setup.
        let simple_html = matches!(&state.doc.borrow().get(id).data,dom::NodeData::Element(el)
            if matches!(el.tag.as_str(),"html"|"head"|"title"|"body"|"frameset"|"div"|"span"|"p"|"h1"|"h2"|"h3"|"h4"|"h5"|"h6")
            && !el.attrs.keys().any(|key|key=="popover" || key.starts_with("on")))
            && matches!(ctx.member_get(&obj,"namespaceURI")?,Value::Str(ns) if &*ns=="http://www.w3.org/1999/xhtml");
        if bare_svg || character_or_fragment || simple_html {
            apply_prototype(ctx, &obj, id)?;
            let registry = ctx.new_object_with_proto(&Value::Null);
            hidden(ctx, &obj, "__listeners", registry)?;
            hidden(ctx, &obj, "__enriched", Value::Bool(true))?;
        } else {
            ctx.invoke(enrich, Value::Undefined, std::slice::from_ref(&obj))?;
        }
        return Ok(obj);
    }
    let canon = ctx.member_get(&global, "__canonNode")?;
    if canon.is_callable() {
        ctx.invoke(canon, Value::Undefined, &[obj])
    } else {
        Ok(obj)
    }
}

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    let object = ctx.member_get(global, "Object")?;
    let define = ctx.member_get(&object, "defineProperty")?;
    ctx.set_realm_value_for_host(global, "browser.defineProperty", define);
    let symbol = ctx.member_get(global, "Symbol")?;
    let anchor = ctx.invoke(symbol, Value::Undefined, &[])?;
    ctx.set_realm_value_for_host(global, "browser.wrapperAnchor", anchor);
    creation::install(ctx, global)?;
    let wrap = ctx.new_native_fn("__makeNode", 2, Rc::new(wrap));
    ctx.member_set(global, "__makeNode", wrap)?;
    let apply = ctx.new_native_fn(
        "__applyNodePrototype",
        2,
        Rc::new(|ctx, _, args| {
            if let [obj, number, ..] = args {
                if let Some(id) = node_id(ctx, number) {
                    apply_prototype(ctx, obj, id)?;
                }
            }
            Ok(Value::Undefined)
        }),
    );
    ctx.member_set(global, "__applyNodePrototype", apply)?;
    let install = ctx.new_native_fn(
        "__installHtmlInterfaces",
        1,
        Rc::new(|ctx, _, args| {
            let interfaces = Interfaces::new(ctx)?;
            for name in HTML_INTERFACES {
                interfaces.install(ctx, name, Some("HTMLElement"), false)?;
            }
            let element = ctx.member_get(&interfaces.global, "Element")?;
            let proto = ctx.member_get(&element, "prototype")?;
            aria::install(ctx, &proto);
            for (group, targets) in [
                ("__nodeMethods", &["Node"][..]),
                ("__characterMethods", &["CharacterData"]),
                ("__textMethods", &["Text"]),
                ("__parentMethods", &["Element", "DocumentFragment"]),
                (
                    "__childMethods",
                    &["Element", "CharacterData", "DocumentType"],
                ),
                ("__elementMethods", &["Element"]),
            ] {
                let methods = ctx.member_get(&interfaces.global, group)?;
                for target in targets {
                    interfaces.methods(ctx, target, &methods)?;
                }
            }
            let Some(tables) = args.first() else {
                return Err(ctx.make_error("TypeError", "Missing DOM methods"));
            };
            creation::install_attributes(ctx, &proto, &interfaces)?;
            install_metrics(ctx, &proto, tables)?;
            node_properties::install(ctx, &proto, true);
            install_string_reflections(ctx, &interfaces.global)?;
            let lazy = ctx.member_get(tables, "lazyProperties")?;
            for name in ["__styleObj", "classList", "dataset"] {
                let descriptor = ctx.member_get(&lazy, name)?;
                let get = ctx.member_get(&descriptor, "get")?;
                let set = ctx.member_get(&descriptor, "set")?;
                ctx.define_accessor_value(
                    &proto,
                    name,
                    Some(get),
                    set.is_callable().then_some(set),
                    name == "classList",
                );
            }
            for (target, key) in [
                ("Element", "elementMethods"),
                ("HTMLElement", "htmlMethods"),
                ("HTMLVideoElement", "videoMethods"),
                ("HTMLCanvasElement", "canvasMethods"),
                ("HTMLAnchorElement", "linkMethods"),
                ("HTMLAreaElement", "linkMethods"),
                ("EventTarget", "eventMethods"),
                ("Element", "partial"),
                ("DocumentFragment", "partial"),
                ("CharacterData", "partial"),
            ] {
                let source = ctx.member_get(tables, key)?;
                interfaces.methods(ctx, target, &source)?;
            }
            // Build global reflection descriptors once. Only the HTMLOrSVGElement
            // mixin belongs on the common Element prototype.
            let html = ctx.member_get(&interfaces.global, "HTMLElement")?;
            let html_proto = ctx.member_get(&html, "prototype")?;
            let reflect = ctx.member_get(tables, "reflect")?;
            let globals = ctx.member_get(tables, "globals")?;
            for key in [
                "nonce",
                "autofocus",
                "tabIndex",
                "title",
                "lang",
                "accessKey",
                "translate",
                "slot",
                "dir",
                "autocapitalize",
                "enterKeyHint",
                "inputMode",
            ] {
                let target = match key {
                    "nonce" | "autofocus" | "tabIndex" => &proto,
                    _ => &html_proto,
                };
                let spec = ctx.member_get(&globals, key)?;
                ctx.invoke(
                    reflect.clone(),
                    Value::Undefined,
                    &[
                        target.clone(),
                        Value::str(key),
                        spec,
                        Value::str(format!("global:{key}")),
                    ],
                )?;
            }
            let node = ctx.member_get(&interfaces.global, "Node")?;
            let proto = ctx.member_get(&node, "prototype")?;
            let names = ctx.member_get(tables, "handlers")?;
            let descriptors = ctx.member_get(tables, "descriptors")?;
            let count = ctx
                .member_get(&names, "length")?
                .as_num_opt()
                .unwrap_or_default() as usize;
            for index in 0..count {
                let key = index.to_string();
                let name = ctx.member_get(&names, &key)?.to_rust_string_lossy(ctx);
                let desc = ctx.member_get(&descriptors, &key)?;
                let get = ctx.member_get(&desc, "get")?;
                let set = ctx.member_get(&desc, "set")?;
                ctx.define_accessor_value(&proto, &name, Some(get), Some(set), true);
            }
            Ok(Value::Undefined)
        }),
    );
    ctx.member_set(global, "__installHtmlInterfaces", install)?;
    interfaces::install(ctx, global)
}

/// Install once per realm. Keep the sticky-position resolver on a traced edge.
fn install_metrics(ctx: &mut Ctx, proto: &Value, tables: &Value) -> Result<(), Value> {
    let global = ctx.global_this();
    let sticky = ctx.member_get(tables, "stickyOffset")?;
    ctx.set_realm_value_for_host(&global, "browser.stickyOffset", sticky);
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
                let id = ctx.member_get(&this, "__node")?;
                let metrics = ctx.member_get(&global, "__elemMetrics")?;
                let metrics = ctx.invoke(metrics, Value::Undefined, std::slice::from_ref(&id))?;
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
                    let wrap = ctx.member_get(&global, "__nodeFor")?;
                    return ctx.invoke(wrap, Value::Undefined, &[value]);
                }
                if matches!(field, "ot" | "ol") {
                    let sticky = ctx
                        .realm_value_for_host(&global, "browser.stickyOffset")
                        .expect("installed with metric getters");
                    return ctx.invoke(sticky, Value::Undefined, &[this, Value::str(field), value]);
                }
                if value.as_num_opt() == Some(0.)
                    && matches!(field, "cw" | "ow" | "sw" | "ch" | "oh" | "sh")
                {
                    for key in ["__documentElementId", "__bodyId"] {
                        let root = ctx.member_get(&global, key)?;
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
    let desc = ctx.new_object_with_proto(&Value::Null);
    ctx.member_set(&desc, "value", value)?;
    ctx.member_set(&desc, "writable", Value::Bool(true))?;
    ctx.member_set(&desc, "configurable", Value::Bool(true))?;
    ctx.invoke(
        define,
        Value::Undefined,
        &[obj.clone(), Value::str(key), desc],
    )?;
    Ok(())
}

fn anchor(ctx: &mut Ctx, obj: &Value) -> Result<(), Value> {
    let global = ctx.global_this();
    let key = ctx
        .realm_value_for_host(&global, "browser.wrapperAnchor")
        .expect("wrapper symbol");
    let define = ctx
        .realm_value_for_host(&global, "browser.defineProperty")
        .expect("wrapper intrinsics");
    let desc = ctx.new_object_with_proto(&Value::Null);
    ctx.member_set(&desc, "value", obj.clone())?;
    ctx.invoke(define, Value::Undefined, &[obj.clone(), key, desc])?;
    Ok(())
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
