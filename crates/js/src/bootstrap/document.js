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
  function hierarchyRequestError(msg) {
    throw new globalThis.DOMException(msg || "The operation would yield an incorrect node tree.", "HierarchyRequestError");
  }
  function notFoundError(msg) {
    throw new globalThis.DOMException(msg || "The object can not be found here.", "NotFoundError");
  }
  var coerceNodeForRealm=globalThis.__coerceNodeForRealm;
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
  var isInclusiveAncestor = globalThis.__isInclusiveAncestor;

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
  def(globalThis, "__insertDomBefore", function (id, newNode, refNode) {
    var cid = requireNodeArg(newNode, "insertBefore");
    var refId = (refNode == null) ? -1 : nodeIdOf(refNode);
    if (refNode != null && refId < 0) { throw new TypeError("Failed to execute 'insertBefore': parameter 2 is not of type 'Node'."); }
    ensurePreInsertValid(id, cid, refId);
    insertNode(id, cid, refId);
    return newNode;
  });
  def(globalThis, "__appendDomChild", function (id, child) {
    var cid = requireNodeArg(child, "appendChild");
    ensurePreInsertValid(id, cid, -1);
    insertNode(id, cid, -1);
    return child;
  });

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

  // The CharacterData mutation methods all reduce to "replace data": offset/count are WebIDL
  // `unsigned long` (ToUint32, i.e. `>>> 0`), an out-of-range offset throws IndexSizeError, and a
  // count running past the end is clamped. Operations are in UTF-16 code units (JS string units).
  var __cdReplace = function (id, offset, count, insert) {
    var d = __textContent(id);
    var len = d.length;
    if (offset > len) { throw new globalThis.DOMException("The index is not in the allowed range.", "IndexSizeError"); }
    if (offset + count > len) { count = len - offset; }
    __setTextContent(id, d.slice(0, offset) + insert + d.slice(offset + count));
    if (globalThis.__scheduleMODelivery) { globalThis.__scheduleMODelivery(); }
    // Live-range step: keep any Range boundary points inside this node valid.
    if (globalThis.__rangesReplaceData) { globalThis.__rangesReplaceData(id, offset, count, insert.length); }
  };
  def(globalThis, "__characterMethods", {
    substringData: function (offset, count) {
      var id = this.__node;
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'substringData': 2 arguments required."); }
      var d = __textContent(id), len = d.length;
      offset = offset >>> 0; count = count >>> 0;
      if (offset > len) { throw new globalThis.DOMException("The index is not in the allowed range.", "IndexSizeError"); }
      var end = offset + count; if (end > len) { end = len; }
      return d.slice(offset, end);
    },
    appendData: function (data) {
      var id = this.__node;
      if (arguments.length < 1) { throw new TypeError("Failed to execute 'appendData': 1 argument required."); }
      __cdReplace(id, __textContent(id).length, 0, String(data));
    },
    insertData: function (offset, data) {
      var id = this.__node;
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'insertData': 2 arguments required."); }
      __cdReplace(id, offset >>> 0, 0, String(data));
    },
    deleteData: function (offset, count) {
      var id = this.__node;
      if (arguments.length < 2) { throw new TypeError("Failed to execute 'deleteData': 2 arguments required."); }
      __cdReplace(id, offset >>> 0, count >>> 0, "");
    },
    replaceData: function (offset, count, data) {
      var id = this.__node;
      if (arguments.length < 3) { throw new TypeError("Failed to execute 'replaceData': 3 arguments required."); }
      __cdReplace(id, offset >>> 0, count >>> 0, String(data));
    },
  });
  def(globalThis, "__textMethods", {
    splitText: function (offset) {
      var id = this.__node;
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
    },
  });

  // Receiver-based methods linked to their interface prototypes by Rust.
  def(globalThis, "__nodeMethods", {
    compareDocumentPosition: function (other) {
      var id = this.__node;
      if (!other || typeof other.__node !== "number") {
        throw new TypeError("Failed to execute 'compareDocumentPosition' on 'Node': parameter 1 is not of type 'Node'.");
      }
      return __cmpDocPos(id, other.__node);
    },
    replaceChild: function (newNode, oldNode) {
      var own = Object.getOwnPropertyDescriptor(this, "replaceChild");
      if (own && typeof own.value === "function" && own.value !== Node.prototype.replaceChild) {
        return own.value.apply(this, arguments);
      }
      var id = this.__node;
      var nid = requireNodeArg(newNode, "replaceChild"), oid = requireNodeArg(oldNode, "replaceChild");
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
    },
    removeChild: function (child) {
      var own = Object.getOwnPropertyDescriptor(this, "removeChild");
      if (own && typeof own.value === "function" && own.value !== Node.prototype.removeChild) {
        return own.value.apply(this, arguments);
      }
      var id = this.__node;
      var cid = nodeIdOf(child);
      // Lightweight frame documents are still Nodes even though they do not occupy an arena slot.
      // They cannot be a child of an arena element, so removal reaches the normal NotFoundError.
      if (cid < 0 && (!child || typeof child.nodeType !== "number")) {
        throw new TypeError("Failed to execute 'removeChild': parameter is not of type 'Node'.");
      }
      if (__parent(cid) !== id) { notFoundError("The node to be removed is not a child of this node."); }
      __removeChild(id, cid);
      if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); }
      return child;
    },
    normalize: function () { var id = this.__node; normalizeNode(id); },
    lookupNamespaceURI: function (prefix) { var id = this.__node; return nodeLookupNamespaceURI(id, prefix); },
    lookupPrefix: function (ns) { var id = this.__node; return nodeLookupPrefix(id, ns); },
    isDefaultNamespace: function (ns) { var id = this.__node; return nodeIsDefaultNamespace(id, ns); },
    isSameNode: function (other) { var id = this.__node;
      if (this === other) { return true; }
      return other != null && typeof other.__node === "number" && other.__node === id;
    },
    isEqualNode: function (other) {
      if (this === other) { return true; }
      return typeof globalThis.__nodesEqual === "function"
        ? globalThis.__nodesEqual(this, other)
        : false;
    },
    cloneNode: function (deep) { var id = this.__node;
      var nid = __cloneNode(id, !!deep);
      if (nid < 0) { return null; }
      copyNsMetaDeep(id, nid);
      if (globalThis.__scriptCloneState) { globalThis.__scriptCloneState(id, nid); }
      var w = wrap(nid);
      // Route through the canonical-wrapper cache (when the browser-env layer is present) so the
      // clone has a stable identity and full enrichment (style/classList/childNodes === checks).
      return (typeof globalThis.__canonNode === "function") ? globalThis.__canonNode(w) : w;
    },
  });
  def(globalThis, "__parentMethods", {
    append: function () { var id = this.__node; parentAppend(id, arguments); },
    prepend: function () { var id = this.__node; parentPrepend(id, arguments); },
    replaceChildren: function () { var id = this.__node; parentReplaceChildren(id, arguments); },
  });
  def(globalThis, "__childMethods", {
    remove: function () { var id = this.__node; var p = __parent(id); if (p >= 0) { __removeChild(p, id); if (globalThis.__documentNamedInvalidate) { globalThis.__documentNamedInvalidate(); } } },
    before: function () { var id = this.__node; childBefore(id, arguments); },
    after: function () { var id = this.__node; childAfter(id, arguments); },
    replaceWith: function () { var id = this.__node; childReplaceWith(id, arguments); },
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
    setHTMLUnsafe: function (html) {
      var id = this.__node;
      __setInnerHTML(id, html == null ? "" : String(html));
      if (globalThis.__scriptMarkInert) { globalThis.__scriptMarkInert(id); }
    },
    getHTML: function () { var id = this.__node; return __innerHTML(id); },
    hasAttributes: function () { var id = this.__node; return __attrNames(id).length !== 0; },
    closest: function (sel) { var id = this.__node;
      var cur = id;
      while (cur >= 0) {
        var w = wrap(cur);
        // Only element ancestors have `matches`; skip text/document nodes (walking past them).
        if (w && typeof w.matches === "function" && w.matches(sel)) { return w; }
        cur = __parent(cur);
      }
      return null;
    },
    insertAdjacentElement: function (position, node) { var id = this.__node;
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
    },
    insertAdjacentHTML: function (position, html) { var id = this.__node;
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
    },
    insertAdjacentText: function (position, text) {
      var t = document.createTextNode(text == null ? "" : String(text));
      return this.insertAdjacentElement(position, t);
    },
  });

  __installFactories(__cdReplace, function (el, name) {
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
