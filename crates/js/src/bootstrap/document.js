(function () {
  function def(obj, name, value) {
    Object.defineProperty(obj, name, { value: value, enumerable: false, configurable: true, writable: true });
  }

  var document=globalThis.document, wrap=globalThis.__wrapNode;
  var __nsMeta=globalThis.__nsMeta;
  delete globalThis.__nsMeta;
  var HTML_NS = "http://www.w3.org/1999/xhtml";
  function asciiLower(s) {
    return String(s).replace(/[A-Z]/g, function (c) { return c.toLowerCase(); });
  }
  var validateAndExtract=globalThis.__validateAndExtractName;
  var invalidCharacterError=globalThis.__invalidCharacterError;
  var nodeLookupNamespaceURI=globalThis.__nodeLookupNamespaceURI;
  var nodeLookupPrefix=globalThis.__nodeLookupPrefix;
  var nodeIsDefaultNamespace=globalThis.__nodeIsDefaultNamespace;
  function notFoundError(msg) {
    throw new globalThis.DOMException(msg || "The object can not be found here.", "NotFoundError");
  }
  // Allocate namespace bookkeeping and the live Attr map on first use.
  // Only the receiver owns mutable state. Prototype methods can be borrowed.
  var attributeStates = new WeakMap();
  function attributeState(el) {
    var saved = attributeStates.get(el);
    if (saved) { return saved; }
    var id = el && el.__node;
    if (typeof id !== "number" || __nodeType(id) !== 1) { throw new TypeError("Illegal invocation"); }
    // Per-element attribute namespace metadata: keyed by the qualified-name storage key, holds
    // { namespaceURI, prefix, localName } so getAttributeNS / Attr.localName reflect correctly.
    function elIsHtml() {
      var m = __nsMeta[id];
      if (m) { return m.isHTML; }
      if (__nodeType(id) !== 1) { return false; }
      // Parsed elements have no metadata: HTML-namespace (stored as null) lowercases attribute
      // names; SVG/MathML foreign content is case-sensitive.
      var ns = __namespaceUri(id);
      return ns == null || ns === HTML_NS;
    }
    // The arena keys attributes by one string, while DOM permits attributes in different namespaces
    // to share a qualified name. Namespace metadata therefore also records the public qualified name;
    // colliding entries receive a private storage key that never leaks through the DOM API.
    var __attrNs = Object.create(null);
    var __attrStorageSerial = 0;
    function attrQualifiedName(key) {
      var meta = __attrNs[key];
      return meta && meta.qualifiedName != null ? meta.qualifiedName : key;
    }
    function lowercaseNamedPropertiesOnly() {
      var owner = el.ownerDocument || document;
      return elIsHtml() && !el.__nonHtmlDocument && (!owner || owner === document || owner.contentType === "text/html");
    }
    function attrKeyByQualifiedName(name) {
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        if (attrQualifiedName(names[i]) === name) { return names[i]; }
      }
      return null;
    }
    function newAttrStorageKey(qualifiedName) {
      if (__getAttr(id, qualifiedName) == null) { return qualifiedName; }
      var key;
      do { key = qualifiedName + "\uE000" + (++__attrStorageSerial); } while (__getAttr(id, key) != null);
      return key;
    }


    // A LIVE NamedNodeMap: React (and others) do `for (var a = el.attributes; a.length;)
    // el.removeAttributeNode(a[0])`, capturing the map once and relying on removals shrinking it —
    // so length/index must re-query the node each access (a static snapshot would infinite-loop).
    // A *bound* Attr node, keyed by its qualified-name storage key. `ownerElement` is live (becomes
    // null once the attribute is removed), and value get/set reads/writes the live arena attribute.
    // Cached per storage key so `el.attributes[0] === el.getAttributeNode(name)` (object identity).
    var __attrNodeCache = Object.create(null);
    var makeAttr = function (attrName) {
      if (__attrNodeCache[attrName]) { return __attrNodeCache[attrName]; }
      var meta = __attrNs[attrName];
      var publicName = attrQualifiedName(attrName);
      var attr = { nodeName: publicName, name: publicName, nodeType: 2,
               namespaceURI: meta ? meta.namespaceURI : null,
               prefix: meta ? meta.prefix : null,
               localName: meta ? meta.localName : publicName,
               specified: true };
      def(attr, "__attrKey", attrName);
      Object.defineProperty(attr, "isConnected", { get: function () { return false; }, enumerable: true, configurable: true });
      Object.defineProperty(attr, "baseURI", { get: function () { return document.baseURI; }, enumerable: true, configurable: true });
      Object.defineProperty(attr, "ownerElement", {
        get: function () { return __getAttr(id, attrName) == null ? null : el; },
        enumerable: true, configurable: true
      });
      var setVal = function (v) { __setAttr(id, attrName, v == null ? "" : String(v)); };
      var getVal = function () { var v = __getAttr(id, attrName); return v == null ? "" : v; };
      Object.defineProperty(attr, "value", { get: getVal, set: setVal, enumerable: true, configurable: true });
      Object.defineProperty(attr, "nodeValue", { get: getVal, set: setVal, enumerable: true, configurable: true });
      Object.defineProperty(attr, "textContent", { get: getVal, set: setVal, enumerable: true, configurable: true });
      def(attr, "lookupNamespaceURI", function (prefix) { return nodeLookupNamespaceURI(id, prefix); });
      def(attr, "lookupPrefix", function (ns) { return nodeLookupPrefix(id, ns); });
      def(attr, "isDefaultNamespace", function (ns) { return nodeIsDefaultNamespace(id, ns); });
      def(attr, "isSameNode", function (other) { return this === other; });
      def(attr, "isEqualNode", function (other) {
        if (this === other) { return true; }
        return typeof globalThis.__nodesEqual === "function"
          ? globalThis.__nodesEqual(this, other)
          : false;
      });
      def(attr, "normalize", function () {});
      try { if (globalThis.Attr && globalThis.Attr.prototype) { Object.setPrototypeOf(attr, globalThis.Attr.prototype); } } catch (e) {}
      __attrNodeCache[attrName] = attr;
      return attr;
    };
    // If a cached Attr node exists for `key`, snapshot its current value into a standalone closure
    // and null its ownerElement. Call BEFORE removing the arena attribute so the detached node keeps
    // the value it had while connected (per spec, an Attr retains its value after removal).
    function __detachCachedAttr(key) {
      var a = __attrNodeCache[key];
      if (!a) { return; }
      var stored = __getAttr(id, key); if (stored == null) { stored = ""; }
      try {
        var dget = function () { return stored; };
        var dset = function (v) { stored = v == null ? "" : String(v); };
        Object.defineProperty(a, "value", { get: dget, set: dset, configurable: true, enumerable: true });
        Object.defineProperty(a, "nodeValue", { get: dget, set: dset, configurable: true, enumerable: true });
        Object.defineProperty(a, "textContent", { get: dget, set: dset, configurable: true, enumerable: true });
        Object.defineProperty(a, "ownerElement", { value: null, configurable: true, enumerable: true, writable: true });
      } catch (e) {}
    }
    // Find the storage key of an attribute by (namespace, localName); null if absent.
    function attrKeyByNs(want, ln) {
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        var k = names[i], meta = __attrNs[k];
        var kNs = meta ? meta.namespaceURI : null;
        var kLocal = meta ? meta.localName : k;
        if (kNs === want && kLocal === ln) { return k; }
      }
      return null;
    }
    var attrMap = new Proxy({}, {
      get: function (t, prop) {
        if (prop === "length") { return __attrNames(id).length; }
        if (prop === "item") { return function (i) { var n = __attrNames(id)[i >>> 0]; return n == null ? null : makeAttr(n); }; }
        if (prop === "getNamedItem") { return function (nm) { return el.getAttributeNode(nm); }; }
        if (prop === "getNamedItemNS") { return function (ns, ln) { return el.getAttributeNodeNS(ns, ln); }; }
        if (prop === "setNamedItem" || prop === "setNamedItemNS") { return function (attr) { return el.setAttributeNode(attr); }; }
        if (prop === "removeNamedItem") { return function (nm) {
          var a = el.getAttributeNode(nm);
          if (a == null) { notFoundError("No attribute named '" + nm + "'."); }
          return el.removeAttributeNode(a);
        }; }
        if (prop === "removeNamedItemNS") { return function (ns, ln) {
          var a = el.getAttributeNodeNS(ns, ln);
          if (a == null) { notFoundError("No such attribute."); }
          return el.removeAttributeNode(a);
        }; }
        if (prop === Symbol.iterator) { return function () { return __attrNames(id).map(makeAttr)[Symbol.iterator](); }; }
        if (typeof prop === "string" && /^\d+$/.test(prop)) { var n = __attrNames(id)[+prop]; return n == null ? undefined : makeAttr(n); }
        // Named property access: getNamedItem(prop).
        if (typeof prop === "string") { var namedKey = attrKeyByQualifiedName(prop); if (namedKey != null) { return makeAttr(namedKey); } }
        return t[prop];
      },
      has: function (t, prop) {
        if (prop === "length" || prop === "item" || prop === "getNamedItem" || prop === "getNamedItemNS" ||
            prop === "setNamedItem" || prop === "setNamedItemNS" || prop === "removeNamedItem" || prop === "removeNamedItemNS") { return true; }
        if (typeof prop === "string" && /^\d+$/.test(prop)) { return +prop < __attrNames(id).length; }
        return prop in t;
      },
      // Own-property enumeration: getOwnPropertyNames(attrs) === [indices..., qualifiedNames...].
      // Indices are enumerable; the named (qualified-name) keys are non-enumerable own properties.
      ownKeys: function () {
        var names = __attrNames(id), keys = [];
        for (var i = 0; i < names.length; i++) { keys.push(String(i)); }
        var seen = Object.create(null);
        for (var j = 0; j < names.length; j++) {
          var publicName = attrQualifiedName(names[j]);
          if (lowercaseNamedPropertiesOnly() && asciiLower(publicName) !== publicName) { continue; }
          if (!seen[publicName]) { seen[publicName] = 1; keys.push(publicName); }
        }
        return keys;
      },
      getOwnPropertyDescriptor: function (t, prop) {
        if (typeof prop === "string" && /^\d+$/.test(prop)) {
          var nm = __attrNames(id)[+prop];
          if (nm != null) { return { value: makeAttr(nm), writable: false, enumerable: true, configurable: true }; }
          return undefined;
        }
        if (prop === "length") { return { value: __attrNames(id).length, writable: false, enumerable: false, configurable: true }; }
        if (typeof prop === "string") {
          var namedKey = attrKeyByQualifiedName(prop);
          if (namedKey == null || (lowercaseNamedPropertiesOnly() && asciiLower(prop) !== prop)) { return Object.getOwnPropertyDescriptor(t, prop); }
          // A named (qualified-name) own property: non-enumerable, holds the Attr.
          return { value: makeAttr(namedKey), writable: false, enumerable: false, configurable: true };
        }
        return Object.getOwnPropertyDescriptor(t, prop);
      }
    });
    // setAttributeNode(attr): set/replace the attribute named by attr; per spec, throw
    // InUseAttributeError if attr is already owned by a *different* element. Returns the previously
    // set Attr (or null). For a same-name replacement, returns the old attr value.
    function setAttrNodeImpl(attr) {
      if (!attr || attr.nodeType !== 2) { throw new TypeError("parameter is not an Attr."); }
      var owner = attr.ownerElement;
      if (owner != null && owner !== el) {
        throw new globalThis.DOMException("The attribute is in use by another element.", "InUseAttributeError");
      }
      var ns = attr.namespaceURI || null;
      var ln = attr.localName != null ? String(attr.localName) : String(attr.name);
      var publicName = String(attr.name);
      // Existing attribute with the same namespace + localName?
      var oldKey = attrKeyByNs(ns, ln);
      var oldAttr = null;
      var key;
      if (oldKey != null) {
        oldAttr = makeAttr(oldKey);
        __detachCachedAttr(oldKey);
        delete __attrNodeCache[oldKey];
        key = oldKey;
      } else {
        key = newAttrStorageKey(publicName);
      }
      var newVal = attr.value == null ? "" : String(attr.value);
      __setAttr(id, key, newVal);
      __attrNs[key] = { namespaceURI: ns, prefix: attr.prefix || null, localName: ln, qualifiedName: publicName };
      // Adopt the SAME Attr object: re-bind its value / ownerElement getters to this element's live
      // arena attribute, and register it as the canonical cached node so getAttributeNode /
      // el.attributes[i] return the identical object (per spec the node is moved, not copied).
      try { def(attr, "__attrKey", key); } catch (e) {}
      try {
        var bget = function () { var v = __getAttr(id, key); return v == null ? "" : v; };
        var bset = function (v) { __setAttr(id, key, v == null ? "" : String(v)); };
        Object.defineProperty(attr, "value", { get: bget, set: bset, configurable: true, enumerable: true });
        Object.defineProperty(attr, "nodeValue", { get: bget, set: bset, configurable: true, enumerable: true });
        Object.defineProperty(attr, "textContent", { get: bget, set: bset, configurable: true, enumerable: true });
        Object.defineProperty(attr, "ownerElement", { get: function () { return __getAttr(id, key) == null ? null : el; }, configurable: true, enumerable: true });
      } catch (e) {}
      __attrNodeCache[key] = attr;
      return oldAttr;
    }

    saved = { elIsHtml, attrQualifiedName, attrKeyByQualifiedName, newAttrStorageKey, __attrNs, __attrNodeCache, makeAttr, __detachCachedAttr, attrKeyByNs, setAttrNodeImpl, attrMap };
    attributeStates.set(el, saved);
    return saved;
  }
  def(globalThis, "__attributeMap", function () {
    var map = attributeState(this).attrMap;
    if (globalThis.NamedNodeMap) { Object.setPrototypeOf(map, globalThis.NamedNodeMap.prototype); }
    return map;
  });

  def(globalThis, "__elementMethods", {
    setAttributeNodeNS: function (attr) { return attributeState(this).setAttrNodeImpl(attr); },
    setAttributeNode: function (attr) { return attributeState(this).setAttrNodeImpl(attr); },
    toggleAttribute: function (name, force) {
      var el = this, id = el.__node;
      var { elIsHtml, attrKeyByQualifiedName, __attrNs, __attrNodeCache, __detachCachedAttr } = attributeState(el);
      var qn = String(name);
      // "validate" only rejects names that don't match the (lenient) Name production: the empty
      // string and any name containing whitespace or '>' (matching setAttribute's behaviour).
      if (qn.length === 0) { invalidCharacterError(); }
      for (var vi = 0; vi < qn.length; vi++) {
        var vc = qn.charCodeAt(vi);
        if (vc === 0x3E || vc === 0x20 || vc === 0x09 || vc === 0x0A || vc === 0x0C || vc === 0x0D) { invalidCharacterError(); }
      }
      if (elIsHtml()) { qn = asciiLower(qn); }
      var key = attrKeyByQualifiedName(qn);
      var present = key != null;
      if (!present) {
        if (force === undefined || force === true) { __setAttr(id, qn, ""); return true; }
        return false;
      }
      if (force === undefined || force === false) {
        __detachCachedAttr(key); __removeAttr(id, key); delete __attrNs[key]; delete __attrNodeCache[key]; return false;
      }
      return true;
    },
    getAttributeNodeNS: function (ns, localName) {
      var el = this, id = el.__node;
      var { makeAttr, attrKeyByNs } = attributeState(el);
      var want = (ns === undefined || ns === null || ns === "") ? null : String(ns);
      var key = attrKeyByNs(want, String(localName));
      return key == null ? null : makeAttr(key);
    },
    getAttributeNode: function (name) {
      var el = this, id = el.__node;
      var { elIsHtml, attrKeyByQualifiedName, makeAttr } = attributeState(el);
      var nm = String(name);
      if (elIsHtml()) { nm = asciiLower(nm); }
      var key = attrKeyByQualifiedName(nm);
      return key == null ? null : makeAttr(key);
    },
    removeAttributeNode: function (attr) {
      var el = this, id = el.__node;
      var { __attrNs, __attrNodeCache } = attributeState(el);
      // Spec: if attr's element isn't this element, throw NotFoundError. Then remove it and detach
      // the SAME Attr object (it keeps its last value/name; ownerElement becomes null).
      if (!attr || attr.nodeType !== 2) { throw new TypeError("parameter is not an Attr."); }
      var key = (attr.__attrKey != null) ? attr.__attrKey : String(attr.name);
      if (__getAttr(id, key) == null) { notFoundError("The attribute is not part of this element."); }
      var finalVal = __getAttr(id, key);
      __removeAttr(id, key); delete __attrNs[key]; delete __attrNodeCache[key];
      // Re-bind the node's value/ownerElement to a standalone (detached) state.
      try {
        var stored = finalVal == null ? "" : String(finalVal);
        var dget = function () { return stored; };
        var dset = function (v) { stored = v == null ? "" : String(v); };
        Object.defineProperty(attr, "value", { get: dget, set: dset, configurable: true, enumerable: true });
        Object.defineProperty(attr, "nodeValue", { get: dget, set: dset, configurable: true, enumerable: true });
        Object.defineProperty(attr, "textContent", { get: dget, set: dset, configurable: true, enumerable: true });
        Object.defineProperty(attr, "ownerElement", { value: null, configurable: true, enumerable: true, writable: true });
      } catch (e) {}
      return attr;
    },
    removeAttributeNS: function (ns, localName) {
      var el = this, id = el.__node;
      var { __attrNs, __attrNodeCache, __detachCachedAttr } = attributeState(el);
      var want = (ns === undefined || ns === null || ns === "") ? null : String(ns);
      var ln = String(localName);
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        var k = names[i];
        var meta = __attrNs[k];
        var kNs = meta ? meta.namespaceURI : null;
        var kLocal = meta ? meta.localName : k;
        if (kNs === want && kLocal === ln) { __detachCachedAttr(k); __removeAttr(id, k); delete __attrNs[k]; delete __attrNodeCache[k]; return; }
      }
    },
    hasAttributeNS: function (ns, localName) {
      var el = this, id = el.__node;
      return el.getAttributeNS(ns, localName) != null;
    },
    getAttributeNS: function (ns, localName) {
      var el = this, id = el.__node;
      var { __attrNs } = attributeState(el);
      var want = (ns === undefined || ns === null || ns === "") ? null : String(ns);
      var ln = String(localName);
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        var k = names[i];
        var meta = __attrNs[k];
        var kNs = meta ? meta.namespaceURI : null;
        var kLocal = meta ? meta.localName : k;
        if (kNs === want && kLocal === ln) { return __getAttr(id, k); }
      }
      return null;
    },
    setAttributeNS: function (ns, qualifiedName, value) {
      var el = this, id = el.__node;
      var { newAttrStorageKey, __attrNs, attrKeyByNs } = attributeState(el);
      var ex = validateAndExtract(ns, qualifiedName);
      var existing = attrKeyByNs(ex.namespace, ex.localName);
      if (existing != null) {
        __setAttr(id, existing, value == null ? "" : String(value));
        return;
      }
      var publicName = String(qualifiedName);
      var key = newAttrStorageKey(publicName);
      __setAttr(id, key, value == null ? "" : String(value));
      __attrNs[key] = { namespaceURI: ex.namespace, prefix: ex.prefix, localName: ex.localName, qualifiedName: publicName };
    },
    getAttributeNames: function () {
      var el = this, id = el.__node;
      if (!attributeStates.has(el)) { return __attrNames(id); }
      return __attrNames(id).map(attributeState(el).attrQualifiedName);
    },
    removeAttribute: function (name) {
      if (arguments.length < 1) { throw new TypeError("Missing required attribute argument"); }
      var el = this, id = el.__node;
      var { elIsHtml, attrKeyByQualifiedName, __attrNs, __attrNodeCache, __detachCachedAttr } = attributeState(el);
      var nm = String(name);
      if (elIsHtml()) { nm = asciiLower(nm); }
      var key = attrKeyByQualifiedName(nm);
      var ceOld = (typeof globalThis.__ceNoteAttrChange === "function" && key != null) ? __getAttr(id, key) : null;
      if (key != null) { __detachCachedAttr(key); __removeAttr(id, key); delete __attrNs[key]; delete __attrNodeCache[key]; }
      if ((nm === "id" || nm === "name") && globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      if (typeof globalThis.__aomNoteAttrChange === "function") { globalThis.__aomNoteAttrChange(el, nm); }
      // Only a real removal is a mutation; removing an absent attribute is a no-op (oldValue null).
      if (ceOld != null && typeof globalThis.__ceNoteAttrChange === "function") { globalThis.__ceNoteAttrChange(el, nm, ceOld, null); }
    },
  });

  __installFactories(function (el, name) {
    var state = attributeStates.get(el);
    return state ? state.attrKeyByQualifiedName(name) : null;
  });
  delete globalThis.__installFactories;
  // createAttribute / createAttributeNS return an Attr node (not arena-backed) with the correct
  // name/localName/namespaceURI/prefix/value reflection.
  function makeAttrNode(namespaceURI, prefix, localName, qualifiedName, initialValue) {
    var value = initialValue == null ? "" : String(initialValue);
    var attr = {
      nodeType: 2,
      namespaceURI: namespaceURI,
      prefix: prefix,
      localName: localName,
      name: qualifiedName,
      nodeName: qualifiedName,
      specified: true,
      ownerElement: null
    };
    Object.defineProperty(attr, "isConnected", { get: function () { return false; }, enumerable: true, configurable: true });
    Object.defineProperty(attr, "baseURI", { get: function () { return document.baseURI; }, enumerable: true, configurable: true });
    Object.defineProperty(attr, "value", {
      get: function () { return value; },
      set: function (v) { value = v == null ? "" : String(v); },
      enumerable: true, configurable: true
    });
    Object.defineProperty(attr, "nodeValue", {
      get: function () { return value; },
      set: function (v) { value = v == null ? "" : String(v); },
      enumerable: true, configurable: true
    });
    Object.defineProperty(attr, "textContent", {
      get: function () { return value; },
      set: function (v) { value = v == null ? "" : String(v); },
      enumerable: true, configurable: true
    });
    // Attr namespace lookup delegates to the owner element (null when disconnected).
    def(attr, "lookupNamespaceURI", function (prefix) {
      var oe = this.ownerElement; return oe && oe.lookupNamespaceURI ? oe.lookupNamespaceURI(prefix) : null;
    });
    def(attr, "lookupPrefix", function (ns) {
      var oe = this.ownerElement; return oe && oe.lookupPrefix ? oe.lookupPrefix(ns) : null;
    });
    def(attr, "isDefaultNamespace", function (ns) {
      var oe = this.ownerElement; return oe && oe.isDefaultNamespace ? oe.isDefaultNamespace(ns) : (ns == null || ns === "");
    });
    def(attr, "isSameNode", function (other) { return this === other; });
    def(attr, "isEqualNode", function (other) {
      if (this === other) { return true; }
      return typeof globalThis.__nodesEqual === "function"
        ? globalThis.__nodesEqual(this, other)
        : false;
    });
    def(attr, "normalize", function () {});
    try { if (globalThis.Attr && globalThis.Attr.prototype) { Object.setPrototypeOf(attr, globalThis.Attr.prototype); } } catch (e) {}
    return attr;
  }
  def(document, "createAttribute", function (localName) {
    // HTML document: validate (only the empty name is rejected here, matching browser behaviour)
    // then ASCII-lowercase. namespaceURI/prefix null.
    var name = String(localName);
    if (name.length === 0) { invalidCharacterError(); }
    var local = asciiLower(name);
    return makeAttrNode(null, null, local, local);
  });
  def(document, "createAttributeNS", function (ns, qualifiedName) {
    var ex = validateAndExtract(ns, qualifiedName);
    return makeAttrNode(ex.namespace, ex.prefix, ex.localName, String(qualifiedName));
  });
  // Expose the Attr factory + the validation helpers so the off-document (XML) document objects
  // built by document.implementation.createDocument can offer case-preserving createAttribute.
  def(globalThis, "__makeAttrNode", makeAttrNode);
})();
