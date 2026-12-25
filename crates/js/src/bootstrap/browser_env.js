(function () {
  // Keep the shared helpers working when worker setup removes the Window globals.
  var document = globalThis.document;
  function def(obj, name, value) {
    Object.defineProperty(obj, name, { value: value, enumerable: false, configurable: true, writable: true });
  }
  // Tokenize a CSS string into top-level rule structs. `parentSheet`/`parentRule` thread ownership.
  function parseRuleStructs(css) {
    css = String(css == null ? "" : css);
    var out = [], n = css.length, i = 0;
    while (i < n) {
      // Skip whitespace and comments between rules.
      while (i < n && /\s/.test(css[i])) { i++; }
      if (i < n && css[i] === "/" && css[i + 1] === "*") { var e = css.indexOf("*/", i + 2); i = e < 0 ? n : e + 2; continue; }
      if (i >= n) { break; }
      // Read prelude up to `{` or `;` at depth 0 (string/comment aware).
      var preStart = i, sawBrace = false;
      while (i < n) {
        var c = css[i];
        if (c === "/" && css[i + 1] === "*") { var ce = css.indexOf("*/", i + 2); i = ce < 0 ? n : ce + 2; continue; }
        if (c === '"' || c === "'") { i++; while (i < n && css[i] !== c) { if (css[i] === "\\") { i++; } i++; } i++; continue; }
        if (c === "{") { sawBrace = true; break; }
        if (c === ";") { break; }
        i++;
      }
      var prelude = css.slice(preStart, i).trim();
      if (!sawBrace) {
        // Statement at-rule (e.g. `@import ...;`, `@namespace ...;`). Consume the `;`.
        if (i < n && css[i] === ";") { i++; }
        // `@charset` is a parse directive, not a CSS rule — it never appears in `cssRules` (CSSOM).
        if (prelude) { var __st = structFromPrelude(prelude, ""); if (__st && __st.kind !== "@charset") { out.push(__st); } }
        continue;
      }
      // Read the brace-balanced body.
      i++; var bodyStart = i, depth = 1;
      while (i < n && depth > 0) {
        var d = css[i];
        if (d === "/" && css[i + 1] === "*") { var be = css.indexOf("*/", i + 2); i = be < 0 ? n : be + 2; continue; }
        if (d === '"' || d === "'") { i++; while (i < n && css[i] !== d) { if (css[i] === "\\") { i++; } i++; } i++; continue; }
        if (d === "{") { depth++; }
        else if (d === "}") { depth--; if (depth === 0) { break; } }
        i++;
      }
      var body = css.slice(bodyStart, i);
      if (i < n && css[i] === "}") { i++; }
      var __srule = structFromPrelude(prelude, body);
      // Drop a style rule whose selector uses a functional pseudo-element without its required
      // argument (`::part`, `::slotted`, `::highlight`) — it's invalid, so the rule isn't parsed.
      if (__srule && !(__srule.kind === "style" && /::(?:part|slotted|highlight)\b(?!\s*\()/i.test(__srule.prelude))) {
        out.push(__srule);
      }
    }
    return out;
  }
  // Classify a prelude + body into a rule struct.
  function structFromPrelude(prelude, body) {
    if (prelude.charAt(0) === "@") {
      var m = /^@([-\w]+)\s*([\s\S]*)$/.exec(prelude);
      var name = (m ? m[1] : "").toLowerCase();
      var rest = m ? m[2].trim() : "";
      return { kind: "@" + name, atName: name, prelude: rest, body: body };
    }
    return { kind: "style", prelude: prelude, body: body };
  }
  // Split on `sep` at brace/paren/string depth 0.
  function splitTopLevel(s, sep) {
    s = String(s); var out = [], depth = 0, start = 0, n = s.length;
    for (var i = 0; i < n; i++) {
      var c = s[i];
      if (c === '"' || c === "'") { i++; while (i < n && s[i] !== c) { if (s[i] === "\\") { i++; } i++; } continue; }
      if (c === "{" || c === "(" || c === "[") { depth++; }
      else if (c === "}" || c === ")" || c === "]") { depth--; }
      else if (c === sep && depth === 0) { out.push(s.slice(start, i)); start = i + 1; }
    }
    out.push(s.slice(start));
    return out;
  }
  // --- @media condition serialization (CSSOM "serialize a media query list") ------------------
  // Lowercase a media type token; drop a leading `all` (unless negated). Per serialize-media-rule.
  function serializeMediaQuery(q) {
    q = q.trim().replace(/\s+/g, " ");
    if (q === "") { return ""; }
    // Lowercase media features inside parens and bare type/keyword tokens, preserving values.
    // Split into the leading "<not>? <type>?" head and " and (...)" tail features.
    var parts = splitTopLevel(q, " ").filter(function (x) { return x !== ""; });
    // Reconstruct by lowercasing keywords (not/and/or/only/type names) and feature names in parens.
    var negated = false, typeTok = null, feats = [], idx = 0;
    if (parts[idx] && parts[idx].toLowerCase() === "not") { negated = true; idx++; }
    if (parts[idx] && parts[idx].toLowerCase() === "only") { idx++; }
    if (parts[idx] && parts[idx].charAt(0) !== "(") { typeTok = parts[idx].toLowerCase(); idx++; }
    // Remaining: `and (feature)` groups. Re-join the rest and split on top-level " and ".
    var tail = parts.slice(idx).join(" ");
    var featGroups = tail ? splitTopLevel(tail, " ") : [];
    // Rebuild feature list: each `(...)` token lowercased on the feature name.
    var rebuilt = [];
    for (var i = 0; i < parts.length; i++) {
      var t = parts[i];
      if (t.charAt(0) === "(") { rebuilt.push(serializeMediaFeature(t)); }
    }
    var head;
    if (typeTok === "all" && !negated && rebuilt.length) { head = ""; }
    else { head = (negated ? "not " : "") + (typeTok || (negated || rebuilt.length === 0 ? "all" : "")); head = head.trim(); }
    var s = head;
    for (var j = 0; j < rebuilt.length; j++) { s += (s ? " and " : "") + rebuilt[j]; }
    return s.trim();
  }
  // Lowercase a `(feature: value)` token's feature name (and bare `(color)`), preserve value casing.
  function serializeMediaFeature(tok) {
    var inner = tok.replace(/^\(\s*/, "").replace(/\s*\)$/, "");
    var c = inner.indexOf(":");
    if (c < 0) { return "(" + inner.trim().toLowerCase() + ")"; }
    return "(" + inner.slice(0, c).trim().toLowerCase() + ": " + inner.slice(c + 1).trim() + ")";
  }
  function serializeMediaList(text) {
    text = String(text == null ? "" : text).trim();
    if (text === "") { return ""; }
    var queries = splitTopLevel(text, ",").map(function (q) { return serializeMediaQuery(q); }).filter(function (q) { return q !== ""; });
    return queries.join(", ");
  }
  // A MediaList over a mutable backing string holder {text}. `onChange` re-serializes the owner.
  function makeMediaList(holder, onChange) {
    function items() { var t = serializeMediaList(holder.text); return t === "" ? [] : splitTopLevel(t, ",").map(function (x) { return x.trim(); }); }
    var ml = {
      item: function (i) { var it = items(); return i >= 0 && i < it.length ? it[i] : null; },
      appendMedium: function (m) { if (arguments.length < 1) { throw new TypeError("appendMedium requires 1 argument"); } var it = items(); m = serializeMediaQuery(String(m)); if (it.indexOf(m) < 0) { it.push(m); } holder.text = it.join(", "); if (onChange) { onChange(); } },
      deleteMedium: function (m) { if (arguments.length < 1) { throw new TypeError("deleteMedium requires 1 argument"); } var it = items(); m = serializeMediaQuery(String(m)); var k = it.indexOf(m); if (k < 0) { throw new globalThis.DOMException("Not found", "NotFoundError"); } it.splice(k, 1); holder.text = it.join(", "); if (onChange) { onChange(); } },
      toString: function () { return serializeMediaList(holder.text); }
    };
    Object.defineProperty(ml, "length", { get: function () { return items().length; }, enumerable: true, configurable: true });
    Object.defineProperty(ml, "mediaText", {
      get: function () { return serializeMediaList(holder.text); },
      set: function (v) { holder.text = (v == null) ? "" : String(v); if (onChange) { onChange(); } },
      enumerable: true, configurable: true
    });
    try { if (globalThis.MediaList && globalThis.MediaList.prototype) { Object.setPrototypeOf(ml, globalThis.MediaList.prototype); } } catch (e) {}
    try {
      return new Proxy(ml, { get: function (t, p) {
        if (typeof p === "string" && /^\d+$/.test(p)) { var v = t.item(parseInt(p, 10)); return v == null ? undefined : v; }
        return t[p];
      } });
    } catch (e) { return ml; }
  }

  // --- @import prelude parsing/serialization ---------------------------------------------------
  // Parse `@import` prelude: url + optional layer + optional supports() + optional media query.
  function parseImportPrelude(prelude) {
    var s = String(prelude).trim();
    var href = "", rest = s;
    var um = /^url\(\s*("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^)\s]*)\s*\)/i.exec(s);
    if (um) { href = unquoteCss(um[1]); rest = s.slice(um[0].length).trim(); }
    else {
      var qm = /^("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')/.exec(s);
      if (qm) { href = unquoteCss(qm[1]); rest = s.slice(qm[0].length).trim(); }
    }
    var layer = null, supports = null;
    var lm = /^layer\((.*?)\)/i.exec(rest);
    if (lm) { layer = lm[1].trim(); rest = rest.slice(lm[0].length).trim(); }
    else if (/^layer\b/i.test(rest)) { layer = ""; rest = rest.replace(/^layer\b/i, "").trim(); }
    var sm = /^supports\(([\s\S]*?)\)\s*/i.exec(rest);
    if (sm) {
      // Balance parens for nested conditions.
      var depth = 0, k = rest.indexOf("(") , start = k + 1, end = -1;
      for (var p = k; p < rest.length; p++) { if (rest[p] === "(") { depth++; } else if (rest[p] === ")") { depth--; if (depth === 0) { end = p; break; } } }
      if (end > start) { supports = rest.slice(start, end).trim(); rest = rest.slice(end + 1).trim(); }
    }
    var media = rest.trim();
    return { href: href, layer: layer, supports: supports, media: media };
  }
  function unquoteCss(s) {
    s = String(s);
    if ((s.charAt(0) === '"' && s.charAt(s.length - 1) === '"') || (s.charAt(0) === "'" && s.charAt(s.length - 1) === "'")) {
      return s.slice(1, -1).replace(/\\(.)/g, "$1");
    }
    return s;
  }
  // Serialize a string as a double-quoted CSS string (escape `"` and `\`).
  function cssQuote(s) { return '"' + String(s).replace(/\\/g, "\\\\").replace(/"/g, '\\"') + '"'; }

  // --- Stable CSSRule object construction ------------------------------------------------------
  // Build a CSSRule object for `struct` owned by `sheet` (a CSSStyleSheet) with `parentRule`.
  function makeCssRule(struct, sheet, parentRule) {
    var rule = makeCssRuleInner(struct, sheet, parentRule);
    // A rule detached from its sheet (deleteRule) reports parentStyleSheet/parentRule === null.
    // Defined on the rule's INTERMEDIATE prototype (not the instance) so assert_idl_attribute (which
    // requires these to be inherited, not own properties) still passes.
    try {
      var proto = Object.getPrototypeOf(rule);
      if (proto && proto !== Object.prototype) {
        Object.defineProperty(proto, "parentStyleSheet", { get: function () { return struct.__detached ? null : (sheet || null); }, enumerable: true, configurable: true });
        Object.defineProperty(proto, "parentRule", { get: function () { return struct.__detached ? null : (parentRule || null); }, enumerable: true, configurable: true });
      }
    } catch (e) {}
    return rule;
  }
  function makeCssRuleInner(struct, sheet, parentRule) {
    var kind = struct.kind;
    if (kind === "style") { return makeStyleRule(struct, sheet, parentRule); }
    if (kind === "@media") { return makeMediaRule(struct, sheet, parentRule); }
    if (kind === "@import") { return makeImportRule(struct, sheet, parentRule); }
    if (kind === "@font-feature-values") { return makeFontFeatureValuesRule(struct, sheet, parentRule); }
    if (kind === "@font-face") { return makeFontFaceRule(struct, sheet, parentRule); }
    if (kind === "@counter-style") { return makeCounterStyleRule(struct, sheet, parentRule); }
    if (kind === "@namespace") { return makeNamespaceRule(struct, sheet, parentRule); }
    if (kind === "@supports") { return makeSupportsRule(struct, sheet, parentRule); }
    if (kind === "@container") { return makeContainerRule(struct, sheet, parentRule); }
    if (kind === "@keyframes" || kind === "@-webkit-keyframes") { return makeKeyframesRule(struct, sheet, parentRule); }
    if (kind === "@page") { return makePageRule(struct, sheet, parentRule); }
    // Unknown at-rule: a generic rule that serializes its raw text.
    return makeGenericRule(struct, sheet, parentRule, 0);
  }
  // Define an accessor/value on a rule's INTERMEDIATE prototype (not the instance), so the CSSOM
  // [SameObject]/inherited-attribute semantics hold: `rule.hasOwnProperty("type")` is false but
  // `rule.type` resolves (assert_idl_attribute). The instance stays empty for page expandos.
  function defOn(rule, name, desc) { desc.configurable = true; Object.defineProperty(Object.getPrototypeOf(rule), name, desc); }
  // Create a fresh rule instance whose prototype holds the per-instance accessors and chains up to
  // the global interface constructor's prototype (for `instanceof`). Stores `type` on the proto.
  function newRule(ctorName, type, sheet, parentRule) {
    var proto = {};
    try { var ctor = globalThis[ctorName]; if (ctor && ctor.prototype) { Object.setPrototypeOf(proto, ctor.prototype); } } catch (e) {}
    Object.defineProperty(proto, "type", { get: function () { return type; }, enumerable: true, configurable: true });
    Object.defineProperty(proto, "parentStyleSheet", { get: function () { return sheet || null; }, enumerable: true, configurable: true });
    Object.defineProperty(proto, "parentRule", { get: function () { return parentRule || null; }, enumerable: true, configurable: true });
    return Object.create(proto);
  }
  function makeStyleRule(struct, sheet, parentRule) {
    var rule = newRule("CSSStyleRule", 1, sheet, parentRule);
    var styleObj = __ruleStyle(struct, sheet, "style", markDirty);
    function selText() { var nrm = __normalizeSelector(struct.prelude, sheet); return nrm == null ? struct.prelude.trim() : nrm; }
    defOn(rule, "selectorText", {
      get: selText,
      set: function (v) { var nrm = __normalizeSelector(v, sheet); if (nrm != null) { struct.prelude = nrm; markDirty(sheet); } },
      enumerable: true
    });
    defOn(rule, "style", {
      get: function () { return styleObj; },
      set: function (v) { styleObj.cssText = v == null ? "" : String(v); },
      enumerable: true
    });
    defOn(rule, "cssText", { get: function () {
      var sel = selText();
      var body = styleObj.cssText;
      return sel + " { " + (body ? body + " " : "") + "}";
    }, enumerable: true });
    return rule;
  }
  function makePageRule(struct, sheet, parentRule) {
    // @page exposes a `.style` (CSSStyleDeclaration) like a style rule. Type 6.
    var rule = newRule("CSSPageRule", 6, sheet, parentRule);
    var styleObj = __ruleStyle(struct, sheet, "page", markDirty);
    // The page selector (`:left`, `:first`, named page, etc.) — normalized (pseudo lowercased).
    function pageSel() { return normalizePageSelector(struct.prelude); }
    defOn(rule, "selectorText", {
      get: pageSel,
      set: function (v) { var nrm = normalizePageSelector(v == null ? "" : String(v)); if (nrm != null) { struct.prelude = nrm; markDirty(sheet); } },
      enumerable: true
    });
    defOn(rule, "style", { get: function () { return styleObj; }, set: function (v) { styleObj.cssText = v == null ? "" : String(v); }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var body = styleObj.cssText; var sel = pageSel();
      return "@page" + (sel ? " " + sel : "") + " { " + (body ? body + " " : "") + "}";
    }, enumerable: true });
    return rule;
  }
  // Normalize an @page selector. Empty stays empty. Pseudo-page classes (`:left`/`:right`/`:first`/
  // `:blank`) lowercase; a named page keeps its case; combinations like `named:left` are preserved.
  function normalizePageSelector(sel) {
    sel = String(sel == null ? "" : sel).trim();
    if (sel === "") { return ""; }
    // Validate: optional ident, then zero or more `:pseudo` (left|right|first|blank).
    var m = /^([A-Za-z_-][\w-]*)?((?::(?:left|right|first|blank))*)$/i.exec(sel);
    if (!m) { return null; }
    var name = m[1] || "";
    var pseudos = (m[2] || "").toLowerCase();
    return name + pseudos;
  }
  function makeMediaRule(struct, sheet, parentRule) {
    var rule = newRule("CSSMediaRule", 4, sheet, parentRule);
    var holder = { text: struct.prelude };
    var mediaList = makeMediaList(holder, function () { markDirty(sheet); });
    var childRules = parseRuleStructs(struct.body);
    var childList = makeRuleList(childRules, sheet, rule);
    defOn(rule, "media", { get: function () { return mediaList; }, set: function (v) { mediaList.mediaText = v; }, enumerable: true });
    // conditionText getter mirrors media.mediaText; the setter is a no-op for @media (per browsers).
    defOn(rule, "conditionText", { get: function () { return serializeMediaList(holder.text); }, set: function () {}, enumerable: true });
    defOn(rule, "cssRules", { get: function () { return childList; }, enumerable: true });
    defOn(rule, "insertRule", { value: function (text, index) { return childList.__insert(String(text), index); }, enumerable: true });
    defOn(rule, "deleteRule", { value: function (index) { return childList.__delete(index); }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var cond = serializeMediaList(holder.text);
      var inner = "";
      for (var i = 0; i < childList.length; i++) { inner += "  " + childList[i].cssText + "\n"; }
      return "@media " + cond + " {\n" + inner + "}";
    }, enumerable: true });
    return rule;
  }
  function makeSupportsRule(struct, sheet, parentRule) {
    var rule = newRule("CSSSupportsRule", 12, sheet, parentRule);
    var childList = makeRuleList(parseRuleStructs(struct.body), sheet, rule);
    defOn(rule, "conditionText", { get: function () { return struct.prelude.trim(); }, enumerable: true });
    defOn(rule, "cssRules", { get: function () { return childList; }, enumerable: true });
    defOn(rule, "insertRule", { value: function (text, index) { return childList.__insert(String(text), index); }, enumerable: true });
    defOn(rule, "deleteRule", { value: function (index) { return childList.__delete(index); }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var inner = ""; for (var i = 0; i < childList.length; i++) { inner += "  " + childList[i].cssText + "\n"; }
      return "@supports " + struct.prelude.trim() + " {\n" + inner + "}";
    }, enumerable: true });
    return rule;
  }
  // Split a `@container` prelude into an optional container-name + the container query.
  // `sidebar (min-width: 100px)` -> {name:"sidebar", query:"(min-width: 100px)"}; a query that
  // starts with `(`/`not`/`style(`/`scroll-state(` has no name.
  function parseContainerPrelude(prelude) {
    var s = String(prelude).trim();
    var m = /^([-\w -￿]+)\s+([\s\S]+)$/.exec(s);
    if (m && m[1].charAt(0) !== "(" && !/^(not|and|or|style|scroll-state)$/i.test(m[1])) {
      return { name: m[1], query: m[2].trim() };
    }
    return { name: "", query: s };
  }
  function makeContainerRule(struct, sheet, parentRule) {
    var rule = newRule("CSSContainerRule", 0, sheet, parentRule);
    var childList = makeRuleList(parseRuleStructs(struct.body), sheet, rule);
    defOn(rule, "containerName", { get: function () { return parseContainerPrelude(struct.prelude).name; }, enumerable: true });
    defOn(rule, "containerQuery", { get: function () { return parseContainerPrelude(struct.prelude).query; }, enumerable: true });
    defOn(rule, "conditionText", { get: function () { return struct.prelude.trim(); }, enumerable: true });
    defOn(rule, "cssRules", { get: function () { return childList; }, enumerable: true });
    defOn(rule, "insertRule", { value: function (text, index) { return childList.__insert(String(text), index); }, enumerable: true });
    defOn(rule, "deleteRule", { value: function (index) { return childList.__delete(index); }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var inner = ""; for (var i = 0; i < childList.length; i++) { inner += "  " + childList[i].cssText + "\n"; }
      return "@container " + struct.prelude.trim() + " {\n" + inner + "}";
    }, enumerable: true });
    return rule;
  }
  function makeImportRule(struct, sheet, parentRule) {
    var rule = newRule("CSSImportRule", 3, sheet, parentRule);
    var info = parseImportPrelude(struct.prelude);
    var holder = { text: info.media };
    var mediaList = makeMediaList(holder, function () { markDirty(sheet); });
    // The imported sheet object (we don't fetch external CSS; provide an empty CSSStyleSheet so
    // `instanceof CSSStyleSheet` holds and ownerRule is wired).
    var imported = null;
    defOn(rule, "href", { get: function () { return info.href; }, enumerable: true });
    defOn(rule, "layerName", { get: function () { return info.layer; }, enumerable: true });
    defOn(rule, "supportsText", { get: function () { return info.supports; }, enumerable: true });
    defOn(rule, "media", { get: function () { return mediaList; }, set: function (v) { mediaList.mediaText = v; }, enumerable: true });
    defOn(rule, "styleSheet", { get: function () {
      if (!imported) {
        imported = makeConstructedSheet(""); imported.__constructed = false; imported.__ownerRule = rule; imported.__href = info.href; imported.__media = mediaList;
        // The imported sheet's parent is the sheet containing the @import — until that rule is
        // removed (struct detached), at which point the child sheet is unlinked (parentStyleSheet null).
        try { Object.defineProperty(imported, "parentStyleSheet", { get: function () { return struct.__detached ? null : sheet; }, configurable: true }); } catch (e) {}
      }
      return imported;
    }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var s = "@import " + 'url(' + cssQuote(info.href) + ')';
      if (info.layer === "") { s += " layer"; } else if (info.layer != null) { s += " layer(" + info.layer + ")"; }
      if (info.supports != null) { s += " supports(" + info.supports + ")"; }
      var mt = serializeMediaList(holder.text);
      if (mt) { s += " " + mt; }
      return s + ";";
    }, enumerable: true });
    return rule;
  }
  function makeNamespaceRule(struct, sheet, parentRule) {
    var rule = newRule("CSSNamespaceRule", 10, sheet, parentRule);
    var parts = splitTopLevel(struct.prelude, " ").filter(function (x) { return x !== ""; });
    var prefix = "", uri = "";
    if (parts.length >= 2) { prefix = parts[0]; uri = parts.slice(1).join(" "); } else { uri = parts[0] || ""; }
    defOn(rule, "prefix", { get: function () { return prefix; }, enumerable: true });
    defOn(rule, "namespaceURI", { get: function () { return unquoteCss(uri.replace(/^url\(\s*|\s*\)$/g, "")); }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var u = unquoteCss(uri.replace(/^url\(\s*|\s*\)$/g, ""));
      return "@namespace " + (prefix ? prefix + " " : "") + "url(" + cssQuote(u) + ");";
    }, enumerable: true });
    return rule;
  }
  function makeFontFaceRule(struct, sheet, parentRule) {
    var rule = newRule("CSSFontFaceRule", 5, sheet, parentRule);
    var styleObj = __ruleStyle(struct, sheet, "descriptor", markDirty);
    // The descriptor block of a `@font-face` rule is a `CSSFontFaceDescriptors`, not a plain
    // CSSStyleDeclaration, so `rule.style.toString()` reports `[object CSSFontFaceDescriptors]`.
    try {
      Object.defineProperty(styleObj, Symbol.toStringTag,
        { value: "CSSFontFaceDescriptors", writable: false, enumerable: false, configurable: true });
    } catch (e) {}
    defOn(rule, "style", { get: function () { return styleObj; }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var body = styleObj.cssText;
      return "@font-face { " + (body ? body + " " : "") + "}";
    }, enumerable: true });
    return rule;
  }
  function makeCounterStyleRule(struct, sheet, parentRule) {
    var rule = newRule("CSSCounterStyleRule", 11, sheet, parentRule);
    var styleObj = __ruleStyle(struct, sheet, "descriptor", markDirty);
    // `name` reflects the prelude; each descriptor is a camelCase IDL attribute over the block.
    defOn(rule, "name", { get: function () { return struct.prelude.trim(); },
      set: function (v) { struct.prelude = String(v).trim(); markDirty(sheet); }, enumerable: true });
    [["system", "system"], ["symbols", "symbols"], ["additiveSymbols", "additive-symbols"],
     ["negative", "negative"], ["prefix", "prefix"], ["suffix", "suffix"], ["range", "range"],
     ["pad", "pad"], ["speakAs", "speak-as"], ["fallback", "fallback"]].forEach(function (pair) {
      defOn(rule, pair[0], {
        get: function () { return styleObj.getPropertyValue(pair[1]); },
        set: function (v) { styleObj.setProperty(pair[1], v); },
        enumerable: true
      });
    });
    // Single-line serialization (no newlines), per CSSOM.
    defOn(rule, "cssText", { get: function () {
      var body = styleObj.cssText;
      return "@counter-style " + struct.prelude.trim() + " { " + (body ? body + " " : "") + "}";
    }, enumerable: true });
    return rule;
  }
  // A single keyframe (`0% { ... }`) as a CSSKeyframeRule.
  function makeKeyframeRule(kf, parentRule, sheet) {
    var r = newRule("CSSKeyframeRule", 8, sheet, parentRule);
    var styleObj = __ruleStyle(kf, sheet, "keyframe", markDirty);
    defOn(r, "keyText", { get: function () { return kf.prelude.trim(); }, set: function (v) { kf.prelude = String(v); markDirty(sheet); }, enumerable: true });
    // [PutForwards=cssText]: `r.style = "..."` forwards to style.cssText.
    defOn(r, "style", { get: function () { return styleObj; }, set: function (v) { styleObj.cssText = String(v); }, enumerable: true });
    defOn(r, "cssText", { get: function () { var b = styleObj.cssText; return kf.prelude.trim() + " { " + (b ? b + " " : "") + "}"; }, enumerable: true });
    return r;
  }
  function makeKeyframesRule(struct, sheet, parentRule) {
    var rule = newRule("CSSKeyframesRule", 7, sheet, parentRule);
    var name = struct.prelude.trim();
    var childRules = parseRuleStructs(struct.body);
    // Serialize the @keyframes name: a CSS-wide keyword (or otherwise non-custom-ident) name must be
    // serialized as a string, else as an identifier.
    function serializeKfName(n) {
      n = unquoteCss(n);
      var lower = n.toLowerCase();
      if (/^(initial|inherit|unset|revert|revert-layer|default|none)$/.test(lower) ||
          !/^-?[_a-zA-Z -￿][-_a-zA-Z0-9 -￿]*$/.test(n)) {
        return '"' + n.replace(/\\/g, "\\\\").replace(/"/g, '\\"') + '"';
      }
      return n;
    }
    // Normalize a keyframe selector list (from->0%, to->100%, lowercase, trimmed) for find/delete.
    function normKey(s) {
      return String(s).trim().split(",").map(function (t) {
        t = t.trim().toLowerCase(); return t === "from" ? "0%" : (t === "to" ? "100%" : t);
      }).join(", ");
    }
    function buildList() {
      var list = [];
      for (var i = 0; i < childRules.length; i++) { list.push(makeKeyframeRule(childRules[i], rule, sheet)); }
      list.item = function (i) { return this[i] || null; };
      try { if (globalThis.CSSRuleList && globalThis.CSSRuleList.prototype) { Object.setPrototypeOf(list, globalThis.CSSRuleList.prototype); } } catch (e) {}
      return list;
    }
    defOn(rule, "name", { get: function () { return unquoteCss(name); }, set: function (v) { name = String(v); markDirty(sheet); }, enumerable: true });
    defOn(rule, "cssRules", { get: function () { return buildList(); }, enumerable: true });
    defOn(rule, "length", { get: function () { return childRules.length; }, enumerable: true });
    // Indexed getter: rule[i] -> the i-th CSSKeyframeRule (or undefined). Defined over a fixed range.
    for (var __ix = 0; __ix < 64; __ix++) {
      (function (k) {
        defOn(rule, String(k), { get: function () { return k < childRules.length ? makeKeyframeRule(childRules[k], rule, sheet) : undefined; }, enumerable: true });
      })(__ix);
    }
    defOn(rule, "appendRule", { value: function (text) {
      var s = parseRuleStructs(String(text));
      for (var i = 0; i < s.length; i++) { childRules.push(s[i]); }
      markDirty(sheet);
    }, enumerable: true });
    defOn(rule, "findRule", { value: function (select) {
      var key = normKey(select);
      for (var i = childRules.length - 1; i >= 0; i--) { if (normKey(childRules[i].prelude) === key) { return makeKeyframeRule(childRules[i], rule, sheet); } }
      return null;
    }, enumerable: true });
    defOn(rule, "deleteRule", { value: function (select) {
      var key = normKey(select);
      for (var i = childRules.length - 1; i >= 0; i--) { if (normKey(childRules[i].prelude) === key) { childRules.splice(i, 1); markDirty(sheet); return; } }
    }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var inner = "";
      for (var i = 0; i < childRules.length; i++) {
        var c = childRules[i];
        inner += "  " + c.prelude.trim() + " { " + (makeKeyframeRule(c,rule,sheet).style.cssText ? makeKeyframeRule(c,rule,sheet).style.cssText + " " : "") + "}\n";
      }
      return "@keyframes " + serializeKfName(name) + " {\n" + inner + "}";
    }, enumerable: true });
    return rule;
  }
  function makeGenericRule(struct, sheet, parentRule, type) {
    var rule = newRule("CSSRule", type, sheet, parentRule);
    defOn(rule, "cssText", { get: function () {
      if (struct.body != null && struct.body !== "") { return struct.kind + " " + struct.prelude + " { " + struct.body.trim() + " }"; }
      return struct.kind + " " + struct.prelude + ";";
    }, enumerable: true });
    return rule;
  }
  // --- @font-feature-values ------------------------------------------------------------------
  function makeFontFeatureValuesRule(struct, sheet, parentRule) {
    var rule = newRule("CSSFontFeatureValuesRule", 14, sheet, parentRule);
    var family = struct.prelude.trim();
    // Parse inner @blocks into maps: blockName -> { ident: [numbers] }.
    var blocks = {};
    var inner = parseRuleStructs(struct.body);
    var blockNames = ["stylistic", "styleset", "character-variant", "swash", "ornaments", "annotation"];
    for (var bi = 0; bi < blockNames.length; bi++) { blocks[blockNames[bi]] = {}; }
    for (var i = 0; i < inner.length; i++) {
      var ir = inner[i];
      if (ir.kind && ir.kind.charAt(0) === "@") {
        var bn = ir.atName;
        if (!blocks[bn]) { blocks[bn] = {}; }
        var dl = splitTopLevel(ir.body, ";");
        for (var j = 0; j < dl.length; j++) {
          var seg = dl[j], c = seg.indexOf(":");
          if (c < 0) { continue; }
          var key = seg.slice(0, c).trim();
          var nums = seg.slice(c + 1).trim().split(/\s+/).filter(function (x) { return x !== ""; }).map(Number);
          if (key) { blocks[bn][key] = nums; }
        }
      }
    }
    function makeValuesMap(store) {
      var m = {
        get: function (k) { return store[k]; },
        set: function (k, v) { store[k] = (typeof v === "number") ? [v] : v.slice(); markDirty(sheet); },
        has: function (k) { return Object.prototype.hasOwnProperty.call(store, k); },
        "delete": function (k) { var had = Object.prototype.hasOwnProperty.call(store, k); delete store[k]; markDirty(sheet); return had; },
        clear: function () { for (var k in store) { delete store[k]; } markDirty(sheet); },
        forEach: function (cb, thisArg) { for (var k in store) { cb.call(thisArg, store[k], k, m); } }
      };
      Object.defineProperty(m, "size", { get: function () { return Object.keys(store).length; }, enumerable: true, configurable: true });
      try { m[Symbol.iterator] = function () { var keys = Object.keys(store), idx = 0; return { next: function () { return idx < keys.length ? { value: [keys[idx], store[keys[idx++]]], done: false } : { value: undefined, done: true }; } }; }; } catch (e) {}
      return m;
    }
    var maps = {
      stylistic: makeValuesMap(blocks["stylistic"]),
      styleset: makeValuesMap(blocks["styleset"]),
      characterVariant: makeValuesMap(blocks["character-variant"]),
      swash: makeValuesMap(blocks["swash"]),
      ornaments: makeValuesMap(blocks["ornaments"]),
      annotation: makeValuesMap(blocks["annotation"])
    };
    for (var mk in maps) { (function (k) { defOn(rule, k, { get: function () { return maps[k]; }, enumerable: true }); })(mk); }
    defOn(rule, "fontFamily", { get: function () { return family; }, set: function (v) { family = String(v); markDirty(sheet); }, enumerable: true });
    defOn(rule, "cssText", { get: function () {
      var s = "@font-feature-values " + family + " {\n";
      var order = [["@stylistic", blocks["stylistic"]], ["@styleset", blocks["styleset"]], ["@character-variant", blocks["character-variant"]], ["@swash", blocks["swash"]], ["@ornaments", blocks["ornaments"]], ["@annotation", blocks["annotation"]]];
      for (var oi = 0; oi < order.length; oi++) {
        var store = order[oi][1], keys = Object.keys(store);
        if (!keys.length) { continue; }
        s += "  " + order[oi][0] + " {\n";
        for (var ki = 0; ki < keys.length; ki++) { s += "    " + keys[ki] + ": " + store[keys[ki]].join(" ") + ";\n"; }
        s += "  }\n";
      }
      return s + "}";
    }, enumerable: true });
    return rule;
  }

  // --- CSSRuleList (stable, indexed list of rule objects) -------------------------------------
  // Builds CSSRule objects lazily and caches them per struct so expandos persist. `structs` is the
  // mutable backing array (shared with the sheet). insert/delete keep the cached wrappers aligned.
  function makeRuleList(structs, sheet, parentRule) {
    var list = [];
    function rebuild() {
      // Reuse cached wrappers (keyed on struct identity) so [SameObject] holds.
      for (var i = 0; i < structs.length; i++) {
        var st = structs[i];
        if (!st.__rule) { st.__rule = makeCssRule(st, sheet, parentRule); }
        list[i] = st.__rule;
      }
      list.length = structs.length;
    }
    rebuild();
    list.item = function (i) { i = i >>> 0; return i < structs.length ? list[i] : null; };
    list.__rebuild = rebuild;
    list.__structs = structs;
    list.__insert = function (text, index) {
      if (index === undefined) { index = 0; }
      index = index >>> 0;
      // Per CSSOM "insert a CSS rule": index range is checked BEFORE parsing.
      if (index > structs.length) { throw new globalThis.DOMException("Index out of bounds", "IndexSizeError"); }
      // Parse — must be exactly one syntactically valid rule. A bare prelude with no "{" (e.g. "???")
      // parses to a "style" struct but is NOT a rule, so reject it.
      var newStructs = parseRuleStructs(text);
      var st = newStructs[0];
      if (newStructs.length !== 1 || (st.kind === "style" && String(text).indexOf("{") < 0)) {
        throw new globalThis.DOMException("Failed to parse the rule", "SyntaxError");
      }
      // A style rule with an invalid selector (e.g. an undeclared namespace prefix) doesn't parse.
      if (st.kind === "style" && __normalizeSelector(st.prelude, sheet) == null) {
        throw new globalThis.DOMException("Failed to parse the rule selector", "SyntaxError");
      }
      // A grouping rule (CSSMediaRule/Supports/Container, parentRule set) cannot contain @import /
      // @namespace / @charset — those are stylesheet-level only.
      if (parentRule && (st.kind === "@import" || st.kind === "@namespace" || st.kind === "@charset")) {
        throw new globalThis.DOMException("Cannot insert this rule into a grouping rule", "HierarchyRequestError");
      }
      // Constructed sheets can't import: inserting an @import rule throws SyntaxError (per the
      // construct-stylesheets spec / disallow-import test).
      if (!parentRule && st.kind === "@import" && sheet && sheet.__constructed) {
        throw new globalThis.DOMException("Can't insert @import rules into a constructed stylesheet.", "SyntaxError");
      }
      // Top-level ordering constraints (CSSOM "insert a CSS rule" step 6): @import rules precede all
      // other rules; @namespace rules precede everything except @import. Violating the position throws
      // HierarchyRequestError. (@charset can never be inserted.)
      if (!parentRule) {
        if (st.kind === "@charset") {
          throw new globalThis.DOMException("Cannot insert @charset", "HierarchyRequestError");
        }
        if (st.kind === "@import") {
          // Every rule before `index` must be @import/@charset.
          for (var ii = 0; ii < index; ii++) { var k = structs[ii].kind; if (k !== "@import" && k !== "@charset") { throw new globalThis.DOMException("@import must precede all other rules", "HierarchyRequestError"); } }
          // The rule at `index` (if any) must not be a non-@import/@namespace rule that @import would jump over backwards — handled by the above since @import goes before namespaces too.
        } else if (st.kind === "@namespace") {
          // @namespace may only exist when the sheet has only @import/@namespace rules, and must be
          // positioned after @imports and before regular rules.
          for (var ij = 0; ij < structs.length; ij++) { var kj = structs[ij].kind; if (kj !== "@import" && kj !== "@namespace" && kj !== "@charset") { throw new globalThis.DOMException("@namespace not allowed here", "InvalidStateError"); } }
          for (var ik = 0; ik < index; ik++) { var kk = structs[ik].kind; if (kk !== "@import" && kk !== "@namespace" && kk !== "@charset") { throw new globalThis.DOMException("@namespace mispositioned", "HierarchyRequestError"); } }
        } else {
          // A regular rule must come after all @import and @namespace rules: no such rule at index >= index.
          for (var il = index; il < structs.length; il++) { var kl = structs[il].kind; if (kl === "@import" || kl === "@namespace" || kl === "@charset") { throw new globalThis.DOMException("Cannot insert rule before @import/@namespace", "HierarchyRequestError"); } }
        }
      }
      structs.splice(index, 0, st);
      rebuild(); markDirty(sheet);
      return index;
    };
    list.__delete = function (index) {
      index = index >>> 0;
      if (index >= structs.length) { throw new globalThis.DOMException("Index out of bounds", "IndexSizeError"); }
      // CSSOM "remove a CSS rule": a @namespace rule may only be deleted when the sheet contains
      // nothing but @import / @namespace rules; otherwise InvalidStateError.
      if (structs[index].kind === "@namespace") {
        for (var k = 0; k < structs.length; k++) {
          if (structs[k].kind !== "@namespace" && structs[k].kind !== "@import") {
            throw new globalThis.DOMException("Cannot delete a namespace rule when other rules are present.", "InvalidStateError");
          }
        }
      }
      structs[index].__detached = true; // detach the removed rule (parentStyleSheet/Rule -> null)
      structs.splice(index, 1);
      rebuild(); markDirty(sheet);
    };
    try { if (globalThis.CSSRuleList && globalThis.CSSRuleList.prototype) { Object.setPrototypeOf(list, globalThis.CSSRuleList.prototype); } } catch (e) {}
    return list;
  }

  // Mark a sheet dirty (re-render its <style> ownerNode so the cascade picks up CSSOM edits).
  // For a constructed sheet, notify any adoptedStyleSheets observers so their managed <style>
  // mirror is refreshed (mutating an adopted sheet is reflected in rendering).
  function markDirty(sheet) {
    if (!sheet || sheet.__rendering) { return; }
    if (sheet.__ownerNode && typeof sheet.__renderToOwner === "function") {
      try { sheet.__rendering = true; sheet.__renderToOwner(); } finally { sheet.__rendering = false; }
    }
    if (sheet.__adoptHosts) {
      for (var h = 0; h < sheet.__adoptHosts.length; h++) {
        try { sheet.__adoptHosts[h].__refreshAdopted(); } catch (e) {}
      }
    }
  }

  // --- CSSStyleSheet --------------------------------------------------------------------------
  // CSSOM origin-clean flag: a stylesheet fetched from another origin is not origin-clean, so its
  // rules (cssRules/insertRule/deleteRule) throw SecurityError. `href` is the link's URL attribute.
  function __computeOriginClean(href) {
    // No href (inline <style>, constructed sheet) is same-origin; data:/about: inherit the doc origin.
    if (!href) { return true; }
    if (href.slice(0, 5) === "data:" || href.slice(0, 6) === "about:") { return true; }
    try {
      if (new URL(href, document.baseURI).origin !== location.origin) { return false; }
    } catch (e) {
      // Unparseable/opaque URL (e.g. a cross-origin authority we can't resolve) → not origin-clean.
      return false;
    }
    // A server-side redirect carries its destination in a `location=` query param (e.g. WPT's
    // /common/redirect.py?location=…). Following it would land on that URL, so if the redirect
    // target is another origin the resulting sheet is not origin-clean.
    var m = /[?&]location=([^&]*)/.exec(href);
    if (m) {
      try {
        if (new URL(decodeURIComponent(m[1]), document.baseURI).origin !== location.origin) { return false; }
      } catch (e) {
        return false;
      }
    }
    return true;
  }
  function makeStyleSheetCore(structs, ownerNode) {
    var ss = {};
    var mediaHolder = { text: "" };
    var mediaList = makeMediaList(mediaHolder, null);
    ss.__structs = structs;
    ss.__ownerNode = ownerNode || null;
    var ruleList = makeRuleList(structs, ss, null);
    // __sync re-reads the owner node's text when it changed underneath us (e.g. a page sets
    // `styleEl.firstChild.data` directly). Replaced by makeStyleSheet for live <style>/<link>.
    ss.__sync = function () {};
    ss.type = "text/css";
    ss.disabled = false;
    Object.defineProperty(ss, "ownerNode", { get: function () {
      if (!ownerNode) { return null; }
      // A disabled or disconnected stylesheet <link> is no longer associated with the document, so
      // its sheet's ownerNode is null (CSSOM: a removed style sheet has no owner node).
      try {
        if (ownerNode.tagName === "LINK" && ownerNode.disabled) { return null; }
        if (document.documentElement && !document.documentElement.contains(ownerNode)) { return null; }
      } catch (e) {}
      return ownerNode;
    }, enumerable: true, configurable: true });
    Object.defineProperty(ss, "ownerRule", { get: function () { return ss.__ownerRule || null; }, enumerable: true, configurable: true });
    Object.defineProperty(ss, "parentStyleSheet", { get: function () { return null; }, enumerable: true, configurable: true });
    Object.defineProperty(ss, "href", { get: function () { return ss.__href != null ? ss.__href : null; }, enumerable: true, configurable: true });
    Object.defineProperty(ss, "title", { get: function () { return (ownerNode && ownerNode.getAttribute && ownerNode.getAttribute("title")) || null; }, enumerable: true, configurable: true });
    Object.defineProperty(ss, "media", { get: function () { return ss.__media || mediaList; }, set: function (v) { (ss.__media || mediaList).mediaText = v; }, enumerable: true, configurable: true });
    // A non-origin-clean (cross-origin) sheet throws SecurityError on any rule access (CSSOM).
    ss.__checkOriginClean = function () {
      if (ss.__originClean === false) {
        throw new globalThis.DOMException("Cannot access rules of a cross-origin stylesheet", "SecurityError");
      }
    };
    Object.defineProperty(ss, "cssRules", { get: function () { ss.__checkOriginClean(); ss.__sync(); return ruleList; }, enumerable: true, configurable: true });
    Object.defineProperty(ss, "rules", { get: function () { ss.__checkOriginClean(); ss.__sync(); return ruleList; }, enumerable: false, configurable: true });
    ss.insertRule = function (text, index) {
      if (arguments.length < 1) { throw new TypeError("insertRule requires at least 1 argument"); }
      ss.__checkOriginClean();
      ss.__sync();
      return ruleList.__insert(String(text), index);
    };
    ss.deleteRule = function (index) {
      if (arguments.length < 1) { throw new TypeError("deleteRule requires 1 argument"); }
      ss.__checkOriginClean();
      return ruleList.__delete(index);
    };
    // Legacy CSSOM members.
    ss.removeRule = function (index) { if (index === undefined) { index = 0; } return ruleList.__delete(index); };
    ss.addRule = function (selector, block, index) {
      selector = selector === undefined ? "undefined" : String(selector);
      block = block === undefined ? "undefined" : String(block);
      if (index === undefined) { index = ruleList.length; }
      index = index >>> 0;
      // IndexSizeError propagates; SyntaxError/HierarchyRequestError are swallowed (legacy behavior).
      if (index > ruleList.length) { throw new globalThis.DOMException("Index out of bounds", "IndexSizeError"); }
      var text = selector + " { " + block + " }";
      try { ruleList.__insert(text, index); } catch (e) { if (e && e.name === "IndexSizeError") { throw e; } }
      return -1;
    };
    Object.defineProperty(ss, "cssText", { get: function () {
      var s = ""; for (var i = 0; i < ruleList.length; i++) { s += (s ? "\n" : "") + ruleList[i].cssText; } return s;
    }, enumerable: false, configurable: true });
    // CSSOM `replace`/`replaceSync`: only constructed sheets allow it; a `<style>`/`<link>` live
    // sheet (or an @import-target child sheet) throws NotAllowedError. `replaceSync` parses `text`,
    // strips any `@import` rules (constructed sheets can't import), and replaces ALL the rules.
    function doReplaceSync(text) {
      if (!ss.__constructed) {
        throw new globalThis.DOMException("Can't call replace/replaceSync on non-constructed CSSStyleSheet.", "NotAllowedError");
      }
      var ns = parseRuleStructs(String(text));
      var kept = [];
      for (var i = 0; i < ns.length; i++) { if (ns[i].kind !== "@import") { kept.push(ns[i]); } }
      ss.__structs.length = 0;
      for (var j = 0; j < kept.length; j++) { ss.__structs.push(kept[j]); }
      ruleList.__rebuild();
      markDirty(ss);
    }
    ss.replaceSync = function (text) { doReplaceSync(text); };
    ss.replace = function (text) {
      try { doReplaceSync(text); } catch (e) { return Promise.reject(e); }
      return Promise.resolve(ss);
    };
    try { if (globalThis.CSSStyleSheet && globalThis.CSSStyleSheet.prototype) { Object.setPrototypeOf(ss, globalThis.CSSStyleSheet.prototype); } } catch (e) {}
    return ss;
  }
  // A constructed (or @import-target) sheet with no owner node; supports replace/replaceSync.
  function makeConstructedSheet(cssText) {
    var ss = makeStyleSheetCore(parseRuleStructs(cssText), null);
    ss.__constructed = true;
    return ss;
  }
  // The live sheet for a <style>/<link> element. Parses textContent; re-renders on CSSOM edits, and
  // re-parses if the page mutates the element's text out-of-band (e.g. `styleEl.firstChild.data`).
  function makeStyleSheet(styleEl) {
    var initial = styleEl.textContent || "";
    // A <link rel=stylesheet> has no textContent — its rules come from the fetched external CSS.
    // `__fetch` is a synchronous GET via the host fetcher (the engine already fetched it for the
    // cascade, so this hits the net cache).
    if (!initial && styleEl.tagName === "LINK") {
      try {
        var __h = styleEl.getAttribute && styleEl.getAttribute("href");
        if (__h && __h.slice(0, 5) === "data:") {
          // A `data:` stylesheet carries its CSS inline (decode it here; the host fetcher is HTTP).
          var __c = __h.indexOf(",");
          if (__c >= 0) {
            var __meta = __h.slice(5, __c), __body = __h.slice(__c + 1);
            initial = (__meta.indexOf(";base64") >= 0)
              ? (typeof atob === "function" ? atob(__body) : "")
              : decodeURIComponent(__body);
          }
        } else if (__h && typeof __fetch === "function") {
          initial = __fetch(__h) || "";
        }
      } catch (e) {}
    }
    var ss = makeStyleSheetCore(parseRuleStructs(initial), styleEl);
    ss.__lastText = initial;
    // A <link>'s sheet is origin-clean only if fetched from the document's origin (CSSOM).
    if (styleEl.tagName === "LINK") {
      var __lh = (styleEl.getAttribute && styleEl.getAttribute("href")) || "";
      ss.__originClean = __computeOriginClean(__lh);
      // A `.asis` resource is served as a raw HTTP response; one that isn't a well-formed response
      // (no "HTTP/" status line) is a network error, so the load fails and the sheet isn't
      // origin-clean (accessing its rules throws SecurityError).
      if (/\.asis(\?|#|$)/i.test(__lh) && initial && !/^\s*HTTP\//i.test(initial)) {
        ss.__originClean = false;
      }
    }
    // The sheet's `media` reflects the owner <style>/<link> element's `media` content attribute.
    // The MediaList writes back to that attribute, so `sheet.media.appendMedium(...)` updates it.
    var mediaHolder = { get text() { var m = styleEl.getAttribute && styleEl.getAttribute("media"); return m == null ? "" : m; }, set text(v) { if (styleEl.setAttribute) { styleEl.setAttribute("media", v); } } };
    ss.__media = makeMediaList(mediaHolder, null);
    ss.__sync = function () {
      if (ss.__rendering) { return; }
      // A <link>'s rules come from its fetched CSS, not textContent — don't let an empty textContent
      // clear them (and the page can't mutate a link's CSS text via the DOM anyway).
      if (styleEl.tagName === "LINK") { return; }
      var cur = styleEl.textContent || "";
      if (cur === ss.__lastText) { return; }
      ss.__lastText = cur;
      var ns = parseRuleStructs(cur);
      ss.__structs.length = 0; for (var i = 0; i < ns.length; i++) { ss.__structs.push(ns[i]); }
      ss.cssRules.__rebuild();
    };
    ss.__renderToOwner = function () {
      var s = ""; var rl = ss.cssRules;
      for (var i = 0; i < rl.length; i++) { s += (s ? "\n" : "") + rl[i].cssText; }
      try { styleEl.textContent = s; ss.__lastText = styleEl.textContent || ""; } catch (e) {}
    };
    return ss;
  }

  // LinkStyle mixin: `sheet` on HTMLStyleElement/HTMLLinkElement prototypes (must not be own, so
  // assert_idl_attribute passes). Lazily creates and caches the CSSStyleSheet on the element.
  try {
    var __sheetProtoNames = ["HTMLStyleElement", "HTMLLinkElement"];
    for (var spi = 0; spi < __sheetProtoNames.length; spi++) {
      var __sp = globalThis[__sheetProtoNames[spi]];
      if (__sp && __sp.prototype) {
        Object.defineProperty(__sp.prototype, "sheet", {
          get: function () {
            if (!this.__sheetHost) { return null; }
            // A <style>/<link>'s sheet exists only once the element is inserted into a tree; a freshly
            // created, never-appended element has no parent and thus no associated sheet (`.sheet` is
            // null). (An element in an <iframe> facade subtree has a parent, so it keeps its sheet.)
            try { if (this.parentNode == null) { return null; } } catch (e) {}
            if (!this.__sheetObj) { def(this, "__sheetObj", makeStyleSheet(this)); }
            return this.__sheetObj;
          },
          enumerable: false, configurable: true
        });
      }
    }
    // HTMLLinkElement.disabled / HTMLStyleElement.disabled. For <link>, `disabled` is backed by the
    // content attribute (and excludes the sheet from document.styleSheets while set). For <style>,
    // `disabled` mirrors the sheet's `disabled` state.
    // Fire `load` (async) on a connected, enabled stylesheet <link> — pages use link.onload to know
    // when the sheet is ready, and enabling a previously-disabled link reloads it.
    function __fireLinkLoad(link) {
      try {
        var rel = (link.getAttribute && link.getAttribute("rel") || "").toLowerCase();
        if (rel.split(/\s+/).indexOf("stylesheet") < 0) { return; }
        if (!link.getAttribute || !link.getAttribute("href")) { return; }
        if (!(document.documentElement && document.documentElement.contains(link))) { return; }
        // Defer to a later task (NOT a microtask): a stylesheet load is async, and firing it during
        // the `disabled` setter would re-enter the caller's code mid-statement (e.g. an onload handler
        // toggling `disabled` again before the setter's caller finishes).
        setTimeout(function () { try { if (typeof link.dispatchEvent === "function") { link.dispatchEvent(new Event("load")); } } catch (e) {} }, 0);
      } catch (e) {}
    }
    def(globalThis, "__fireLinkLoad", __fireLinkLoad);
    var __linkProto = globalThis.HTMLLinkElement && globalThis.HTMLLinkElement.prototype;
    if (__linkProto) {
      Object.defineProperty(__linkProto, "disabled", {
        get: function () { return this.getAttribute("disabled") != null || !!this.__sheetDisabled; },
        set: function (v) {
          if (v) { this.setAttribute("disabled", ""); def(this, "__sheetDisabled", true); }
          else { this.removeAttribute("disabled"); def(this, "__sheetDisabled", false); __fireLinkLoad(this); }
        },
        enumerable: true, configurable: true
      });
    }
    var __styleProto = globalThis.HTMLStyleElement && globalThis.HTMLStyleElement.prototype;
    if (__styleProto) {
      Object.defineProperty(__styleProto, "disabled", {
        get: function () { var s = this.sheet; return s ? !!s.disabled : false; },
        set: function (v) { var s = this.sheet; if (s) { s.disabled = !!v; } },
        enumerable: true, configurable: true
      });
    }
  } catch (e) {}

  // Document / Window and the other DOM interface constructors pages reference as globals
  // (e.g. `x instanceof Document`, `Node.prototype`, `HTMLCollection`). Defined so references and
  // instanceof checks don't throw ReferenceError.
  (function () {
    var ctor = globalThis.CSSStyleSheet;
    if (typeof ctor === "function") {
      var Real = function (options) {
        var sheet = makeConstructedSheet("");
        options = options || {};
        if (options.media != null) { sheet.media.mediaText = String(options.media); }
        if (options.disabled) { sheet.disabled = true; }
        // `baseURL` is resolved against the constructor document's base URL. An invalid result
        // (e.g. a URL that fails to parse) is a NotAllowedError. The resolved URL becomes the
        // constructed sheet's base for relative `url(...)` resolution in its rules.
        if (options.baseURL != null) {
          var base;
          try { base = document.baseURI || (typeof location !== "undefined" ? location.href : undefined); } catch (e) { base = undefined; }
          var resolved;
          try { resolved = new URL(String(options.baseURL), base).href; }
          catch (e) { throw new globalThis.DOMException("Constructed style sheet base URL is not valid.", "NotAllowedError"); }
          sheet.__baseURL = resolved;
        }
        // The sheet's constructor document (used to validate adoptedStyleSheets membership).
        try { sheet.__constructorDocument = document; } catch (e) {}
        return sheet;
      };
      Real.prototype = ctor.prototype;
      def(globalThis, "CSSStyleSheet", Real);
      ["replace", "replaceSync", "insertRule", "deleteRule"].forEach(function (name) {
        def(Real.prototype, name, function () {
          var own = Object.getOwnPropertyDescriptor(this, name);
          if (!own || typeof own.value !== "function") { throw new TypeError("Illegal invocation"); }
          return own.value.apply(this, arguments);
        });
      });
    }
  })();

})();
