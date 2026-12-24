// testharness selects its environment with `'document' in self` FIRST (→ Window), only then
// `self instanceof DedicatedWorkerGlobalScope`. Our worker context reuses the full browser env, so
// `document`/`window` exist as own globals. We delete them as OWN properties (so `'document' in
// self` is false and the worker environment is chosen) but rebind them as global LEXICAL bindings —
// `let` at top-level script scope is NOT a property of globalThis, yet browser_env's ~293 bare
// `document` references still resolve to it through the scope chain. This runs at top level so the bindings are lexical.
var __wDocStub = globalThis.document;
var __wWinStub = globalThis;
try { delete globalThis.document; } catch (e) {}
try { delete globalThis.window; } catch (e) {}
// `webkitURL` is a legacy *Window* alias for URL; it must not exist in a worker scope.
try { delete globalThis.webkitURL; } catch (e) {}
let document = __wDocStub;
let window = __wWinStub;
