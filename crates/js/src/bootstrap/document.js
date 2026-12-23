(function () {
  function def(obj, name, value) {
    Object.defineProperty(obj, name, { value: value, enumerable: false, configurable: true, writable: true });
  }

  // Web IDL collection objects. A resolver either recomputes the current nodes (live collection)
  // or closes over a snapshot (static NodeList). Proxy traps provide indexed and named properties
  // without making the platform object inherit from Array.
  var __collectionState = new WeakMap();
  function NodeList() { throw new TypeError("Illegal constructor"); }
  function HTMLCollection() { throw new TypeError("Illegal constructor"); }
  function collectionItems(value) {
    var resolver = __collectionState.get(value);
    if (!resolver) { throw new TypeError("Illegal invocation"); }
    return resolver();
  }
  function arrayIndex(prop) {
    if (typeof prop !== "string") { return -1; }
    var n = prop >>> 0;
    return n !== 4294967295 && String(n) === prop ? n : -1;
  }
  // A collection can keep arena IDs until an element is actually requested. Other
  // resolvers (including static NodeLists) already return canonical wrappers.
  function collectionItem(items, index) {
    var value = items[index];
    return typeof value === "number" ? collectionElement(value) : value;
  }
  function collectionNamedItems(items) {
    var names = Object.create(null);
    for (var i = 0; i < items.length; i++) {
      var item = items[i];
      // Name discovery needs only content attributes. Avoid initializing
      // every anonymous element during a single named lookup.
      if (typeof item === "number") {
        var nodeId = __getAttr(item, "id");
        var nodeName = __getAttr(item, "name");
        if (nodeId && !(nodeId in names)) { names[nodeId] = collectionItem(items, i); }
        if (nodeName && !(nodeName in names) && elNamespace(item) === HTML_NS) {
          names[nodeName] = collectionItem(items, i);
        }
        continue;
      }
      if (!item) { continue; }
      var id = item.id == null ? "" : String(item.id);
      if (id && !(id in names)) { names[id] = item; }
      var name = item.getAttribute && item.namespaceURI === "http://www.w3.org/1999/xhtml"
        ? item.getAttribute("name") : null;
      if (name && !(name in names)) { names[String(name)] = item; }
    }
    return names;
  }
  function makeCollection(Ctor, resolver, live) {
    var snapshot = live ? null : resolver().slice();
    var resolve = live ? resolver : function () { return snapshot; };
    // HTMLCollections all resolve against this realm's arena. Reuse their membership until a
    // DOM mutation: indexed iteration must not walk the whole subtree for every single item.
    if (live && Ctor === HTMLCollection && typeof __domVersion === "function") {
      var version = -1, items;
      resolve = function () {
        var current = __domVersion();
        if (current !== version) { items = resolver(); version = current; }
        return items;
      };
    }
    var target = Object.create(Ctor.prototype);
    var proxy = new Proxy(target, {
      get: function (obj, prop, receiver) {
        var index = arrayIndex(prop);
        if (index >= 0) { return collectionItem(resolve(), index); }
        if (Ctor === HTMLCollection && typeof prop === "string" && !(prop in obj)) {
          var named = collectionNamedItems(resolve());
          if (prop in named) { return named[prop]; }
        }
        return Reflect.get(obj, prop, receiver);
      },
      set: function (obj, prop, value, receiver) {
        if (arrayIndex(prop) >= 0) { return false; }
        if (Ctor === HTMLCollection && typeof prop === "string" && prop in collectionNamedItems(resolve())) { return false; }
        return Reflect.set(obj, prop, value, receiver);
      },
      has: function (obj, prop) {
        var index = arrayIndex(prop);
        if (index >= 0) { return index < resolve().length; }
        if (Ctor === HTMLCollection && typeof prop === "string" && prop in collectionNamedItems(resolve())) { return true; }
        return Reflect.has(obj, prop);
      },
      ownKeys: function (obj) {
        var items = resolve(), keys = [];
        for (var i = 0; i < items.length; i++) { keys.push(String(i)); }
        if (Ctor === HTMLCollection) {
          var named = collectionNamedItems(items);
          for (var name in named) { if (keys.indexOf(name) < 0) { keys.push(name); } }
        }
        var own = Reflect.ownKeys(obj);
        for (var j = 0; j < own.length; j++) { if (keys.indexOf(own[j]) < 0) { keys.push(own[j]); } }
        return keys;
      },
      getOwnPropertyDescriptor: function (obj, prop) {
        var index = arrayIndex(prop), items = resolve();
        if (index >= 0 && index < items.length) {
          return { value: collectionItem(items, index), writable: false, enumerable: true, configurable: true };
        }
        if (Ctor === HTMLCollection && typeof prop === "string") {
          var named = collectionNamedItems(items);
          if (prop in named) {
            return { value: named[prop], writable: false, enumerable: false, configurable: true };
          }
        }
        return Reflect.getOwnPropertyDescriptor(obj, prop);
      },
      defineProperty: function (obj, prop, descriptor) {
        if (arrayIndex(prop) >= 0) { return false; }
        return Reflect.defineProperty(obj, prop, descriptor);
      }
    });
    __collectionState.set(proxy, resolve);
    return proxy;
  }
  Object.defineProperty(NodeList.prototype, Symbol.toStringTag,
    { value: "NodeList", configurable: true });
  Object.defineProperty(HTMLCollection.prototype, Symbol.toStringTag,
    { value: "HTMLCollection", configurable: true });
  Object.defineProperty(NodeList.prototype, "length", {
    get: function () { return collectionItems(this).length; }, enumerable: true, configurable: true
  });
  Object.defineProperty(HTMLCollection.prototype, "length", {
    get: function () { return collectionItems(this).length; }, enumerable: true, configurable: true
  });
  def(NodeList.prototype, "item", function (index) {
    var item = collectionItem(collectionItems(this), Number(index) >>> 0);
    return item === undefined ? null : item;
  });
  def(HTMLCollection.prototype, "item", NodeList.prototype.item);
  def(HTMLCollection.prototype, "namedItem", function (name) {
    var key = String(name);
    if (!key) { return null; }
    var item = collectionNamedItems(collectionItems(this))[key];
    return item === undefined ? null : item;
  });
  def(NodeList.prototype, "forEach", function (callback, thisArg) {
    var items = collectionItems(this);
    for (var i = 0; i < items.length; i++) { callback.call(thisArg, items[i], i, this); }
  });
  function collectionIterator(kind) {
    return function () {
      var collection = this, index = 0;
      var iterator = { next: function () {
        var items = collectionItems(collection);
        if (index >= items.length) { return { value: undefined, done: true }; }
        var value = kind === "keys" ? index : (kind === "entries" ? [index, collectionItem(items, index)] : collectionItem(items, index));
        index++;
        return { value: value, done: false };
      } };
      iterator[Symbol.iterator] = function () { return this; };
      return iterator;
    };
  }
  def(NodeList.prototype, "entries", collectionIterator("entries"));
  def(NodeList.prototype, "keys", collectionIterator("keys"));
  def(NodeList.prototype, "values", collectionIterator("values"));
  def(NodeList.prototype, Symbol.iterator, NodeList.prototype.values);
  def(HTMLCollection.prototype, Symbol.iterator, collectionIterator("values"));
  def(globalThis, "NodeList", NodeList);
  def(globalThis, "HTMLCollection", HTMLCollection);
  def(globalThis, "__makeNodeList", function (resolver, live) {
    return makeCollection(NodeList, resolver, !!live);
  });
  def(globalThis, "__makeHTMLCollection", function (resolver) {
    return makeCollection(HTMLCollection, resolver, true);
  });

  // window / self aliases (globalThis already exists).
  globalThis.window = globalThis;
  globalThis.self = globalThis;
  // Top-level browsing context: parent/top/frames are self-referential, there's no opener, and
  // zero child frames. Real code (testharness.js, framebusters, analytics) walks `window.parent` /
  // `window.top` and crashes if they're undefined.
  globalThis.parent = globalThis;
  globalThis.top = globalThis;
  globalThis.frames = globalThis;
  globalThis.opener = null;
  try { globalThis.length = 0; } catch (e) {}
  // Minimal location stub (overwritten by the browser-env bootstrap).
  globalThis.location = { href: "" };

  var NODE = "__node";
  // Numeric node ids are local to one browsing-context realm. A unique object tags wrappers so
  // mutation methods can distinguish a foreign wrapper from a local node with the same id.
  var __nodeRealmToken = {};
  def(globalThis, "__nodeRealmToken", __nodeRealmToken);

  // --- DOM namespace / case metadata ----------------------------------------------------------
  // The Rust arena stores only a lowercased `tag` string per element, which loses the namespace,
  // the prefix, and the original case that `createElementNS` must remember. We keep that extra
  // metadata in a JS-side map keyed by the node id (mirroring how other per-node JS state is kept).
  // Elements parsed from HTML source (no entry here) default to the HTML namespace, a lowercased
  // localName, an uppercase tagName, and a null prefix.
  var HTML_NS = "http://www.w3.org/1999/xhtml";
  var XML_NS = "http://www.w3.org/XML/1998/namespace";
  var XMLNS_NS = "http://www.w3.org/2000/xmlns/";
  var __nsMeta = {}; // id -> { namespaceURI, prefix, localName, qualifiedName, isHTML }

  function asciiLower(s) {
    return String(s).replace(/[A-Z]/g, function (c) { return c.toLowerCase(); });
  }
  function asciiUpper(s) {
    return String(s).replace(/[a-z]/g, function (c) { return c.toUpperCase(); });
  }

  // XML `Name` / `QName` validation. Matches the behaviour browsers (and the WPT suite) actually
  // implement, which is more lenient than the strict XML grammar: a NameStartChar is an ASCII
  // letter / underscore or any non-ASCII codepoint (>= U+0080); a NameChar additionally allows
  // digits, '-' and '.', and in fact any character that is not whitespace or '>' (so '<', '}', and
  // lone surrogates are accepted mid-name). The ':' separates a prefix from a local name.
  function isNameStartChar(cc) {
    return (cc >= 0x41 && cc <= 0x5A) || (cc >= 0x61 && cc <= 0x7A) || cc === 0x5F || cc >= 0x80;
  }
  function isNameChar(cc) {
    if (isNameStartChar(cc)) { return true; }
    if (cc >= 0x30 && cc <= 0x39) { return true; }      // 0-9
    if (cc === 0x2D || cc === 0x2E) { return true; }    // - .
    // Lenient: any non-whitespace, non-'>' character is accepted mid-name.
    if (cc === 0x3E) { return false; }                  // '>'
    if (cc === 0x20 || cc === 0x09 || cc === 0x0A || cc === 0x0C || cc === 0x0D) { return false; }
    return true;
  }
  // A valid "Name" (colons permitted as NameChar when allowColon): NameStartChar NameChar*.
  function isValidNameImpl(s, allowColon) {
    if (s.length === 0) { return false; }
    if (!isNameStartChar(s.charCodeAt(0))) { return false; }
    for (var i = 1; i < s.length; i++) {
      var cc = s.charCodeAt(i);
      if (cc === 0x3A) { if (!allowColon) { return false; } continue; }
      if (!isNameChar(cc)) { return false; }
    }
    return true;
  }
  function isValidName(s) { return isValidNameImpl(s, false); }
  // The "validate and extract" QName split is more lenient than the strict XML QName grammar (and
  // matches what browsers/WPT implement): once a colon is found, the prefix and the local part are
  // checked on their own. A prefix only needs to be a non-empty run of NameChars — its first
  // character need NOT be a NameStartChar (so "0:a" is accepted). A local part must start with a
  // NameStartChar OR a colon (so "f::oo" splits to the local part ":oo", which is accepted — the
  // colon there is treated as part of the local name), then NameChars (colons included).
  function isValidPrefix(p) {
    if (p.length === 0) { return false; }
    for (var i = 0; i < p.length; i++) { if (!isNameChar(p.charCodeAt(i))) { return false; } }
    return true;
  }
  function isValidLocalPart(s) {
    if (s.length === 0) { return false; }
    var c0 = s.charCodeAt(0);
    if (!(isNameStartChar(c0) || c0 === 0x3A)) { return false; }
    for (var i = 1; i < s.length; i++) { if (!isNameChar(s.charCodeAt(i))) { return false; } }
    return true;
  }

  function invalidCharacterError() {
    throw new globalThis.DOMException("The string contains invalid characters.", "InvalidCharacterError");
  }
  function namespaceError() {
    throw new globalThis.DOMException("The namespace is not valid.", "NamespaceError");
  }

  // "validate and extract" (DOM standard): given a namespace + qualifiedName, validate the QName and
  // split it into [namespace, prefix, localName], enforcing the xml/xmlns special cases.
  function validateAndExtract(ns, qualifiedName) {
    ns = (ns === undefined || ns === null || ns === "") ? null : String(ns);
    var qname = String(qualifiedName);
    var prefix = null;
    var localName = qname;
    var ci = qname.indexOf(":");
    if (ci >= 0) {
      prefix = qname.slice(0, ci);
      localName = qname.slice(ci + 1);
      // Prefix: a non-empty run of NameChars (first char need not be a NameStartChar). Local part:
      // starts with a NameStartChar or a colon, then NameChars (further colons permitted).
      if (!isValidPrefix(prefix)) { invalidCharacterError(); }
      if (!isValidLocalPart(localName)) { invalidCharacterError(); }
    } else {
      if (!isValidNameImpl(qname, false)) { invalidCharacterError(); }
    }
    if (prefix !== null && ns === null) { namespaceError(); }
    if (prefix === "xml" && ns !== XML_NS) { namespaceError(); }
    if ((qname === "xmlns" || prefix === "xmlns") && ns !== XMLNS_NS) { namespaceError(); }
    if (ns === XMLNS_NS && qname !== "xmlns" && prefix !== "xmlns") { namespaceError(); }
    return { namespace: ns, prefix: prefix, localName: localName };
  }

  // The qualified name of an element id (prefix:localName, or localName), honouring metadata.
  function elQualifiedName(eid) {
    var m = __nsMeta[eid];
    if (m) { return m.qualifiedName; }
    return __tag(eid); // parsed HTML: arena tag is the lowercased qualified name
  }
  function elNamespace(eid) {
    var m = __nsMeta[eid];
    if (m) { return m.namespaceURI; }
    return __nodeType(eid) === 1 ? __namespaceUri(eid) : null;
  }
  function elLocalName(eid) {
    var m = __nsMeta[eid];
    if (m) { return m.localName; }
    return __tag(eid);
  }
  // getElementsByTagName matcher, per the DOM standard (HTML document branch). qualifiedName "*"
  // matches all; HTML-namespace elements match their lowercased qualified name; other namespaces
  // match the qualified name exactly.
  function matchesTagName(eid, qualifiedName) {
    if (qualifiedName === "*") { return true; }
    var qn = elQualifiedName(eid);
    // HTML-namespace elements compare their (as-stored) qualified name against the lowercased
    // search string; other namespaces compare the qualified name exactly.
    if (elNamespace(eid) === HTML_NS) {
      return qn === asciiLower(qualifiedName);
    }
    return qn === qualifiedName;
  }
  function matchesTagNameNS(eid, ns, localName) {
    if (ns !== "*" && elNamespace(eid) !== (ns === "" ? null : ns)) { return false; }
    if (localName !== "*" && elLocalName(eid) !== localName) { return false; }
    return true;
  }
  // Collect element-node descendants of `rootId` (excluding root) in tree order, matched by `pred`.
  function collectDescendants(rootId, pred) {
    return descendantIds(rootId, pred).map(wrap);
  }
  function descendantIds(rootId, pred) {
    var out = [];
    function visit(nid, isRoot) {
      if (!isRoot && globalThis.__shadowRootIds && globalThis.__shadowRootIds[nid]) { return; }
      if (!isRoot && __nodeType(nid) === 1 && pred(nid)) { out.push(nid); }
      var kids = __children(nid);
      for (var i = 0; i < kids.length; i++) { visit(kids[i], false); }
    }
    visit(rootId, true);
    return out;
  }
  function tagIds(rootId, qn) {
    if (qn === "*") { return treeScoped(__getElementsByTagNameWithin(rootId, "*"), rootId); }
    return descendantIds(rootId, function (eid) { return matchesTagName(eid, qn); });
  }
  function findElementByIdWithin(rootId, idStr) {
    var target = String(idStr);
    if (target === "") { return -1; }
    function visit(nid) {
      var kids = __children(nid);
      for (var i = 0; i < kids.length; i++) {
        var kid = kids[i];
        if (globalThis.__shadowRootIds && globalThis.__shadowRootIds[kid]) { continue; }
        if (__nodeType(kid) === 1 && __getAttr(kid, "id") === target) { return kid; }
        var found = visit(kid);
        if (found >= 0) { return found; }
      }
      return -1;
    }
    return visit(rootId);
  }
  def(globalThis, "__findElementByIdWithin", findElementByIdWithin);

  // --- Namespace lookup (DOM standard §node tree) ---------------------------------------------
  // These operate on raw node ids so they can be shared by Element / Document / Attr / DocumentType
  // wrappers. xmlns declarations live as ordinary attributes in the arena ("xmlns" / "xmlns:prefix").
  // "locate a namespace prefix" for an element id given a namespace.
  function locateNamespacePrefix(eid, ns) {
    if (elNamespace(eid) === ns && elMetaPrefix(eid) !== null) { return elMetaPrefix(eid); }
    var names = __attrNames(eid);
    for (var i = 0; i < names.length; i++) {
      var k = names[i];
      if (k === "xmlns") { continue; }
      if (k.indexOf("xmlns:") === 0 && __getAttr(eid, k) === ns) { return k.slice(6); }
    }
    var p = __parent(eid);
    if (p >= 0 && __nodeType(p) === 1) { return locateNamespacePrefix(p, ns); }
    return null;
  }
  // "locate a namespace" for a node id given a prefix (null/"" => default namespace).
  function locateNamespace(nid, prefix) {
    if (nid < 0) { return null; }
    var t = __nodeType(nid);
    if (t === 1) { // element
      // The `xml` / `xmlns` prefixes are bound to fixed namespaces (per browser behaviour). These
      // only resolve in an element context; for a bare DocumentFragment they stay null.
      if (prefix === "xml") { return XML_NS; }
      if (prefix === "xmlns") { return XMLNS_NS; }
      var elNs = elNamespace(nid);
      if (elNs != null && elMetaPrefix(nid) === (prefix == null ? null : prefix)) { return elNs; }
      var names = __attrNames(nid);
      for (var i = 0; i < names.length; i++) {
        var k = names[i];
        if (prefix != null && k === ("xmlns:" + prefix)) { var v = __getAttr(nid, k); return v === "" ? null : v; }
        if (prefix == null && k === "xmlns") { var v2 = __getAttr(nid, k); return v2 === "" ? null : v2; }
      }
      var p = __parent(nid);
      if (p >= 0 && __nodeType(p) === 1) { return locateNamespace(p, prefix); }
      return null;
    }
    if (t === 9) { // document → documentElement
      var de = __documentElementId();
      return de >= 0 ? locateNamespace(de, prefix) : null;
    }
    if (t === 10 || t === 7) { return null; } // DocumentType / PI
    // Text/Comment/Fragment: defer to the parent element.
    var pp = __parent(nid);
    if (pp >= 0 && __nodeType(pp) === 1) { return locateNamespace(pp, prefix); }
    return null;
  }
  function elMetaPrefix(eid) {
    var m = __nsMeta[eid];
    return m ? m.prefix : null;
  }
  function nodeLookupNamespaceURI(nid, prefix) {
    var p = (prefix === undefined || prefix === null || prefix === "") ? null : String(prefix);
    return locateNamespace(nid, p);
  }
  function nodeLookupPrefix(nid, ns) {
    if (ns == null || ns === "") { return null; }
    var t = __nodeType(nid);
    var startEl = -1;
    if (t === 1) { startEl = nid; }
    else if (t === 9) { startEl = __documentElementId(); }
    else { var p = __parent(nid); if (p >= 0 && __nodeType(p) === 1) { startEl = p; } }
    if (startEl < 0) { return null; }
    return locateNamespacePrefix(startEl, String(ns));
  }
  function nodeIsDefaultNamespace(nid, ns) {
    var want = (ns == null || ns === "") ? null : String(ns);
    var def = locateNamespace(nid, null);
    return def === want;
  }
  def(globalThis, "__nodeLookupNamespaceURI", nodeLookupNamespaceURI);
  def(globalThis, "__nodeLookupPrefix", nodeLookupPrefix);
  def(globalThis, "__nodeIsDefaultNamespace", nodeIsDefaultNamespace);

  // --- DOM mutation shared helpers (used across the ChildNode/ParentNode mixins) --------------
  function hierarchyRequestError(msg) {
    throw new globalThis.DOMException(msg || "The operation would yield an incorrect node tree.", "HierarchyRequestError");
  }
  function notFoundError(msg) {
    throw new globalThis.DOMException(msg || "The object can not be found here.", "NotFoundError");
  }
  // The node id of an argument: real DOM-arena nodes carry `__node`; strings/anything else => -1.
  // A node from another iframe realm is first rebuilt in this realm because its numeric id belongs
  // to a different Rust arena.
  function coerceNodeForRealm(x) {
    if (x && x.__nodeRealmToken && x.__nodeRealmToken !== __nodeRealmToken &&
        typeof globalThis.__importForeignNode === "function") {
      return globalThis.__importForeignNode(x, true);
    }
    return x;
  }
  def(globalThis, "__coerceNodeForRealm", coerceNodeForRealm);
  function nodeIdOf(x) {
    x = coerceNodeForRealm(x);
    return (x && typeof x.__node === "number") ? x.__node : -1;
  }
  // WebIDL: a non-nullable `Node` parameter throws a TypeError (not a DOMException) when the value
  // isn't a Node. Returns the node id on success.
  function requireNodeArg(x, methodName) {
    var nid = nodeIdOf(x);
    if (nid < 0) {
      throw new TypeError("Failed to execute '" + methodName + "': parameter is not of type 'Node'.");
    }
    return nid;
  }

  // "convert nodes into a node" (DOM standard): a list of (Node | string) becomes a single node.
  // Strings become Text nodes. A single node is returned as-is; multiple nodes (or zero) are
  // collected into a DocumentFragment. Returns a node id (or -1 if the result is an empty fragment
  // that the caller may still insert as a no-op).
  function convertNodesIntoNode(args) {
    var ids = [];
    for (var i = 0; i < args.length; i++) {
      var a = args[i];
      var nid = nodeIdOf(a);
      if (nid >= 0) { ids.push(nid); }
      // Non-Node args are DOMStrings: null -> "null", undefined -> "undefined" (WebIDL stringify).
      else { ids.push(__createText(String(a))); }
    }
    if (ids.length === 1) { return ids[0]; }
    var frag = __createDocumentFragment();
    for (var j = 0; j < ids.length; j++) {
      if (__nodeType(ids[j]) === 11) {
        var children = __children(fragmentSource(ids[j])).slice();
        for (var k = 0; k < children.length; k++) { __appendChild(frag, children[k]); }
      } else { __appendChild(frag, ids[j]); }
    }
    return frag;
  }

  // Template contents share the template's child list. Resolve it only for fragments,
  // keeping the host itself out of the list of nodes to move.
  function fragmentSource(id) {
    var frag = __cachedNode(id);
    return frag && typeof frag.__templateSource === "number" ? frag.__templateSource : id;
  }

  // True if `ancestorId` is an inclusive ancestor of `nodeId` (would create a cycle on insert).
  function isInclusiveAncestor(ancestorId, nodeId) {
    var cur = nodeId;
    while (cur >= 0) { if (cur === ancestorId) { return true; } cur = __parent(cur); }
    return false;
  }

  // Pre-insertion validity (subset relevant here): parent must be a Document/Fragment/Element, the
  // node must not be an inclusive ancestor of parent, and `ref` (if given) must be a child of parent.
  function ensurePreInsertValid(parentId, nodeId, refId, replacedId) {
    var pt = __nodeType(parentId);
    if (pt !== 1 && pt !== 9 && pt !== 11) {
      hierarchyRequestError("Cannot insert into a node that is not a Document, DocumentFragment, or Element.");
    }
    var nt = nodeId >= 0 ? __nodeType(nodeId) : -1;
    var source = nt === 11 ? fragmentSource(nodeId) : nodeId;
    if (nodeId >= 0 && isInclusiveAncestor(source, parentId)) {
      hierarchyRequestError("The new child element contains the parent.");
    }
    if (refId >= 0 && __parent(refId) !== parentId) {
      notFoundError("The reference child is not a child of this node.");
    }
    if (nt === 9) { hierarchyRequestError("Nodes of type Document may not be inserted."); }
    // A DocumentType may only live in a Document; a Text node may not be a child of a Document.
    if (nt === 10 && pt !== 9) { hierarchyRequestError("Only a Document may contain a DocumentType."); }
    if (nt === 3 && pt === 9) { hierarchyRequestError("A Text node may not be a child of a Document."); }
    if (pt === 9) {
      var sequence = __children(parentId).filter(function (child) {
        // Pre-insertion validity is checked before an existing incoming node is removed. Retain it
        // here so moving a Document's own element or doctype still observes the already-present
        // child and fails. Replacement validation additionally omits the child being replaced.
        return child !== replacedId;
      });
      var insertion = refId < 0 ? sequence.length : sequence.indexOf(refId);
      if (insertion < 0) { insertion = sequence.length; }
      var incoming = nt === 11 ? __children(source).slice() : [nodeId];
      sequence.splice.apply(sequence, [insertion, 0].concat(incoming));
      var elements = 0, doctypes = 0, elementIndex = -1, doctypeIndex = -1;
      for (var si = 0; si < sequence.length; si++) {
        var st = __nodeType(sequence[si]);
        if (st === 1) { elements++; elementIndex = si; }
        else if (st === 10) { doctypes++; doctypeIndex = si; }
        else if (st !== 7 && st !== 8) { hierarchyRequestError("This node type cannot be inserted into a Document."); }
      }
      if (elements > 1 || doctypes > 1 || (doctypeIndex >= 0 && elementIndex >= 0 && doctypeIndex > elementIndex)) {
        hierarchyRequestError("The operation would yield an invalid Document tree.");
      }
    }
  }
  def(globalThis, "__ensurePreInsertValid", ensurePreInsertValid);

  // Insert `nodeId` (possibly a DocumentFragment, whose children are moved) into `parentId` before
  // `refId` (-1 = append). Returns the inserted node id. Validity must be checked by the caller.
  function insertNode(parentId, nodeId, refId) {
    if (nodeId < 0) { return nodeId; }
    if (nodeId === refId) { return nodeId; }
    if (__nodeType(nodeId) === 11) {
      var moving = __children(fragmentSource(nodeId)).slice();
      for (var i = 0; i < moving.length; i++) { __insertBefore(parentId, moving[i], refId); }
      if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      if (globalThis.__ceOnInsert) { for (var k = 0; k < moving.length; k++) { try { globalThis.__ceOnInsert(moving[k]); } catch (e) {} } }
      if (globalThis.__frameOnInsert) { for (var fk = 0; fk < moving.length; fk++) { try { globalThis.__frameOnInsert(moving[fk]); } catch (e) {} } }
      if (globalThis.__adoptOnInsert) { for (var m = 0; m < moving.length; m++) { try { globalThis.__adoptOnInsert(moving[m]); } catch (e) {} } }
      if (globalThis.__scriptOnInsert) { for (var s = 0; s < moving.length; s++) { globalThis.__scriptOnInsert(moving[s]); } }
      return nodeId;
    }
    __insertBefore(parentId, nodeId, refId);
    if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
    // Custom Elements: a newly-connected element (and its subtree) may need upgrading + connectedCallback.
    if (globalThis.__ceOnInsert) { try { globalThis.__ceOnInsert(nodeId); } catch (e) {} }
    // Iframes: a newly-connected <iframe> with src/srcdoc starts loading its nested browsing context.
    if (globalThis.__frameOnInsert) { try { globalThis.__frameOnInsert(nodeId); } catch (e) {} }
    // Cross-document adoption: clear adoptedStyleSheets of shadow roots moved into a frame document.
    if (globalThis.__adoptOnInsert) { try { globalThis.__adoptOnInsert(nodeId); } catch (e) {} }
    if (globalThis.__scriptOnInsert) { globalThis.__scriptOnInsert(nodeId); }
    return nodeId;
  }
  def(globalThis, "__insertDomNode", insertNode);

  // The set of arg node-ids (used to skip them when picking a viable reference sibling).
  function argNodeIdSet(args) {
    var set = {};
    for (var i = 0; i < args.length; i++) { var n = nodeIdOf(args[i]); if (n >= 0) { set[n] = true; } }
    return set;
  }

  // ChildNode.before/after: insert `args` among this node's siblings. No-op if no parent. The
  // reference child is computed BEFORE the nodes are converted/moved, skipping any sibling that's
  // itself one of the arguments (DOM standard's "viable previous/next sibling").
  function childBefore(id, args) {
    var parent = __parent(id);
    if (parent < 0) { return; }
    var set = argNodeIdSet(args);
    var sibs = __children(parent);
    var idx = sibs.indexOf(id);
    // viablePreviousSibling: first preceding sibling not in args (it survives the conversion since
    // it isn't an arg), or null. Captured BEFORE conversion; resolved to a reference AFTER, per spec.
    var viablePrev = -1;
    for (var i = idx - 1; i >= 0; i--) { if (!set[sibs[i]]) { viablePrev = sibs[i]; break; } }
    var node = convertNodesIntoNode(args);
    var ref;
    if (viablePrev < 0) { var k = __children(parent); ref = k.length ? k[0] : -1; }
    else { var nk = __children(parent); var pi = nk.indexOf(viablePrev); ref = (pi >= 0 && pi + 1 < nk.length) ? nk[pi + 1] : -1; }
    insertNode(parent, node, ref);
  }
  function childAfter(id, args) {
    var parent = __parent(id);
    if (parent < 0) { return; }
    var set = argNodeIdSet(args);
    var sibs = __children(parent);
    var idx = sibs.indexOf(id);
    // viableNextSibling: first following sibling not in args, else null (append).
    var ref = -1;
    for (var i = idx + 1; i < sibs.length; i++) { if (!set[sibs[i]]) { ref = sibs[i]; break; } }
    var node = convertNodesIntoNode(args);
    insertNode(parent, node, ref);
  }
  function childReplaceWith(id, args) {
    var parent = __parent(id);
    if (parent < 0) { return; }
    var set = argNodeIdSet(args);
    var sibs = __children(parent);
    var idx = sibs.indexOf(id);
    var ref = -1;
    for (var i = idx + 1; i < sibs.length; i++) { if (!set[sibs[i]]) { ref = sibs[i]; break; } }
    var node = convertNodesIntoNode(args);
    // Spec: if this node still has the same parent (it wasn't moved into the fragment), replace it;
    // otherwise just insert before the viable next sibling. We always remove `id` then insert.
    if (__parent(id) === parent) { __removeChild(parent, id); }
    insertNode(parent, node, ref);
  }
  // Validate that no argument node is a host-including inclusive ancestor of `parentId`, and that
  // parentId is a valid insertion parent (Document/Fragment/Element). Run before any conversion.
  function ensureParentNodeArgsValid(parentId, args) {
    var pt = __nodeType(parentId);
    if (pt !== 1 && pt !== 9 && pt !== 11) {
      hierarchyRequestError("Cannot insert into a node that is not a Document, DocumentFragment, or Element.");
    }
    for (var i = 0; i < args.length; i++) {
      var n = nodeIdOf(args[i]);
      if (n >= 0 && isInclusiveAncestor(__nodeType(n) === 11 ? fragmentSource(n) : n, parentId)) {
        hierarchyRequestError("The new child element contains the parent.");
      }
    }
  }
  // ParentNode.prepend/append/replaceChildren on `id`.
  function parentPrepend(id, args) {
    ensureParentNodeArgsValid(id, args);
    var node = convertNodesIntoNode(args);
    var kids = __children(id);
    insertNode(id, node, kids.length ? kids[0] : -1);
  }
  function parentAppend(id, args) {
    ensureParentNodeArgsValid(id, args);
    var node = convertNodesIntoNode(args);
    insertNode(id, node, -1);
  }
  function parentReplaceChildren(id, args) {
    ensureParentNodeArgsValid(id, args);
    var node = convertNodesIntoNode(args);
    var old = __children(id).slice();
    for (var i = 0; i < old.length; i++) { __removeChild(id, old[i]); }
    insertNode(id, node, -1);
  }
  def(globalThis, "__convertNodesIntoNode", convertNodesIntoNode);
  def(globalThis, "__insertNode", insertNode);

  // Mirror the JS-side `__nsMeta` (namespace metadata for createElementNS elements) from a source
  // subtree onto a freshly-cloned subtree. The Rust clone preserves child order, so we walk both
  // trees in lockstep. Attributes themselves are copied arena-side; only namespace info lives in JS.
  function copyNsMetaDeep(srcId, dstId) {
    var m = __nsMeta[srcId];
    if (m) {
      __nsMeta[dstId] = { namespaceURI: m.namespaceURI, prefix: m.prefix, localName: m.localName,
                          qualifiedName: m.qualifiedName, isHTML: m.isHTML };
    }
    var sk = __children(srcId), dk = __children(dstId);
    var n = Math.min(sk.length, dk.length);
    for (var i = 0; i < n; i++) { copyNsMetaDeep(sk[i], dk[i]); }
  }

  // ---- Tree-position primitives (shared by compareDocumentPosition + Range boundary points) ----
  // The root (furthest ancestor) of a node id.
  function __rootId(id) { var c = id; while (true) { var p = __parent(c); if (p < 0) { return c; } c = p; } }
  // A boundary point (node, offset) as a root-relative key: the indices of each ancestor within its
  // parent (root downward), then the offset. Lexicographic comparison of two such keys (shorter key
  // is "before" when it is a prefix) reproduces the DOM "position of boundary point relative to
  // boundary point" algorithm exactly — and, with offset omitted, plain node tree order.
  function __pathKey(id, offset) {
    var path = []; var c = id;
    while (true) { var p = __parent(c); if (p < 0) { break; } path.push(__children(p).indexOf(c)); c = p; }
    path.reverse();
    if (offset !== undefined) { path.push(offset); }
    return path;
  }
  function __cmpKey(a, b) {
    var n = a.length < b.length ? a.length : b.length;
    for (var i = 0; i < n; i++) { if (a[i] < b[i]) { return -1; } if (a[i] > b[i]) { return 1; } }
    if (a.length < b.length) { return -1; }
    if (a.length > b.length) { return 1; }
    return 0;
  }
  def(globalThis, "__rootId", __rootId);
  def(globalThis, "__pathKey", __pathKey);
  def(globalThis, "__cmpKey", __cmpKey);
  // compareDocumentPosition bitmask for otherId relative to thisId (node1 = other, node2 = this).
  var DOCPOS = { DISCONNECTED: 1, PRECEDING: 2, FOLLOWING: 4, CONTAINS: 8, CONTAINED_BY: 16, IMPLEMENTATION_SPECIFIC: 32 };
  function __cmpDocPos(thisId, otherId) {
    if (otherId === thisId) { return 0; }
    if (otherId < 0 || thisId < 0) {
      return DOCPOS.DISCONNECTED | DOCPOS.IMPLEMENTATION_SPECIFIC | (otherId < thisId ? DOCPOS.PRECEDING : DOCPOS.FOLLOWING);
    }
    if (__rootId(otherId) !== __rootId(thisId)) {
      // Disconnected: pick a consistent (implementation-specific) ordering by id.
      return DOCPOS.DISCONNECTED | DOCPOS.IMPLEMENTATION_SPECIFIC | (otherId < thisId ? DOCPOS.PRECEDING : DOCPOS.FOLLOWING);
    }
    var ko = __pathKey(otherId), kt = __pathKey(thisId);
    var n = ko.length < kt.length ? ko.length : kt.length;
    for (var i = 0; i < n; i++) {
      if (ko[i] !== kt[i]) { return ko[i] < kt[i] ? DOCPOS.PRECEDING : DOCPOS.FOLLOWING; }
    }
    // One path is a prefix of the other → ancestor/descendant.
    if (ko.length < kt.length) { return DOCPOS.CONTAINS | DOCPOS.PRECEDING; }   // other is ancestor of this
    return DOCPOS.CONTAINED_BY | DOCPOS.FOLLOWING;                              // other is descendant of this
  }
  def(globalThis, "__cmpDocPos", __cmpDocPos);

  // Build a fresh element wrapper object for a node id. Carries `__node` plus accessors/methods
  // that delegate to the native primitives. Returns null for id === -1.
  function normalizeNode(rootId) {
    var children = __children(rootId).slice();
    for (var i = 0; i < children.length; i++) {
      var childId = children[i];
      if (__parent(childId) !== rootId) { continue; }
      if (__nodeType(childId) !== 3) {
        normalizeNode(childId);
        continue;
      }
      var data = __textContent(childId);
      if (data.length === 0) {
        __removeChild(rootId, childId);
        continue;
      }
      while (true) {
        var siblings = __children(rootId);
        var index = siblings.indexOf(childId);
        var nextId = index >= 0 && index + 1 < siblings.length ? siblings[index + 1] : -1;
        if (nextId < 0 || __nodeType(nextId) !== 3) { break; }
        var nextData = __textContent(nextId);
        if (typeof globalThis.__rangesMergeText === "function") {
          globalThis.__rangesMergeText(childId, nextId, rootId, index + 1, data.length);
        }
        data += nextData;
        __setTextContent(childId, data);
        __removeChild(rootId, nextId);
      }
    }
  }
  def(globalThis, "__normalizeNode", normalizeNode);

  // --- node wrappers -----------------------------------------------------------------------------
  // A wrapper is an object holding only its arena node id. Every DOM member is defined once per
  // realm on the interface prototype it belongs to and finds its node through the receiver.
  // browser_env.js's defClass completes these constructors and adds the interfaces below Element.
  function interfacePrototype(name, parentProto) {
    var ctor = function () {};
    if (parentProto) { Object.setPrototypeOf(ctor.prototype, parentProto); }
    def(globalThis, name, ctor);
    return ctor.prototype;
  }
  // The node types a member accepts, as bits. A mixin's members accept every type that includes it.
  var ELEMENT = 1 << 1, TEXT = 1 << 3 | 1 << 4, PI = 1 << 7, COMMENT = 1 << 8, DOCTYPE = 1 << 10, FRAGMENT = 1 << 11;
  var CHARACTER_DATA = TEXT | PI | COMMENT;
  // The node id of a member's receiver. Per WebIDL a receiver that does not implement the member's
  // interface is a TypeError. So is another realm's node here: ids are per realm. This runs on every
  // DOM access, so it needs only the state that wrap gave the node.
  function nodeOf(self, types) {
    var state = self == null ? undefined : self.__nodeState;
    if (state !== undefined && state.realm === __nodeRealmToken && (types === undefined || types >> state.type & 1)) {
      return state.id;
    }
    var id = localNodeOf(self);
    if (id < 0 || (types !== undefined && !(types >> __nodeType(self.__node) & 1))) { throw new TypeError("Illegal invocation"); }
    return id;
  }
  // nodeOf for a node of any type, except that one of another realm gives -1: the caller has to go
  // through that node's own members instead.
  function localNodeOf(self) {
    var state = self == null ? undefined : self.__nodeState;
    if (state !== undefined) { return state.realm === __nodeRealmToken ? state.id : -1; }
    // Not made by wrap: a document from document.implementation, or a template's content, whose
    // children are kept on the template.
    var id = self == null ? undefined : self.__node;
    if (typeof id !== "number") { throw new TypeError("Illegal invocation"); }
    if ((self.__nodeRealmToken || __nodeRealmToken) !== __nodeRealmToken) { return -1; }
    return typeof self.__templateSource === "number" ? self.__templateSource : id;
  }
  // The type of a member's receiver. Not __nodeType(nodeOf(self)): a template's content is a fragment
  // whose id here is the template's.
  function typeOf(self) { nodeOf(self); return stateOf(self).type; }
  function requireArgs(args, required) {
    if (args.length < required) { throw new TypeError("Missing required argument"); }
  }
  // localNodeOf for the methods that insert children. Nodes kept outside the arena (Attr) have none.
  function parentOf(self) {
    if (self && typeof self.__node !== "number" && typeof self.nodeType === "number") {
      hierarchyRequestError("This node type cannot contain children.");
    }
    return localNodeOf(self);
  }
  var wrapperPrototypes = (function () {
    var nodeProto = interfacePrototype("Node");
    var elementProto = interfacePrototype("Element", nodeProto);
    var characterDataProto = interfacePrototype("CharacterData", nodeProto);
    var textProto = interfacePrototype("Text", characterDataProto);
    var commentProto = interfacePrototype("Comment", characterDataProto);
    var piProto = interfacePrototype("ProcessingInstruction", characterDataProto);
    var doctypeProto = interfacePrototype("DocumentType", nodeProto);
    var fragmentProto = interfacePrototype("DocumentFragment", nodeProto);
    // The ParentNode, ChildNode and NonDocumentTypeChildNode mixins, copied onto their interfaces below.
    // ProcessingInstruction has the elements' attribute methods too, though its data isn't parsed for
    // pseudo-attributes yet.
    var parentNodeMixin = {}, childNodeMixin = {}, siblingMixin = {}, attributeMixin = {};
    function uc(s) { return String(s == null ? "" : s).toUpperCase(); }

    // tagName resolution, honouring createElementNS metadata. HTML-namespace elements uppercase
    // their tagName; other namespaces preserve the qualifiedName exactly as given. Parsed elements
    // (no metadata) are HTML by default → uppercase of the lowercased arena tag.
    function elTagName(id) {
      var m = __nsMeta[id];
      if (m) {
        if (m.isHTML) { return asciiUpper(m.qualifiedName); }
        return m.qualifiedName;
      }
      return uc(__tag(id));
    }
    Object.defineProperty(elementProto, "tagName", { get: function () { return elTagName(nodeOf(this, ELEMENT)); }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "nodeName", { get: function () {
      var id = nodeOf(this), t = typeOf(this);
      if (t === 3) { return "#text"; }
      if (t === 8) { return "#comment"; }
      if (t === 9) { return "#document"; }
      if (t === 11) { return "#document-fragment"; }
      if (t === 10) { var di = __doctypeInfo(id); return di ? di.name : ""; }   // DocumentType: nodeName === name
      if (t === 7) { return __piTarget(id); }                                   // PI: nodeName === target
      return elTagName(id);
    }, enumerable: true, configurable: true });
    // DocumentType reflection (name / publicId / systemId) and ProcessingInstruction.target.
    Object.defineProperty(doctypeProto, "name", { get: function () { var d = __doctypeInfo(nodeOf(this, DOCTYPE)); return d ? d.name : ""; }, enumerable: true, configurable: true });
    Object.defineProperty(doctypeProto, "publicId", { get: function () { var d = __doctypeInfo(nodeOf(this, DOCTYPE)); return d ? d.publicId : ""; }, enumerable: true, configurable: true });
    Object.defineProperty(doctypeProto, "systemId", { get: function () { var d = __doctypeInfo(nodeOf(this, DOCTYPE)); return d ? d.systemId : ""; }, enumerable: true, configurable: true });
    Object.defineProperty(piProto, "target", { get: function () { return __piTarget(nodeOf(this, PI)); }, enumerable: true, configurable: true });
    Object.defineProperty(elementProto, "namespaceURI", { get: function () {
      var id = nodeOf(this, ELEMENT);
      var m = __nsMeta[id];
      if (m) { return m.namespaceURI; }
      return __nodeType(id) === 1 ? __namespaceUri(id) : null;
    }, enumerable: true, configurable: true });
    Object.defineProperty(elementProto, "prefix", { get: function () {
      var id = nodeOf(this, ELEMENT);
      var m = __nsMeta[id];
      return m ? m.prefix : null;
    }, enumerable: true, configurable: true });
    Object.defineProperty(elementProto, "localName", { get: function () {
      var id = nodeOf(this, ELEMENT);
      var m = __nsMeta[id];
      if (m) { return m.localName; }
      return __nodeType(id) === 1 ? __tag(id) : null;
    }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "nodeType", { get: function () { return typeOf(this); }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "baseURI", {
      get: function () {
        var el = this; nodeOf(el);
        var owner = el.ownerDocument || document;
        return owner && owner.baseURI != null ? String(owner.baseURI) : "about:blank";
      },
      enumerable: true, configurable: true
    });
    Object.defineProperty(nodeProto, "isConnected", {
      get: function () {
        var id = nodeOf(this);
        var current = id;
        while (current >= 0) {
          if (__nodeType(current) === 9) { return true; }
          // Lightweight iframe documents use a detached arena subtree whose root wrapper carries
          // its owning Document facade. Nodes in that subtree are connected to that document even
          // when the host iframe itself is detached from the outer document.
          try {
            var wrapped = globalThis.__nodeFor(current);
            if (wrapped && wrapped.__frameDoc && wrapped.__frameDoc.nodeType === 9) { return true; }
          } catch (e) {}
          current = __parent(current);
        }
        return false;
      },
      enumerable: true, configurable: true
    });
    // Legacy identity alias from Node. A node can be surfaced through more than one wrapper, so
    // arena-backed nodes compare by their stable node id rather than wrapper object identity alone.
    def(nodeProto, "isSameNode", function (other) {
      var id = nodeOf(this);
      if (this === other) { return true; }
      return other != null && typeof other.__node === "number" && other.__node === id;
    });
    // Install structural equality on the core wrapper rather than during element enrichment. That
    // keeps Node.isEqualNode available on CharacterData, DocumentFragment, and DocumentType nodes.
    def(nodeProto, "isEqualNode", function (other) {
      nodeOf(this);
      if (this === other) { return true; }
      return typeof globalThis.__nodesEqual === "function"
        ? globalThis.__nodesEqual(this, other)
        : false;
    });

    Object.defineProperty(nodeProto, "textContent", {
      // Per spec: null for Document (9) and DocumentType (10); for everything else (Element,
      // DocumentFragment, Text, Comment, PI) the concatenation / data computed natively.
      get: function () { var id = nodeOf(this), t = typeOf(this); return (t === 9 || t === 10) ? null : __textContent(id); },
      // Setter is a no-op on Document/DocumentType (textContent is null there).
      set: function (v) {
        var id = nodeOf(this), t = typeOf(this);
        if (t === 9 || t === 10) { return; }
        var s = v == null ? "" : String(v);
        // On a CharacterData node this is "replace data" over the whole node (adjusts live ranges);
        // on an Element it replaces children, which the native handles.
        if (t === 3 || t === 4 || t === 7 || t === 8) {
          var old = __textContent(id).length;
          __setTextContent(id, s);
          if (globalThis.__rangesReplaceData) { globalThis.__rangesReplaceData(id, 0, old, s.length); }
        } else { __setTextContent(id, s); }
      },
      enumerable: true, configurable: true
    });
    // `data` mirrors textContent — used by Vue when patching text/comment anchors. This is a
    // CharacterData property, so only install it on Text/Comment/ProcessingInstruction nodes; on
    // element nodes `data` is a reflected content attribute (e.g. <object>.data is a URL), so leave
    // it free for the reflection layer.
    // `data` is a [LegacyNullToEmptyString] DOMString: only `null` becomes "" (undefined -> the
    // string "undefined", 0 -> "0", etc.).
    Object.defineProperty(characterDataProto, "data", {
      get: function () { return __textContent(nodeOf(this, CHARACTER_DATA)); },
      // Setting data is "replace data" over the whole node: adjust live ranges accordingly.
      set: function (v) { var id = nodeOf(this, CHARACTER_DATA); __cdReplace(id, 0, __textContent(id).length, v === null ? "" : String(v)); },
      enumerable: true, configurable: true
    });
    // CharacterData.length: the number of UTF-16 code units in `data`.
    Object.defineProperty(characterDataProto, "length", {
      get: function () { var id = nodeOf(this, CHARACTER_DATA); return __textContent(id).length; },
      enumerable: true, configurable: true
    });
    // The CharacterData mutation methods all reduce to "replace data": offset/count are WebIDL
    // `unsigned long` (ToUint32, i.e. `>>> 0`), an out-of-range offset throws IndexSizeError, and a
    // count running past the end is clamped. Operations are in UTF-16 code units (JS string units).
    function __cdReplace(id, offset, count, insert) {
      var d = __textContent(id);
      var len = d.length;
      if (offset > len) { throw new globalThis.DOMException("The index is not in the allowed range.", "IndexSizeError"); }
      if (offset + count > len) { count = len - offset; }
      __setTextContent(id, d.slice(0, offset) + insert + d.slice(offset + count));
      if (globalThis.__scheduleMODelivery) { globalThis.__scheduleMODelivery(); }
      // Live-range step: keep any Range boundary points inside this node valid.
      if (globalThis.__rangesReplaceData) { globalThis.__rangesReplaceData(id, offset, count, insert.length); }
    }
    def(characterDataProto, "substringData", function (offset, count) {
      var id = nodeOf(this, CHARACTER_DATA);
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'substringData': 2 arguments required."); }
      var d = __textContent(id), len = d.length;
      offset = offset >>> 0; count = count >>> 0;
      if (offset > len) { throw new globalThis.DOMException("The index is not in the allowed range.", "IndexSizeError"); }
      var end = offset + count; if (end > len) { end = len; }
      return d.slice(offset, end);
    });
    def(characterDataProto, "appendData", function (data) {
      var id = nodeOf(this, CHARACTER_DATA);
      if (arguments.length < 1) { throw new TypeError("Failed to execute 'appendData': 1 argument required."); }
      __cdReplace(id, __textContent(id).length, 0, String(data));
    });
    // Text.splitText(offset): split this node at offset, returning the new sibling that holds the
    // trailing data. Per the DOM "split" algorithm, the new node is inserted (live-range insert
    // step), the split-specific live-range steps run, then the trailing data is removed from this
    // node (live-range replace-data step).
    def(textProto, "splitText", function (offset) {
      var id = nodeOf(this, TEXT);
      if (arguments.length < 1) { throw new TypeError("Failed to execute 'splitText' on 'Text': 1 argument required, but only 0 present."); }
      offset = offset >>> 0;
      var d = __textContent(id);
      var len = d.length;
      if (offset > len) { throw new globalThis.DOMException("The index is not in the allowed range.", "IndexSizeError"); }
      var count = len - offset;
      var newId = __createText(d.slice(offset));
      var parent = __parent(id);
      if (parent >= 0) {
        var sibs = __children(parent);
        var myIdx = sibs.indexOf(id);
        var refId = (myIdx + 1 < sibs.length) ? sibs[myIdx + 1] : -1;
        __insertBefore(parent, newId, refId);
        if (globalThis.__rangesSplit) { globalThis.__rangesSplit(id, newId, offset, parent, myIdx); }
      }
      __cdReplace(id, offset, count, "");
      return globalThis.__nodeFor(newId);
    });
    def(characterDataProto, "insertData", function (offset, data) {
      var id = nodeOf(this, CHARACTER_DATA);
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'insertData': 2 arguments required."); }
      __cdReplace(id, offset >>> 0, 0, String(data));
    });
    def(characterDataProto, "deleteData", function (offset, count) {
      var id = nodeOf(this, CHARACTER_DATA);
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'deleteData': 2 arguments required."); }
      __cdReplace(id, offset >>> 0, count >>> 0, "");
    });
    def(characterDataProto, "replaceData", function (offset, count, data) {
      var id = nodeOf(this, CHARACTER_DATA);
      if (arguments.length < 3) { throw new TypeError("Failed to execute 'replaceData': 3 arguments required."); }
      __cdReplace(id, offset >>> 0, count >>> 0, String(data));
    });
    Object.defineProperty(nodeProto, "nodeValue", {
      // nodeValue is the data for the CharacterData kinds (Text=3, CDATASection=4, PI=7, Comment=8);
      // null for everything else.
      get: function () { var id = nodeOf(this), t = typeOf(this); return (t === 3 || t === 4 || t === 7 || t === 8) ? __textContent(id) : null; },
      set: function (v) {
        var id = nodeOf(this), t = typeOf(this);
        var s = v == null ? "" : String(v);
        // "Replace data" over the whole node for CharacterData kinds (adjusts live ranges).
        if (t === 3 || t === 4 || t === 7 || t === 8) {
          var old = __textContent(id).length;
          __setTextContent(id, s);
          if (globalThis.__rangesReplaceData) { globalThis.__rangesReplaceData(id, 0, old, s.length); }
        } else { __setTextContent(id, s); }
      },
      enumerable: true, configurable: true
    });
    Object.defineProperty(elementProto, "innerHTML", {
      get: function () { return __innerHTML(nodeOf(this, ELEMENT)); },
      set: function (v) {
        var id = nodeOf(this, ELEMENT);
        __setInnerHTML(id, v == null ? "" : String(v));
        if (globalThis.__scriptMarkInert) { globalThis.__scriptMarkInert(id); }
      },
      enumerable: true, configurable: true
    });
    Object.defineProperty(elementProto, "outerHTML", {
      get: function () { return __outerHTML(nodeOf(this, ELEMENT)); },
      enumerable: true, configurable: true
    });
    // innerText / outerText are HTMLElement-only (not on SVG/MathML elements). The getter is the
    // rendered-text algorithm; the setters build a fragment (text runs + <br>s). innerText replaces
    // children; outerText replaces the element and throws NoModificationAllowedError when detached.
    // Both attributes are [LegacyNullToEmptyString]: null -> "", undefined -> the string "undefined".
    // The HTMLElement-only gate lives in the native primitives (which see the parsed namespace):
    // on SVG/MathML the getter yields `undefined` and the setters are no-ops.
    Object.defineProperty(elementProto, "innerText", {
      get: function () { return __innerText(nodeOf(this, ELEMENT)); },
      set: function (v) { var id = nodeOf(this, ELEMENT); __setInnerText(id, v === null ? "" : String(v)); },
      enumerable: true, configurable: true
    });
    Object.defineProperty(elementProto, "outerText", {
      get: function () { return __innerText(nodeOf(this, ELEMENT)); },
      set: function (v) {
        var id = nodeOf(this, ELEMENT);
        if (!__setOuterText(id, v === null ? "" : String(v))) {
          throw new globalThis.DOMException("The object can not be modified.", "NoModificationAllowedError");
        }
      },
      enumerable: true, configurable: true
    });
    // setHTMLUnsafe(html): parse `html` and replace this element's children, like innerHTML but
    // without sanitization (we do not sanitize anyway). The `template`/shadowroot semantics of the
    // real algorithm are not modeled; a plain reparse covers the WPT callers that use it as a
    // convenience to install markup. getHTML() serializes back (≈ innerHTML).
    def(elementProto, "setHTMLUnsafe", function (html) {
      var id = nodeOf(this, ELEMENT);
      __setInnerHTML(id, html == null ? "" : String(html));
      if (globalThis.__scriptMarkInert) { globalThis.__scriptMarkInert(id); }
    });
    def(elementProto, "getHTML", function () { var id = nodeOf(this, ELEMENT); return __innerHTML(id); });

    // id / className are DOMString reflections: null/undefined stringify to "null"/"undefined".
    Object.defineProperty(elementProto, "id", {
      get: function () { var id = nodeOf(this, ELEMENT); var v = __getAttr(id, "id"); return v == null ? "" : v; },
      set: function (v) { var id = nodeOf(this, ELEMENT); __setAttr(id, "id", String(v)); },
      enumerable: true, configurable: true
    });
    // `className` is a DOMString reflection for HTML/MathML, but an SVGAnimatedString for SVG (defined
    // on SVGElement.prototype by svg.js) — so don't shadow it with an own string property there.
    // (elNamespace honours createElementNS metadata, which the raw arena namespace doesn't carry.)
    Object.defineProperty(elementProto, "className", {
      get: function () { var id = nodeOf(this, ELEMENT); var v = __getAttr(id, "class"); return v == null ? "" : v; },
      set: function (v) { var id = nodeOf(this, ELEMENT); __setAttr(id, "class", String(v)); },
      enumerable: true, configurable: true
    });

    // Per-element attribute namespace metadata: keyed by the qualified-name storage key, holds
    // { namespaceURI, prefix, localName } so getAttributeNS / Attr.localName reflect correctly.
    function elIsHtml(id) {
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
    // Most elements never need any of this, so an element gets its record on first use.
    function attrState(el) {
      var state = el.__nodeState;
      return state.attrs || (state.attrs = { ns: Object.create(null), serial: 0, nodes: Object.create(null), map: null });
    }
    function attrMeta(el, key) { var attrs = el.__nodeState.attrs; return attrs && attrs.ns[key]; }
    function forgetAttr(el, key) {
      var attrs = el.__nodeState.attrs;
      if (attrs) { delete attrs.ns[key]; delete attrs.nodes[key]; }
    }
    function attrQualifiedName(el, key) {
      var meta = attrMeta(el, key);
      return meta && meta.qualifiedName != null ? meta.qualifiedName : key;
    }
    function lowercaseNamedPropertiesOnly(el) {
      var owner = el.ownerDocument || document;
      return elIsHtml(el.__node) && !el.__nonHtmlDocument && (!owner || owner === document || owner.contentType === "text/html");
    }
    function attrKeyByQualifiedName(el, name) {
      var id = el.__node;
      // Without namespace metadata an attribute is stored under its qualified name.
      if (!el.__nodeState.attrs) { return __getAttr(id, name) == null ? null : name; }
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        if (attrQualifiedName(el, names[i]) === name) { return names[i]; }
      }
      return null;
    }
    function newAttrStorageKey(el, qualifiedName) {
      var id = el.__node, state = attrState(el);
      if (__getAttr(id, qualifiedName) == null) { return qualifiedName; }
      var key;
      do { key = qualifiedName + "\uE000" + (++state.serial); } while (__getAttr(id, key) != null);
      return key;
    }
    def(attributeMixin, "getAttribute", function getAttribute(name) {
      var el = this, id = nodeOf(this, ELEMENT | PI);
      requireArgs(arguments, 1);
      // HTML elements ASCII-lowercase the qualified name before matching (stored lowercased).
      var nm = String(name);
      if (elIsHtml(id)) { nm = asciiLower(nm); }
      var key = attrKeyByQualifiedName(el, nm);
      return key == null ? null : __getAttr(id, key);
    });
    def(attributeMixin, "setAttribute", function setAttribute(name, value) {
      var el = this, id = nodeOf(this, ELEMENT | PI);
      requireArgs(arguments, 2);
      var nm = String(name);
      // "validate" the qualified name: reject the empty string and any name containing whitespace
      // or '>' (matching the lenient Name production browsers/WPT accept).
      if (nm.length === 0) { invalidCharacterError(); }
      for (var vi = 0; vi < nm.length; vi++) {
        var vc = nm.charCodeAt(vi);
        if (vc === 0x3E || vc === 0x20 || vc === 0x09 || vc === 0x0A || vc === 0x0C || vc === 0x0D) { invalidCharacterError(); }
      }
      // HTML elements ASCII-lowercase the attribute's qualified name.
      if (elIsHtml(id)) { nm = asciiLower(nm); }
      // Capture the old value before mutating, for a custom element's attributeChangedCallback.
      var priorKey = attrKeyByQualifiedName(el, nm);
      var ceOld = (typeof globalThis.__ceNoteAttrChange === "function" && priorKey != null) ? __getAttr(id, priorKey) : null;
      // `value` is a non-nullable DOMString in WebIDL: undefined -> "undefined", null -> "null".
      var newVal = String(value);
      var storageKey = attrKeyByQualifiedName(el, nm);
      if (storageKey == null) { storageKey = nm; }
      __setAttr(id, storageKey, newVal);
      if ((nm === "id" || nm === "name") && globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      // Mutating an aria element-reflection content attribute directly clears any explicitly set
      // attr-element slot, so the IDL getter falls back to ID lookup (see __aomNoteAttrChange).
      if (typeof globalThis.__aomNoteAttrChange === "function") { globalThis.__aomNoteAttrChange(el, nm); }
      if (typeof globalThis.__ceNoteAttrChange === "function") { globalThis.__ceNoteAttrChange(el, nm, ceOld, newVal); }
    });
    def(attributeMixin, "removeAttribute", function removeAttribute(name) {
      var el = this, id = nodeOf(this, ELEMENT | PI);
      requireArgs(arguments, 1);
      var nm = String(name);
      if (elIsHtml(id)) { nm = asciiLower(nm); }
      var key = attrKeyByQualifiedName(el, nm);
      var ceOld = (typeof globalThis.__ceNoteAttrChange === "function" && key != null) ? __getAttr(id, key) : null;
      if (key != null) { __detachCachedAttr(el, key); __removeAttr(id, key); forgetAttr(el, key); }
      if ((nm === "id" || nm === "name") && globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      if (typeof globalThis.__aomNoteAttrChange === "function") { globalThis.__aomNoteAttrChange(el, nm); }
      // Only a real removal is a mutation; removing an absent attribute is a no-op (oldValue null).
      if (ceOld != null && typeof globalThis.__ceNoteAttrChange === "function") { globalThis.__ceNoteAttrChange(el, nm, ceOld, null); }
    });
    def(attributeMixin, "hasAttribute", function hasAttribute(name) {
      var el = this, id = nodeOf(this, ELEMENT | PI);
      requireArgs(arguments, 1);
      var nm = String(name);
      if (elIsHtml(id)) { nm = asciiLower(nm); }
      return attrKeyByQualifiedName(el, nm) != null;
    });
    def(attributeMixin, "hasAttributes", function () { var id = nodeOf(this, ELEMENT | PI); return __attrNames(id).length !== 0; });
    def(attributeMixin, "getAttributeNames", function () { var el = this, id = nodeOf(this, ELEMENT | PI); return __attrNames(id).map(function (k) { return attrQualifiedName(el, k); }); });

    // Namespaced attribute accessors. The arena keys attrs by their qualified name; we keep the
    // namespace/prefix/localName split in attrState so getAttributeNS and Attr reflection work.
    def(elementProto, "setAttributeNS", function (ns, qualifiedName, value) {
      var el = this, id = nodeOf(this, ELEMENT);
      var ex = validateAndExtract(ns, qualifiedName);
      var existing = attrKeyByNs(el, ex.namespace, ex.localName);
      if (existing != null) {
        __setAttr(id, existing, value == null ? "" : String(value));
        return;
      }
      var publicName = String(qualifiedName);
      var key = newAttrStorageKey(el, publicName);
      __setAttr(id, key, value == null ? "" : String(value));
      attrState(el).ns[key] = { namespaceURI: ex.namespace, prefix: ex.prefix, localName: ex.localName, qualifiedName: publicName };
    });
    def(elementProto, "getAttributeNS", function (ns, localName) {
      var el = this, id = nodeOf(this, ELEMENT);
      var want = (ns === undefined || ns === null || ns === "") ? null : String(ns);
      var ln = String(localName);
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        var k = names[i];
        var meta = attrMeta(el, k);
        var kNs = meta ? meta.namespaceURI : null;
        var kLocal = meta ? meta.localName : k;
        if (kNs === want && kLocal === ln) { return __getAttr(id, k); }
      }
      return null;
    });
    def(elementProto, "hasAttributeNS", function (ns, localName) {
      var el = this; nodeOf(el, ELEMENT);
      return el.getAttributeNS(ns, localName) != null;
    });
    def(elementProto, "removeAttributeNS", function (ns, localName) {
      var el = this, id = nodeOf(this, ELEMENT);
      var want = (ns === undefined || ns === null || ns === "") ? null : String(ns);
      var ln = String(localName);
      var names = __attrNames(id);
      for (var i = 0; i < names.length; i++) {
        var k = names[i];
        var meta = attrMeta(el, k);
        var kNs = meta ? meta.namespaceURI : null;
        var kLocal = meta ? meta.localName : k;
        if (kNs === want && kLocal === ln) { __detachCachedAttr(el, k); __removeAttr(id, k); forgetAttr(el, k); return; }
      }
    });

    // A LIVE NamedNodeMap: React (and others) do `for (var a = el.attributes; a.length;)
    // el.removeAttributeNode(a[0])`, capturing the map once and relying on removals shrinking it —
    // so length/index must re-query the node each access (a static snapshot would infinite-loop).
    // A *bound* Attr node, keyed by its qualified-name storage key. `ownerElement` is live (becomes
    // null once the attribute is removed), and value get/set reads/writes the live arena attribute.
    // Cached per storage key so `el.attributes[0] === el.getAttributeNode(name)` (object identity).
    function makeAttr(el, attrName) {
      var id = el.__node, state = attrState(el);
      if (state.nodes[attrName]) { return state.nodes[attrName]; }
      var meta = state.ns[attrName];
      var publicName = attrQualifiedName(el, attrName);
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
      state.nodes[attrName] = attr;
      return attr;
    }
    // If a cached Attr node exists for `key`, snapshot its current value into a standalone closure
    // and null its ownerElement. Call BEFORE removing the arena attribute so the detached node keeps
    // the value it had while connected (per spec, an Attr retains its value after removal).
    function __detachCachedAttr(el, key) {
      var id = el.__node, attrs = el.__nodeState.attrs, a = attrs && attrs.nodes[key];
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
    function attrKeyByNs(el, want, ln) {
      var names = __attrNames(el.__node);
      for (var i = 0; i < names.length; i++) {
        var k = names[i], meta = attrMeta(el, k);
        var kNs = meta ? meta.namespaceURI : null;
        var kLocal = meta ? meta.localName : k;
        if (kNs === want && kLocal === ln) { return k; }
      }
      return null;
    }
    function makeAttrMap(el) {
      var id = el.__node;
      return new Proxy({}, {
        get: function (t, prop) {
          if (prop === "length") { return __attrNames(id).length; }
          if (prop === "item") { return function (i) { var n = __attrNames(id)[i >>> 0]; return n == null ? null : makeAttr(el, n); }; }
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
          if (prop === Symbol.iterator) { return function () { return __attrNames(id).map(function (n) { return makeAttr(el, n); })[Symbol.iterator](); }; }
          if (typeof prop === "string" && /^\d+$/.test(prop)) { var n = __attrNames(id)[+prop]; return n == null ? undefined : makeAttr(el, n); }
          // Named property access: getNamedItem(prop). A name never hides a member of the interface.
          if (typeof prop === "string" && !(prop in t)) { var namedKey = attrKeyByQualifiedName(el, prop); if (namedKey != null) { return makeAttr(el, namedKey); } }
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
            var publicName = attrQualifiedName(el, names[j]);
            if (lowercaseNamedPropertiesOnly(el) && asciiLower(publicName) !== publicName) { continue; }
            if (!seen[publicName]) { seen[publicName] = 1; keys.push(publicName); }
          }
          return keys;
        },
        getOwnPropertyDescriptor: function (t, prop) {
          if (typeof prop === "string" && /^\d+$/.test(prop)) {
            var nm = __attrNames(id)[+prop];
            if (nm != null) { return { value: makeAttr(el, nm), writable: false, enumerable: true, configurable: true }; }
            return undefined;
          }
          if (prop === "length") { return { value: __attrNames(id).length, writable: false, enumerable: false, configurable: true }; }
          if (typeof prop === "string") {
            var namedKey = attrKeyByQualifiedName(el, prop);
            if (namedKey == null || (lowercaseNamedPropertiesOnly(el) && asciiLower(prop) !== prop)) { return Object.getOwnPropertyDescriptor(t, prop); }
            // A named (qualified-name) own property: non-enumerable, holds the Attr.
            return { value: makeAttr(el, namedKey), writable: false, enumerable: false, configurable: true };
          }
          return Object.getOwnPropertyDescriptor(t, prop);
        }
      });
    }
    Object.defineProperty(elementProto, "attributes", {
      get: function () {
        nodeOf(this, ELEMENT);
        var attrs = attrState(this);
        if (!attrs.map) {
          attrs.map = makeAttrMap(this);
          if (globalThis.NamedNodeMap) { Object.setPrototypeOf(attrs.map, globalThis.NamedNodeMap.prototype); }
        }
        return attrs.map;
      }, configurable: true
    });
    def(elementProto, "removeAttributeNode", function (attr) {
      var el = this, id = nodeOf(this, ELEMENT);
      // Spec: if attr's element isn't this element, throw NotFoundError. Then remove it and detach
      // the SAME Attr object (it keeps its last value/name; ownerElement becomes null).
      if (!attr || attr.nodeType !== 2) { throw new TypeError("parameter is not an Attr."); }
      var key = (attr.__attrKey != null) ? attr.__attrKey : String(attr.name);
      if (__getAttr(id, key) == null) { notFoundError("The attribute is not part of this element."); }
      var finalVal = __getAttr(id, key);
      __removeAttr(id, key); forgetAttr(el, key);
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
    });
    def(elementProto, "getAttributeNode", function (name) {
      var el = this, id = nodeOf(this, ELEMENT);
      var nm = String(name);
      if (elIsHtml(id)) { nm = asciiLower(nm); }
      var key = attrKeyByQualifiedName(el, nm);
      return key == null ? null : makeAttr(el, key);
    });
    def(elementProto, "getAttributeNodeNS", function (ns, localName) {
      var el = this; nodeOf(el, ELEMENT);
      var want = (ns === undefined || ns === null || ns === "") ? null : String(ns);
      var key = attrKeyByNs(el, want, String(localName));
      return key == null ? null : makeAttr(el, key);
    });
    // setAttributeNode(attr): set/replace the attribute named by attr; per spec, throw
    // InUseAttributeError if attr is already owned by a *different* element. Returns the previously
    // set Attr (or null). For a same-name replacement, returns the old attr value.
    function setAttrNodeImpl(attr) {
      var el = this, id = nodeOf(this, ELEMENT);
      if (!attr || attr.nodeType !== 2) { throw new TypeError("parameter is not an Attr."); }
      var owner = attr.ownerElement;
      if (owner != null && owner !== el) {
        throw new globalThis.DOMException("The attribute is in use by another element.", "InUseAttributeError");
      }
      var ns = attr.namespaceURI || null;
      var ln = attr.localName != null ? String(attr.localName) : String(attr.name);
      var publicName = String(attr.name);
      // Existing attribute with the same namespace + localName?
      var oldKey = attrKeyByNs(el, ns, ln);
      var oldAttr = null;
      var key;
      if (oldKey != null) {
        oldAttr = makeAttr(el, oldKey);
        __detachCachedAttr(el, oldKey);
        delete attrState(el).nodes[oldKey];
        key = oldKey;
      } else {
        key = newAttrStorageKey(el, publicName);
      }
      var newVal = attr.value == null ? "" : String(attr.value);
      __setAttr(id, key, newVal);
      attrState(el).ns[key] = { namespaceURI: ns, prefix: attr.prefix || null, localName: ln, qualifiedName: publicName };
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
      attrState(el).nodes[key] = attr;
      return oldAttr;
    }
    def(elementProto, "setAttributeNode", setAttrNodeImpl);
    def(elementProto, "setAttributeNodeNS", setAttrNodeImpl);
    def(attributeMixin, "toggleAttribute", function (name, force) {
      var el = this, id = nodeOf(this, ELEMENT | PI);
      var qn = String(name);
      // "validate" only rejects names that don't match the (lenient) Name production: the empty
      // string and any name containing whitespace or '>' (matching setAttribute's behaviour).
      if (qn.length === 0) { invalidCharacterError(); }
      for (var vi = 0; vi < qn.length; vi++) {
        var vc = qn.charCodeAt(vi);
        if (vc === 0x3E || vc === 0x20 || vc === 0x09 || vc === 0x0A || vc === 0x0C || vc === 0x0D) { invalidCharacterError(); }
      }
      if (elIsHtml(id)) { qn = asciiLower(qn); }
      var key = attrKeyByQualifiedName(el, qn);
      var present = key != null;
      if (!present) {
        if (force === undefined || force === true) { __setAttr(id, qn, ""); return true; }
        return false;
      }
      if (force === undefined || force === false) {
        __detachCachedAttr(el, key); __removeAttr(id, key); forgetAttr(el, key); return false;
      }
      return true;
    });

    def(nodeProto, "appendChild", function (child) {
      var cid = requireNodeArg(child, "appendChild");
      var id = parentOf(this);
      if (id < 0) { return this.appendChild(child); }
      ensurePreInsertValid(id, cid, -1);
      insertNode(id, cid, -1);
      return child;
    });
    def(nodeProto, "removeChild", function (child) {
      var cid = nodeIdOf(child);
      // Lightweight frame documents are still Nodes even though they do not occupy an arena slot.
      // They cannot be a child of an arena element, so removal reaches the normal NotFoundError.
      if (cid < 0 && (!child || typeof child.nodeType !== "number")) {
        throw new TypeError("Failed to execute 'removeChild': parameter is not of type 'Node'.");
      }
      var id = localNodeOf(this);
      if (id < 0) { return this.removeChild(child); }
      if (__parent(cid) !== id) { notFoundError("The node to be removed is not a child of this node."); }
      __removeChild(id, cid);
      if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      return child;
    });
    def(nodeProto, "normalize", function () { normalizeNode(nodeOf(this)); });
    def(nodeProto, "insertBefore", function (newNode, refNode) {
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'insertBefore': 2 arguments required."); }
      var cid = requireNodeArg(newNode, "insertBefore");
      var refId = (refNode == null) ? -1 : nodeIdOf(refNode);
      if (refNode != null && refId < 0) { throw new TypeError("Failed to execute 'insertBefore': parameter 2 is not of type 'Node'."); }
      var id = parentOf(this);
      if (id < 0) { return this.insertBefore(newNode, refNode); }
      ensurePreInsertValid(id, cid, refId);
      insertNode(id, cid, refId);
      return newNode;
    });
    def(nodeProto, "replaceChild", function (newNode, oldNode) {
      var nid = requireNodeArg(newNode, "replaceChild"), oid = requireNodeArg(oldNode, "replaceChild");
      var id = parentOf(this);
      if (id < 0) { return this.replaceChild(newNode, oldNode); }
      var pt = __nodeType(id);
      if (pt !== 1 && pt !== 9 && pt !== 11) { hierarchyRequestError(); }
      if (isInclusiveAncestor(nid, id)) { hierarchyRequestError("The new child element contains the parent."); }
      if (__parent(oid) !== id) { notFoundError("The node to be replaced is not a child of this node."); }
      // The replacement must itself be insertable here: not a Document, and (since the parent is an
      // Element) not a DocumentType. Checked before any mutation so a failure leaves the tree intact.
      var nnt = __nodeType(nid);
      if (nnt === 9) { hierarchyRequestError("Nodes of type Document may not be inserted."); }
      if (nnt === 10 && __nodeType(id) !== 9) { hierarchyRequestError("Only a Document may contain a DocumentType."); }
      // Reference child = oldNode's next sibling, unless that's newNode itself (then newNode's next).
      var sibs = __children(id); var idx = sibs.indexOf(oid);
      var ref = (idx >= 0 && idx + 1 < sibs.length) ? sibs[idx + 1] : -1;
      if (ref === nid) {
        var ni = sibs.indexOf(nid);
        ref = (ni >= 0 && ni + 1 < sibs.length) ? sibs[ni + 1] : -1;
      }
      ensurePreInsertValid(id, nid, ref, oid);
      __removeChild(id, oid);
      if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      insertNode(id, nid, ref);
      return oldNode;
    });
    def(childNodeMixin, "remove", function () { var id = nodeOf(this, ELEMENT | CHARACTER_DATA | DOCTYPE); var p = __parent(id); if (p >= 0) { __removeChild(p, id); if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); } } });
    def(parentNodeMixin, "append", function () { parentAppend(nodeOf(this, ELEMENT | FRAGMENT), arguments); });
    def(parentNodeMixin, "prepend", function () { parentPrepend(nodeOf(this, ELEMENT | FRAGMENT), arguments); });
    def(parentNodeMixin, "replaceChildren", function () { parentReplaceChildren(nodeOf(this, ELEMENT | FRAGMENT), arguments); });
    def(childNodeMixin, "before", function () { childBefore(nodeOf(this, ELEMENT | CHARACTER_DATA | DOCTYPE), arguments); });
    def(childNodeMixin, "after", function () { childAfter(nodeOf(this, ELEMENT | CHARACTER_DATA | DOCTYPE), arguments); });
    def(childNodeMixin, "replaceWith", function () { childReplaceWith(nodeOf(this, ELEMENT | CHARACTER_DATA | DOCTYPE), arguments); });
    def(nodeProto, "cloneNode", function (deep) {
      var id = nodeOf(this);
      var nid = __cloneNode(id, !!deep);
      if (nid < 0) { return null; }
      copyNsMetaDeep(id, nid);
      if (globalThis.__scriptCloneState) { globalThis.__scriptCloneState(id, nid); }
      var w = wrap(nid);
      // Route through the canonical-wrapper cache (when the browser-env layer is present) so the
      // clone has a stable identity and full enrichment (style/classList/childNodes === checks).
      return (typeof globalThis.__canonNode === "function") ? globalThis.__canonNode(w) : w;
    });

    def(elementProto, "insertAdjacentElement", function (position, node) {
      var id = nodeOf(this, ELEMENT);
      var pos = String(position == null ? "" : position).toLowerCase();
      if (!node || typeof node.__node !== "number") { return null; }
      var nid = node.__node;
      var p;
      if (pos === "beforebegin") { p = __parent(id); if (p >= 0) { __insertBefore(p, nid, id); } }
      else if (pos === "afterbegin") { var k = __children(id); __insertBefore(id, nid, k.length ? k[0] : -1); }
      else if (pos === "beforeend") { __appendChild(id, nid); }
      else if (pos === "afterend") { p = __parent(id); if (p >= 0) { var sibs = __children(p); var idx = sibs.indexOf(id); var ref = (idx >= 0 && idx + 1 < sibs.length) ? sibs[idx + 1] : -1; __insertBefore(p, nid, ref); } }
      else { throw new globalThis.DOMException("Failed to execute 'insertAdjacentElement': '" + position + "' is not a valid value.", "SyntaxError"); }
      return node;
    });

    def(elementProto, "insertAdjacentHTML", function (position, html) {
      var id = nodeOf(this, ELEMENT);
      var pos = String(position == null ? "" : position).toLowerCase();
      if (pos !== "beforebegin" && pos !== "afterbegin" && pos !== "beforeend" && pos !== "afterend") {
        throw new globalThis.DOMException("Failed to execute 'insertAdjacentHTML': '" + position + "' is not a valid value.", "SyntaxError");
      }
      // Parse the HTML fragment into real nodes via a temp container, then move them.
      var tmp = __createElement("template");
      __setInnerHTML(tmp, html == null ? "" : String(html));
      if (globalThis.__scriptMarkInert) { globalThis.__scriptMarkInert(tmp); }
      var parsed = __children(tmp).slice();
      if (pos === "beforebegin") {
        var p = __parent(id);
        if (p < 0 || __nodeType(p) === 9) { throw new globalThis.DOMException("Cannot insert adjacent to a node with no parent element.", "NoModificationAllowedError"); }
        for (var i = 0; i < parsed.length; i++) { __insertBefore(p, parsed[i], id); }
      } else if (pos === "afterbegin") {
        var k = __children(id); var ref = k.length ? k[0] : -1;
        for (var i = 0; i < parsed.length; i++) { __insertBefore(id, parsed[i], ref); }
      } else if (pos === "beforeend") {
        for (var i = 0; i < parsed.length; i++) { __appendChild(id, parsed[i]); }
      } else { // afterend
        var p2 = __parent(id);
        if (p2 < 0 || __nodeType(p2) === 9) { throw new globalThis.DOMException("Cannot insert adjacent to a node with no parent element.", "NoModificationAllowedError"); }
        var sibs = __children(p2); var idx = sibs.indexOf(id);
        var ref2 = (idx >= 0 && idx + 1 < sibs.length) ? sibs[idx + 1] : -1;
        for (var i = 0; i < parsed.length; i++) { __insertBefore(p2, parsed[i], ref2); }
      }
    });

    def(elementProto, "insertAdjacentText", function (position, text) {
      var el = this; nodeOf(el, ELEMENT);
      var t = document.createTextNode(text == null ? "" : String(text));
      return el.insertAdjacentElement(position, t);
    });

    def(nodeProto, "compareDocumentPosition", function (other) {
      var id = nodeOf(this);
      if (!other || typeof other.__node !== "number") {
        throw new TypeError("Failed to execute 'compareDocumentPosition' on 'Node': parameter 1 is not of type 'Node'.");
      }
      return __cmpDocPos(id, other.__node);
    });

    def(elementProto, "getElementsByTagName", function (tag) {
      var id = nodeOf(this, ELEMENT);
      var qn = String(tag);
      return globalThis.__makeHTMLCollection(function () {
        return tagIds(id, qn);
      });
    });
    def(elementProto, "getElementsByTagNameNS", function (ns, localName) {
      var id = nodeOf(this, ELEMENT);
      var n = ns === "*" ? "*" : (ns == null || ns === "" ? null : String(ns));
      var ln = (localName === "*" || localName == null) ? "*" : String(localName);
      return globalThis.__makeHTMLCollection(function () {
        return descendantIds(id, function (eid) { return matchesTagNameNS(eid, n, ln); });
      });
    });
    def(elementProto, "getElementsByClassName", function (cls) {
      var id = nodeOf(this, ELEMENT);
      // Scope getElementsByClassName by filtering the global result to descendants of `id`.
      var classNames = String(cls);
      return globalThis.__makeHTMLCollection(function () {
        var all = __getElementsByClassName(classNames);
        var out = [];
        for (var i = 0; i < all.length; i++) {
          var cur = __parent(all[i]); var isDesc = false;
          while (cur >= 0) { if (cur === id) { isDesc = true; break; } cur = __parent(cur); }
          if (isDesc) { out.push(wrap(all[i])); }
        }
        return out;
      });
    });

    def(elementProto, "closest", function (sel) {
      var id = nodeOf(this, ELEMENT);
      var cur = id;
      while (cur >= 0) {
        var w = wrap(cur);
        // Only element ancestors have `matches`; skip text/document nodes (walking past them).
        if (w && typeof w.matches === "function" && w.matches(sel)) { return w; }
        cur = __parent(cur);
      }
      return null;
    });

    // Navigation accessors. Identity-stable lookup for related nodes: __nodeFor returns the CANONICAL (cached) wrapper,
    // so node.parentNode / childNodes[i] / firstChild / siblings are === across repeated accesses
    // and === the wrapper other code holds for the same node. Plain wrap() mints a fresh object
    // each call, which breaks identity comparisons — e.g. the WPT idiom
    // `while (node.parentNode.childNodes[i] != node) i++` never matches and spins forever.
    function nf(x) { if (typeof x !== "number" || x < 0) { return null; } return globalThis.__nodeFor ? globalThis.__nodeFor(x) : wrap(x); }
    function childList(id, elementsOnly) {
      var kids = __children(id); var out = [];
      for (var i = 0; i < kids.length; i++) {
        if (!elementsOnly || __nodeType(kids[i]) === 1) { out.push(nf(kids[i])); }
      }
      return out;
    }
    Object.defineProperty(parentNodeMixin, "children", { get: function () {
      var id = nodeOf(this, ELEMENT | FRAGMENT), state = stateOf(this);
      return state.children || (state.children = globalThis.__makeHTMLCollection(function () { return childList(id, true); }));
    }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "childNodes", { get: function () {
      var id = nodeOf(this), state = stateOf(this);
      return state.childNodes || (state.childNodes = globalThis.__makeNodeList(function () { return childList(id, false); }, true));
    }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "parentNode", { get: function () { var id = localNodeOf(this); if (id < 0) { return this.parentNode; } return nf(__parent(id)); }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "parentElement", { get: function () { var id = nodeOf(this); var p = __parent(id); return (p >= 0 && __nodeType(p) === 1) ? nf(p) : null; }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "firstChild", { get: function () { var id = localNodeOf(this); if (id < 0) { return this.firstChild; } var k = __children(id); return k.length ? nf(k[0]) : null; }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "lastChild", { get: function () { var id = localNodeOf(this); if (id < 0) { return this.lastChild; } var k = __children(id); return k.length ? nf(k[k.length - 1]) : null; }, enumerable: true, configurable: true });
    Object.defineProperty(parentNodeMixin, "firstElementChild", { get: function () { var id = nodeOf(this, ELEMENT | FRAGMENT); var c = childList(id, true); return c.length ? c[0] : null; }, enumerable: true, configurable: true });
    Object.defineProperty(parentNodeMixin, "lastElementChild", { get: function () { var id = nodeOf(this, ELEMENT | FRAGMENT); var c = childList(id, true); return c.length ? c[c.length - 1] : null; }, enumerable: true, configurable: true });
    Object.defineProperty(parentNodeMixin, "childElementCount", { get: function () { var id = nodeOf(this, ELEMENT | FRAGMENT); var k = __children(id), n = 0; for (var i = 0; i < k.length; i++) { if (__nodeType(k[i]) === 1) { n++; } } return n; }, enumerable: true, configurable: true });

    function sibling(id, next, elementOnly) {
      var p = __parent(id); if (p < 0) { return null; }
      var sibs = __children(p);
      var idx = sibs.indexOf(id); if (idx < 0) { return null; }
      var i = idx;
      while (true) {
        if (next) { i++; if (i >= sibs.length) { return null; } }
        else { i--; if (i < 0) { return null; } }
        if (!elementOnly || __nodeType(sibs[i]) === 1) { return nf(sibs[i]); }
      }
    }
    Object.defineProperty(nodeProto, "nextSibling", { get: function () { var id = localNodeOf(this); return id < 0 ? this.nextSibling : sibling(id, true, false); }, enumerable: true, configurable: true });
    Object.defineProperty(nodeProto, "previousSibling", { get: function () { var id = localNodeOf(this); return id < 0 ? this.previousSibling : sibling(id, false, false); }, enumerable: true, configurable: true });
    Object.defineProperty(siblingMixin, "nextElementSibling", { get: function () { return sibling(nodeOf(this, ELEMENT | CHARACTER_DATA), true, true); }, enumerable: true, configurable: true });
    Object.defineProperty(siblingMixin, "previousElementSibling", { get: function () { return sibling(nodeOf(this, ELEMENT | CHARACTER_DATA), false, true); }, enumerable: true, configurable: true });

    // Namespace lookup mixin (Node). DocumentType/PI/DocumentFragment wrappers also get these.
    def(nodeProto, "lookupNamespaceURI", function (prefix) { return nodeLookupNamespaceURI(nodeOf(this), prefix); });
    def(nodeProto, "lookupPrefix", function (ns) { return nodeLookupPrefix(nodeOf(this), ns); });
    def(nodeProto, "isDefaultNamespace", function (ns) { return nodeIsDefaultNamespace(nodeOf(this), ns); });

    function mixInto(protos, mixin) {
      Object.getOwnPropertyNames(mixin).forEach(function (name) {
        var descriptor = Object.getOwnPropertyDescriptor(mixin, name);
        protos.forEach(function (proto) { Object.defineProperty(proto, name, descriptor); });
      });
    }
    mixInto([elementProto, piProto], attributeMixin);
    mixInto([elementProto, fragmentProto], parentNodeMixin);
    mixInto([elementProto, characterDataProto, doctypeProto], childNodeMixin);
    mixInto([elementProto, characterDataProto], siblingMixin);
    return { 1: elementProto, 3: textProto, 4: textProto, 7: piProto, 8: commentProto, 9: nodeProto, 10: doctypeProto, 11: fragmentProto };
  })();

  // A node's hidden state. It says what the node is, whatever script does to the wrapper, and holds
  // what members create on first use. Unlike an own property, that also works once script has made
  // the wrapper non-extensible. browser_env.js narrows `iface` to the element's own interface.
  //
  // While its node is in a tree that script can reach, a wrapper has to outlive the last script
  // reference to it, because expandos live on it. The engine frees an acyclic object as soon as its
  // reference count drops to zero, so `wrapper` makes a cycle: then only the collector can free the
  // wrapper, and it asks the host which trees are still reachable (install_dom_primitives).
  function nodeState(wrapper, id, type) {
    return { __proto__: null, realm: __nodeRealmToken, id: id, type: type,
      iface: wrapperPrototypes[type] || wrapperPrototypes[9], wrapper: wrapper };
  }
  // Make `obj` the wrapper of node `id`. Script sees `wrapper`, which is `obj` or a proxy for it.
  function initializeNode(obj, id, wrapper) {
    def(obj, NODE, id);
    def(obj, "__nodeRealmToken", __nodeRealmToken);
    def(obj, "__nodeState", nodeState(wrapper, id, __nodeType(id)));
  }
  // The state of a member's receiver. Nodes not made by wrap (see localNodeOf) get theirs here.
  function stateOf(self) {
    if (!self.__nodeState) { def(self, "__nodeState", nodeState(self, localNodeOf(self), __nodeType(self[NODE]))); }
    return self.__nodeState;
  }
  def(globalThis, "__nodeStateOf", stateOf);

  // Collection scans often inspect nodeType and look for expandos on thousands of
  // otherwise untouched elements. Learn the interface's own keys once per HTML
  // tag. Keep only the keys and prototype, never a reference to the sample node.
  var collectionHandlers = Object.create(null);
  var pendingWrapper = Symbol("pending wrapper");
  function collectionElement(id) {
    var tag = __collectionEntry(id);
    if (typeof tag !== "string") { return tag || wrap(id); }
    if (!globalThis.__enrichElement || __nsMeta[id]) { return wrap(id); }
    var entry = collectionHandlers[tag];
    if (!entry) {
      var sample = wrap(id);
      collectionHandlers[tag] = deferredHandler(Object.getOwnPropertyNames(sample), Object.getPrototypeOf(sample));
      return sample;
    }
    var target = { __node: id, __nodeRealmToken: __nodeRealmToken, [pendingWrapper]: true };
    var proxy = new Proxy(target, entry);
    __cacheNode(id, proxy);
    return proxy;
  }
  function deferredHandler(keys, proto) {
    var names = Object.create(null);
    for (var i = 0; i < keys.length; i++) { names[keys[i]] = true; }
    function ready(obj) {
      if (obj[pendingWrapper]) {
        var proxy = __cachedNode(obj[NODE]);
        delete obj[pendingWrapper];
        Object.setPrototypeOf(obj, proto);
        initializeNode(obj, obj[NODE], proxy);
        globalThis.__enrichElement(proxy);
      }
      return obj;
    }
    return {
      get: function (obj, key, receiver) {
        if (obj[pendingWrapper]) {
          if (key === "nodeType") { return 1; }
          if (key === NODE || key === "__nodeRealmToken") { return obj[key]; }
          if (typeof key === "string" && !names[key] && !(key in proto) &&
              !key.startsWith("on") && !key.startsWith("__")) { return undefined; }
          ready(obj);
        }
        return Reflect.get(obj, key, receiver);
      },
      set: function (obj, key, value, receiver) { return Reflect.set(ready(obj), key, value, receiver); },
      has: function (obj, key) { return key in ready(obj); },
      ownKeys: function (obj) { return Reflect.ownKeys(ready(obj)); },
      getOwnPropertyDescriptor: function (obj, key) { return Reflect.getOwnPropertyDescriptor(ready(obj), key); },
      defineProperty: function (obj, key, desc) { return Reflect.defineProperty(ready(obj), key, desc); },
      deleteProperty: function (obj, key) { return Reflect.deleteProperty(ready(obj), key); },
      getPrototypeOf: function (obj) { return obj[pendingWrapper] ? proto : Reflect.getPrototypeOf(obj); },
      setPrototypeOf: function (obj, next) { return Reflect.setPrototypeOf(ready(obj), next); },
      preventExtensions: function (obj) { return Reflect.preventExtensions(ready(obj)); }
    };
  }

  function wrap(id) {
    if (typeof id !== "number" || id < 0) { return null; }
    // Reuse a live wrapper: node identity depends on it.
    if (globalThis.__cachedNode) {
      var cached = globalThis.__cachedNode(id);
      if (cached) { return cached; }
    }
    var el = Object.create(wrapperPrototypes[__nodeType(id)] || wrapperPrototypes[9]);
    initializeNode(el, id, el);

    // Return the CANONICAL wrapper for this node so identity is stable: every wrap(id) — whether
    // from createElement, a traversal getter, or __nodeFor — yields the same object for one node.
    // Without this each call mints a distinct object, breaking `===` and the WPT identity loops
    // (`while (node.parentNode.childNodes[i] != node) i++`). canon caches before enriching, so the
    // re-entrant lookup during enrichment is safe. Guarded because __canonNode (and its cache) is
    // installed after wrap is defined; the few wraps before then are re-canonicalized on next access.
    return globalThis.__canonNode ? globalThis.__canonNode(el) : el;
  }
  def(globalThis, "__wrapNode", wrap);

  // --- document --------------------------------------------------------------------------------
  var document = {};
  initializeNode(document, 0, document);
  def(document, "getElementById", function (idStr) {
    var name = String(idStr);
    if (!globalThis.__shadowRootIds) { var id = __getElementById(name); return id >= 0 ? wrap(id) : null; }
    var nodes = collectDescendants(0, function (id) { return __getAttr(id, "id") === name; });
    return name && nodes.length ? nodes[0] : null;
  });
  def(document, "getElementsByTagName", function (tag) {
    var qn = String(tag);
    return globalThis.__makeHTMLCollection(function () {
      return tagIds(0, qn);
    });
  });
  def(document, "getElementsByClassName", function (cls) {
    var classNames = String(cls);
    return globalThis.__makeHTMLCollection(function () { return treeScoped(__getElementsByClassName(classNames), 0).map(wrap); });
  });
  def(globalThis, "__installSubtreeQueries", function (proto, type) {
    function query(root, args) {
      if (!root || typeof root.__node !== "number" || __nodeType(root.__node) !== type) {
        throw new TypeError("Illegal invocation");
      }
      if (!args.length) { throw new TypeError("Missing required selector argument"); }
      // Template contents have a fragment identity but store children on the template.
      var id = type === 11 && typeof root.__templateSource === "number" ? root.__templateSource : root.__node;
      return treeScoped(__querySelectorAllWithin(id, String(args[0])), id);
    }
    def(proto, "querySelector", function querySelector(sel) {
      var ids = query(this, arguments);
      return ids.length ? wrap(ids[0]) : null;
    });
    def(proto, "querySelectorAll", function querySelectorAll(sel) {
      var ids = query(this, arguments);
      return globalThis.__makeNodeList(function () { return ids.map(wrap); }, false);
    });
  });
  // Shadow roots share the layout arena, but DOM queries stop at their boundary.
  function treeScoped(ids, scope) {
    var roots = globalThis.__shadowRootIds;
    if (!roots) { return ids; }
    return ids.filter(function (id) {
      for (var p = id; p >= 0 && p !== scope; p = __parent(p)) {
        if (roots[p]) { return false; }
      }
      return true;
    });
  }
  def(document, "querySelector", function (sel) { var r = treeScoped(__querySelectorAll(String(sel)), 0); return r.length ? wrap(r[0]) : null; });
  def(document, "querySelectorAll", function (sel) {
    var ids = treeScoped(__querySelectorAll(String(sel)), 0);
    return globalThis.__makeNodeList(function () { return ids.map(wrap); }, false);
  });
  function documentCollection(predicate) {
    return globalThis.__makeHTMLCollection(function () { return collectDescendants(0, predicate); });
  }
  function collectionProperty(name, collection) {
    Object.defineProperty(document, name, {
      get: function () { return collection; }, enumerable: true, configurable: true
    });
  }
  collectionProperty("images", documentCollection(function (id) { return __tag(id) === "img"; }));
  var embedsCollection = documentCollection(function (id) { return __tag(id) === "embed"; });
  collectionProperty("embeds", embedsCollection);
  collectionProperty("plugins", embedsCollection);
  collectionProperty("links", documentCollection(function (id) {
    var tag = __tag(id);
    return (tag === "a" || tag === "area") && __getAttr(id, "href") !== null;
  }));
  collectionProperty("forms", documentCollection(function (id) { return __tag(id) === "form"; }));
  collectionProperty("scripts", documentCollection(function (id) { return __tag(id) === "script"; }));
  collectionProperty("anchors", documentCollection(function (id) {
    return __tag(id) === "a" && __getAttr(id, "name") !== null;
  }));
  collectionProperty("applets", documentCollection(function (id) { return __tag(id) === "applet"; }));
  // document.open(): replace the document's content so subsequent write() builds a fresh tree. It does
  // NOT navigate — the Document, its URL, and its navigation-timing entry are unchanged — so we only
  // reset the node tree (recreating <head>/<body> as write() targets) and return the document.
  def(document, "open", function () {
    try {
      var de = document.documentElement;
      if (de) {
        while (de.firstChild) { de.removeChild(de.firstChild); }
        de.appendChild(document.createElement("head"));
        de.appendChild(document.createElement("body"));
      }
    } catch (e) {}
    return document;
  });
  def(document, "close", function () {});
  // Preserve the active script's insertion point across repeated/nested writes.
  // Without an active parser script, fall back to appending to the body.
  def(document, "write", function () {
    var html = "";
    for (var i = 0; i < arguments.length; i++) { html += String(arguments[i]); }
    var point = globalThis.__scriptInsertionPoint && globalThis.__scriptInsertionPoint();
    var target = point ? point.parent : document.body || document.documentElement;
    if (!target) { return; }
    var tmp = document.createElement("div");
    tmp.innerHTML = html;
    if (globalThis.__scriptAllowWritten) { globalThis.__scriptAllowWritten(tmp.__node); }
    var kids = [];
    var cn = tmp.childNodes;
    for (var k = 0; k < cn.length; k++) { kids.push(cn[k]); }
    for (var j = 0; j < kids.length; j++) { target.insertBefore(kids[j], point ? point.before : null); }
  });
  def(document, "writeln", function () {
    var a = Array.prototype.slice.call(arguments);
    a.push("\n");
    document.write.apply(document, a);
  });
  def(document, "createElement", function (tag) {
    // HTML document: validate the name as an XML Name, then ASCII-lowercase it. namespaceURI is the
    // HTML namespace, prefix null, localName the lowercased name, tagName the uppercased localName.
    var name = String(tag);
    // createElement validates the name as an XML Name (colons permitted), without splitting it
    // into prefix/localName. HTML documents then ASCII-lowercase the whole name.
    if (!isValidNameImpl(name, true)) { invalidCharacterError(); }
    var local = asciiLower(name);
    var id = __createElement(local);
    __nsMeta[id] = { namespaceURI: HTML_NS, prefix: null, localName: local, qualifiedName: local, isHTML: true };
    return wrap(id);
  });
  def(document, "createElementNS", function (ns, qualifiedName) {
    var ex = validateAndExtract(ns, qualifiedName);
    var isHTML = ex.namespace === HTML_NS;
    // The arena tag is the local name (lowercased only when HTML, to match parser behaviour).
    var arenaTag = isHTML ? asciiLower(ex.localName) : ex.localName;
    var id = __createElement(arenaTag);
    __nsMeta[id] = {
      namespaceURI: ex.namespace,
      prefix: ex.prefix,
      localName: ex.localName,
      qualifiedName: String(qualifiedName),
      isHTML: isHTML
    };
    return wrap(id);
  });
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
  def(globalThis, "__cloneAttr", function (attr) {
    return makeAttrNode(attr.namespaceURI, attr.prefix, attr.localName, attr.name, attr.value);
  });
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
  // createDocumentType: validate the qualified name (QName), then build a real DocumentType arena
  // node. Per spec a bad name is an InvalidCharacterError; a bad prefix split is a NamespaceError.
  def(globalThis, "__createDocumentTypeNode", function (qualifiedName, publicId, systemId) {
    var qn = String(qualifiedName);
    // createDocumentType's "validate" step only checks the QName matches the (lenient) Name
    // production. Per the behaviour browsers/WPT implement, every codepoint must be a NameChar:
    // any non-whitespace, non-'>' character is accepted mid-name (colons included), and the empty
    // string is allowed. A '>' or ASCII whitespace anywhere => InvalidCharacterError.
    for (var i = 0; i < qn.length; i++) {
      var cc = qn.charCodeAt(i);
      if (cc === 0x3E || cc === 0x20 || cc === 0x09 || cc === 0x0A || cc === 0x0C || cc === 0x0D) {
        invalidCharacterError();
      }
    }
    var nid = __createDocumentType(qn, publicId == null ? "" : String(publicId), systemId == null ? "" : String(systemId));
    return wrap(nid);
  });
  def(globalThis, "__validateAndExtractName", validateAndExtract);
  def(globalThis, "__invalidCharacterError", invalidCharacterError);
  // Create an element carrying explicit namespace metadata (used by XML-flavoured documents from
  // document.implementation.createDocument, whose createElement does NOT lowercase or assign the
  // HTML namespace). htmlNs => HTML-namespace semantics (lowercase + uppercase tagName).
  def(globalThis, "__createElementWithNs", function (namespaceURI, name) {
    var nm = String(name);
    if (!isValidNameImpl(nm, true)) { invalidCharacterError(); }
    var isHtml = namespaceURI === HTML_NS;
    var local = isHtml ? asciiLower(nm) : nm;
    var id = __createElement(local);
    __nsMeta[id] = {
      namespaceURI: (namespaceURI === undefined || namespaceURI === null || namespaceURI === "") ? null : String(namespaceURI),
      prefix: null, localName: local, qualifiedName: local, isHTML: isHtml
    };
    return wrap(id);
  });
  // Like __createElementWithNs, but NEVER ASCII-lowercases the name — the createElement steps for an
  // *XML* document (e.g. one from document.implementation.createDocument) preserve case even when the
  // element lands in the HTML namespace (an application/xhtml+xml document). namespaceURI is set as
  // given (the empty string and null both map to the null namespace).
  def(globalThis, "__createElementCasePreserving", function (namespaceURI, name) {
    var nm = String(name);
    if (!isValidNameImpl(nm, true)) { invalidCharacterError(); }
    var ns = (namespaceURI === undefined || namespaceURI === null || namespaceURI === "") ? null : String(namespaceURI);
    var id = __createElement(nm);
    __nsMeta[id] = {
      namespaceURI: ns, prefix: null, localName: nm, qualifiedName: nm, isHTML: ns === HTML_NS
    };
    return wrap(id);
  });
  // getElementsByTagNameNS(namespace, localName): live descendant collection matching namespace
  // (or "*") and localName (or "*").
  def(document, "getElementsByTagNameNS", function (namespace, localName) {
    var ns = namespace === "*" ? "*" : (namespace == null || namespace === "" ? null : String(namespace));
    var ln = (localName === "*" || localName == null) ? "*" : String(localName);
    return globalThis.__makeHTMLCollection(function () {
      return descendantIds(0, function (eid) { return matchesTagNameNS(eid, ns, ln); });
    });
  });
  // adoptNode(node): change `node`'s owner document to this document, first removing it from its
  // current parent. This engine keeps every node in one arena with no per-document ownership, so the
  // observable effect is the detach; the node (with its subtree and references) is returned as-is.
  def(document, "adoptNode", function (node) {
    if (node == null) { return node; }
    if (node.nodeType === 9) {
      throw new globalThis.DOMException("Cannot adopt a document node.", "NotSupportedError");
    }
    var nid = (typeof node.__node === "number") ? node.__node : -1;
    if (nid >= 0) { var p = __parent(nid); if (p >= 0) { __removeChild(p, nid); } }
    return node;
  });
  // Rebuild a node from another Lumen browsing-context realm in this realm's DOM arena. Attribute and
  // child access happens through the foreign wrapper, while every factory call creates a local node.
  function importForeignNode(node, deep) {
    if (!node || typeof node.nodeType !== "number") {
      throw new TypeError("Failed to execute 'importNode' on 'Document': parameter 1 is not of type 'Node'.");
    }
    var type = node.nodeType, copy;
    if (type === 1) {
      var localName = node.localName || node.nodeName || node.tagName || "div";
      var qualifiedName = node.prefix ? (node.prefix + ":" + localName) : localName;
      copy = document.createElementNS
        ? document.createElementNS(node.namespaceURI == null ? null : node.namespaceURI, qualifiedName)
        : document.createElement(qualifiedName);
      var attrs = node.attributes;
      if (attrs) {
        for (var ai = 0; ai < attrs.length; ai++) {
          var attr = attrs.item ? attrs.item(ai) : attrs[ai];
          if (!attr) { continue; }
          if (attr.namespaceURI != null && copy.setAttributeNS) {
            copy.setAttributeNS(attr.namespaceURI, attr.name, attr.value);
          } else if (copy.setAttribute) {
            copy.setAttribute(attr.name, attr.value);
          }
        }
      }
    } else if (type === 3) {
      copy = document.createTextNode(node.data == null ? "" : node.data);
    } else if (type === 8) {
      copy = document.createComment(node.data == null ? "" : node.data);
    } else if (type === 11) {
      copy = document.createDocumentFragment();
    } else if (type === 10) {
      copy = document.implementation.createDocumentType(
        node.name || "html", node.publicId || "", node.systemId || ""
      );
    } else if (type === 7 && document.createProcessingInstruction) {
      copy = document.createProcessingInstruction(node.target || node.nodeName, node.data || "");
    } else {
      throw new globalThis.DOMException("The node type is not supported.", "NotSupportedError");
    }
    if (deep && type === 1 && typeof node.innerHTML === "string" && "innerHTML" in copy) {
      // String-valued accessors cross Lumen realms reliably even when object-valued navigation
      // accessors do not. Parsing the foreign element's contents preserves its complete subtree.
      copy.innerHTML = node.innerHTML;
    } else if (deep) {
      // Cross-context NodeList proxies can report an empty length even when navigation accessors
      // expose the subtree. Walk the sibling chain, snapshotting `nextSibling` before insertion.
      var child = node.firstChild;
      while (child) {
        var next = child.nextSibling;
        copy.appendChild(importForeignNode(child, true));
        child = next;
      }
    }
    return copy;
  }
  def(globalThis, "__importForeignNode", importForeignNode);
  // importNode(node, deep): return a clone belonging to this document. Same-realm nodes use the
  // native arena clone; foreign iframe nodes are serialized into this realm first.
  def(document, "importNode", function (node, deep) {
    if (node && node.__nodeRealmToken && node.__nodeRealmToken !== __nodeRealmToken) {
      return importForeignNode(node, !!deep);
    }
    if (node == null || typeof node.cloneNode !== "function") { return node; }
    return node.cloneNode(!!deep);
  });
  // Node-id-keyed attribute helpers the browser-env bootstrap uses for style/classList/dataset.
  def(document, "__getAttr", function (node, name) { return __getAttr(node, String(name)); });
  def(document, "__setAttr", function (node, name, value) { __setAttr(node, String(name), value == null ? "" : String(value)); });
  def(document, "__removeAttr", function (node, name) { __removeAttr(node, String(name)); });

  Object.defineProperty(document, "title", {
    get: function () { return __titleText(); },
    set: function (v) {
      var head = __headId();
      var t = -1;
      var all = __getElementsByTagName("title");
      if (all.length) { t = all[0]; }
      if (t < 0) {
        t = __createElement("title");
        var parent = head >= 0 ? head : __documentElementId();
        if (parent >= 0) { __appendChild(parent, t); }
      }
      if (t >= 0) { __setTextContent(t, v == null ? "" : String(v)); }
    },
    enumerable: true, configurable: true
  });
  // Document namespace lookup delegates to the document element (node id 0 is the Document root).
  def(document, "lookupNamespaceURI", function (prefix) { return nodeLookupNamespaceURI(0, prefix); });
  def(document, "lookupPrefix", function (ns) { return nodeLookupPrefix(0, ns); });
  def(document, "isDefaultNamespace", function (ns) { return nodeIsDefaultNamespace(0, ns); });
  // document.doctype: the first DocumentType child of the document root (node id 0), or null.
  Object.defineProperty(document, "doctype", {
    get: function () {
      var kids = __children(0);
      // Return the CANONICAL wrapper, not a fresh wrap(): otherwise document.doctype mints a new
      // object on every access, so it never === the doctype in document.childNodes and its
      // .parentNode is unstable. Identity-sensitive callers then loop forever (e.g. WPT common.js
      // `indexOf`: `while (node != node.parentNode.childNodes[i]) i++`).
      for (var i = 0; i < kids.length; i++) {
        if (__nodeType(kids[i]) === 10) {
          var dt = wrap(kids[i]);
          try { dt = globalThis.__canonNode(dt); } catch (e) {}
          return dt;
        }
      }
      return null;
    },
    enumerable: true, configurable: true
  });
  def(document, "createProcessingInstruction", function (target, data) {
    var t = String(target);
    if (!isValidNameImpl(t, true)) { invalidCharacterError(); }
    if (String(data).indexOf("?>") >= 0) {
      throw new globalThis.DOMException("The data must not contain '?>'.", "InvalidCharacterError");
    }
    var __pi = wrap(__createProcessingInstruction(t, String(data)));
    // Canonicalize (cache the wrapper) so navigation preserves node identity.
    try { __pi = globalThis.__canonNode(__pi); } catch (e) {}
    return __pi;
  });
  def(document, "createDocumentType", function (qualifiedName, publicId, systemId) {
    return globalThis.__createDocumentTypeNode(String(qualifiedName),
      publicId == null ? "" : String(publicId), systemId == null ? "" : String(systemId));
  });
  Object.defineProperty(document, "body", { get: function () { var n = __bodyId(); return n >= 0 ? wrap(n) : null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "documentElement", { get: function () { var n = __documentElementId(); return n >= 0 ? wrap(n) : null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "head", { get: function () { var n = __headId(); return n >= 0 ? wrap(n) : null; }, enumerable: true, configurable: true });
  // Live child accessors over the arena document node (id 0). Canonicalize via __nodeFor so identity
  // checks (e.g. WPT common.js `indexOf`: `while (node != node.parentNode.childNodes[i]) i++`) hold.
  function __docKidFor(cid) { return (typeof globalThis.__nodeFor === "function") ? globalThis.__nodeFor(cid) : wrap(cid); }
  Object.defineProperty(document, "childNodes", { get: function () { var ids = __children(0), a = []; for (var i = 0; i < ids.length; i++) { a.push(__docKidFor(ids[i])); } return a; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "firstChild", { get: function () { var ids = __children(0); return ids.length ? __docKidFor(ids[0]) : null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "lastChild", { get: function () { var ids = __children(0); return ids.length ? __docKidFor(ids[ids.length - 1]) : null; }, enumerable: true, configurable: true });
  // A Document has no parent, siblings, or owner document (all null, never undefined — WPT helpers
  // compare strictly against null, e.g. `if (node.parentNode === null)`).
  Object.defineProperty(document, "parentNode", { get: function () { return null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "parentElement", { get: function () { return null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "previousSibling", { get: function () { return null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "nextSibling", { get: function () { return null; }, enumerable: true, configurable: true });
  Object.defineProperty(document, "ownerDocument", { get: function () { return null; }, enumerable: true, configurable: true });
  def(document, "nodeType", 9);
  // A Document's textContent / nodeValue are null (it's not CharacterData or an Element).
  Object.defineProperty(document, "textContent", { get: function () { return null; }, set: function () {}, enumerable: true, configurable: true });
  Object.defineProperty(document, "nodeValue", { get: function () { return null; }, set: function () {}, enumerable: true, configurable: true });

  // document.styleSheets: a StyleSheetList of the CSSStyleSheet objects for each <style> and
  // <link rel=stylesheet> element, in document order. Each entry is the element's own `.sheet`
  // (SameObject), so `styleSheets[i] === el.sheet`.
  // The current document.styleSheets entries: each <style>/<link rel=stylesheet>'s `.sheet`, in
  // tree order (excluding the adopted-sheets mirror and disabled links).
  function __collectDocSheets() {
    var els = document.querySelectorAll("style, link");
    var sheets = [];
    for (var i = 0; i < els.length; i++) {
      var el = els[i];
      var tag = (el.tagName || "").toLowerCase();
      if (el.getAttribute && el.getAttribute("data-adopted-stylesheets") != null) { continue; }
      if (tag === "link") {
        var rel = (el.getAttribute && el.getAttribute("rel") || "").toLowerCase();
        if (rel.split(/\s+/).indexOf("stylesheet") < 0) { continue; }
      }
      if (el.__sheetDisabled || (el.getAttribute && el.getAttribute("disabled") != null && tag === "link")) { continue; }
      try { var s = el.sheet; if (s) { sheets.push(s); } } catch (e) {}
    }
    return sheets;
  }
  // document.styleSheets is a LIVE StyleSheetList: a single object whose length / indexing / item /
  // iteration all re-read the DOM, so a captured reference reflects added/removed sheets (CSSOM).
  var __docSheetList = Object.create((globalThis.StyleSheetList && globalThis.StyleSheetList.prototype) || Object.prototype);
  Object.defineProperty(__docSheetList, "length", { get: function () { return __collectDocSheets().length; }, enumerable: false, configurable: true });
  __docSheetList.item = function (n) { var s = __collectDocSheets(); n = n >>> 0; return n < s.length ? s[n] : null; };
  try {
    __docSheetList[Symbol.iterator] = function () {
      var s = __collectDocSheets(), i = 0;
      var it = { next: function () { return i < s.length ? { value: s[i++], done: false } : { value: undefined, done: true }; } };
      it[Symbol.iterator] = function () { return this; };
      return it;
    };
  } catch (e) {}
  var __docSheetListProxy = new Proxy(__docSheetList, {
    get: function (t, p) {
      // Indexed getter: out-of-range returns `undefined` (WebIDL), unlike item() which returns null.
      if (typeof p === "string" && /^[0-9]+$/.test(p)) { var s = __collectDocSheets(); var n = Number(p); return n < s.length ? s[n] : undefined; }
      return t[p];
    },
    has: function (t, p) {
      if (typeof p === "string" && /^[0-9]+$/.test(p)) { return Number(p) < t.length; }
      return p in t;
    }
  });
  Object.defineProperty(document, "styleSheets", {
    get: function () { return __docSheetListProxy; },
    enumerable: true, configurable: true
  });

  var documentNamedCache = Object.create(null);
  var documentNamedInstalled = Object.create(null);
  var documentNamesVersion = -1;
  def(globalThis, "__documentNamedInvalidate", function () {
    // Only named iframe, embed, form, img and object elements matter here. The arena counts the
    // changes that involve one, so every other change skips this scan of the whole document.
    var version = __documentNamesVersion();
    if (version === documentNamesVersion) { return; }
    documentNamesVersion = version;
    documentNamedCache = Object.create(null);
    for (var name in documentNamedInstalled) {
      try {
        var desc = Object.getOwnPropertyDescriptor(document, name);
        if (desc && desc.get && desc.get.__documentNamedGetter) { delete document[name]; }
      } catch (e) {}
    }
    documentNamedInstalled = Object.create(null);
    installDocumentNamedProperties();
  });
  function documentNamedItems(name) {
    var out = [];
    var key = String(name);
    if (!key) { return out; }
    if (Object.prototype.hasOwnProperty.call(documentNamedCache, key)) {
      return documentNamedCache[key].slice();
    }
    function visit(nid) {
      var kids = __children(nid);
      for (var i = 0; i < kids.length; i++) {
        var kid = kids[i];
        if (__nodeType(kid) === 1) {
          var tag = __tag(kid);
          var attrName = __getAttr(kid, "name");
          var attrId = __getAttr(kid, "id");
          var nameMatches = attrName === key;
          var idMatches = attrId === key;
          if ((tag === "iframe" && nameMatches) ||
              ((tag === "embed" || tag === "form" || tag === "img" || tag === "object") &&
               (nameMatches || idMatches))) {
            out.push(wrap(kid));
          }
        }
        visit(kid);
      }
    }
    visit(0);
    documentNamedCache[key] = out;
    return out.slice();
  }
  function canBeDocumentNamedProperty(prop) {
    return typeof prop === "string" && prop.length > 0 && prop.slice(0, 2) !== "__";
  }
  function documentNamedValue(name) {
    var items = documentNamedItems(name);
    if (!items.length) { return undefined; }
    if (items.length === 1) {
      var one = items[0];
      if (one && one.tagName && String(one.tagName).toLowerCase() === "iframe") {
        return one.contentWindow;
      }
      return one;
    }
    return globalThis.__makeHTMLCollection(function () { return documentNamedItems(name); });
  }
  function documentSupportedNames() {
    var names = [];
    var seen = Object.create(null);
    function add(name) {
      if (name && !seen[name]) { names.push(name); seen[name] = true; }
    }
    function visit(nid) {
      var kids = __children(nid);
      for (var i = 0; i < kids.length; i++) {
        var kid = kids[i];
        if (__nodeType(kid) === 1) {
          var tag = __tag(kid);
          if (tag === "iframe") {
            add(__getAttr(kid, "name"));
          } else if (tag === "embed" || tag === "form" || tag === "img" || tag === "object") {
            add(__getAttr(kid, "name"));
            add(__getAttr(kid, "id"));
          }
        }
        visit(kid);
      }
    }
    visit(0);
    return names;
  }
  function installDocumentNamedProperties() {
    var names = documentSupportedNames();
    for (var i = 0; i < names.length; i++) {
      var name = names[i];
      if (!canBeDocumentNamedProperty(name) || name in document) { continue; }
      (function (key) {
        var getter = function () { return documentNamedValue(key); };
        getter.__documentNamedGetter = true;
        try {
          Object.defineProperty(document, key, {
            get: getter,
            enumerable: false,
            configurable: true
          });
          documentNamedInstalled[key] = true;
        } catch (e) {}
      })(name);
    }
  }
  installDocumentNamedProperties();

  globalThis.document = document;
})();
