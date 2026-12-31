//! The small Lumen embedding boundary used by native browser callbacks.
use crate::*;

// Native handles are opaque to script. Keep arena indices scoped to the
// owning realm even if a caller borrows a getter from a different window.
#[derive(Clone, Copy)]
pub(crate) struct HandleRealm(u64);

impl HandleRealm {
    pub(crate) fn current(ctx: &Ctx) -> Self {
        *ctx.realm_resource_for_host::<Self>(&ctx.global_this())
            .expect("installed realm")
    }

    pub(crate) fn target(self, proto: &Value, kind: u8, index: u32) -> Value {
        lumen::embed::HostHandle::new(proto, kind, self.0 | u64::from(index)).into_value()
    }

    pub(crate) fn index(self, ctx: &Ctx, target: &Value, kind: u8) -> Option<u32> {
        let id = ctx.host_handle_id(target, kind)?;
        (id >> 32 == self.0 >> 32).then_some(id as u32)
    }
}

pub(crate) const NODE_LIST_HANDLE: u8 = 0x80;
pub(crate) const COMPUTED_HANDLE: u8 = 0x81;
pub(crate) const SNAPSHOT_HANDLE: u8 = 0x82;
pub(crate) const NODE_HANDLE: u8 = 0x83;

pub(crate) fn native_node(ctx: &Ctx, target: &Value) -> Option<dom::NodeId> {
    native_index(ctx, target, NODE_HANDLE).map(|n| dom::NodeId(n as usize))
}

pub(crate) fn native_target(ctx: &Ctx, proto: &Value, kind: u8, index: u32) -> Value {
    HandleRealm::current(ctx).target(proto, kind, index)
}

pub(crate) fn native_index(ctx: &Ctx, target: &Value, kind: u8) -> Option<u32> {
    HandleRealm::current(ctx).index(ctx, target, kind)
}

pub(crate) fn register_host_state(ctx: &mut Ctx, global: &Value, state: Rc<HostState>) {
    // The host's evalScript performs GlobalDeclarationInstantiation, unlike indirect eval,
    // which would lose top-level lexical declarations between successive script elements.
    let host = ctx
        .member_get(global, "$262")
        .ok()
        .expect("Lumen host intrinsics");
    let eval = ctx
        .member_get(&host, "evalScript")
        .ok()
        .expect("script evaluator");
    let function = ctx
        .member_get(global, "Function")
        .ok()
        .expect("Function intrinsic");
    let proto = ctx
        .member_get(&function, "prototype")
        .ok()
        .expect("Function prototype");
    let reflect = ctx
        .member_get(global, "Reflect")
        .ok()
        .expect("Reflect intrinsic");
    let set_proto = ctx
        .member_get(&reflect, "setPrototypeOf")
        .ok()
        .expect("prototype setter");
    ctx.invoke(set_proto, Value::Undefined, &[eval.clone(), proto])
        .ok()
        .expect("set evaluator realm");
    let boolean = ctx
        .member_get(global, "Boolean")
        .ok()
        .expect("Boolean intrinsic");
    static NEXT_REALM: AtomicU64 = AtomicU64::new(1);
    let realm = NEXT_REALM.fetch_add(1, Ordering::Relaxed);
    assert!(u32::try_from(realm).is_ok());
    ctx.set_realm_resource_for_host(global, Rc::new(HandleRealm(realm << 32)));
    ctx.set_realm_resource_for_host(global, state);
    // Keep the original constructors and codecs even if a page replaces the globals.
    let json = ctx.member_get(global, "JSON").ok().expect("JSON intrinsic");
    for (key, name) in [
        ("webdriver.parse", "parse"),
        ("webdriver.stringify", "stringify"),
    ] {
        let method = ctx.member_get(&json, name).ok().expect("JSON method");
        ctx.set_realm_value_for_host(global, key, method);
    }
    ctx.set_realm_value_for_host(global, "webdriver.function", function);
    for (key, value) in [("browser.eval", eval), ("browser.boolean", boolean)] {
        ctx.set_realm_value_for_host(global, key, value);
    }
}
pub(crate) fn install_host_state(ctx: &mut Ctx, state: Rc<HostState>) {
    let global = ctx.global_this();
    register_host_state(ctx, &global, state);
    Realm::current(ctx).unwrap_or_else(|_| panic!("capture realm intrinsics"));
}
pub(crate) fn host_state_opt(ctx: &mut Ctx) -> Option<Rc<HostState>> {
    ctx.realm_resource_for_host(&ctx.global_this())
}
pub(crate) fn host_state(ctx: &mut Ctx) -> Rc<HostState> {
    host_state_opt(ctx).expect("browser host state installed for realm")
}

const HOST_TABLE: &str = "browser.hostTable";

fn host_table(ctx: &mut Ctx, global: &Value) -> Value {
    match ctx.realm_value_for_host(global, HOST_TABLE) {
        Some(table) => table,
        None => {
            let table = ctx.new_object_with_proto(&Value::Null);
            ctx.set_realm_value_for_host(global, HOST_TABLE, table.clone());
            table
        }
    }
}

/// Read a host-only realm value: internal primitives and state that page scripts must not reach.
pub(crate) fn host_value(ctx: &mut Ctx, key: &str) -> Option<Value> {
    let global = ctx.global_this();
    let table = ctx.realm_value_for_host(&global, HOST_TABLE)?;
    ctx.member_get(&table, key).ok()
}

/// Read a host-only realm value, yielding `undefined` when absent.
pub(crate) fn host_get(ctx: &mut Ctx, key: &str) -> Value {
    host_value(ctx, key).unwrap_or(Value::Undefined)
}

/// Store a host-only realm value. Unlike `member_set`, page scripts cannot read or overwrite it.
pub(crate) fn set_host_value(ctx: &mut Ctx, key: &str, value: Value) -> Result<(), Value> {
    let global = ctx.global_this();
    let table = host_table(ctx, &global);
    ctx.member_set(&table, key, value)
}

/// Unit-test harness only: expose the host table under a non-`__` name so tests can invoke and
/// stub internal primitives without putting them on the page global. Never compiled into the
/// library or shipped binaries.
#[cfg(test)]
pub(crate) fn expose_host_table_for_tests(ctx: &mut Ctx) {
    let global = ctx.global_this();
    let table = host_table(ctx, &global);
    let _ = ctx.member_set(&global, "hostTestBridge", table);
}

/// Execute a script using private host intrinsics captured before author scripts run.
pub(crate) fn eval_value(ctx: &mut Ctx, source: &str) -> Result<Value, Value> {
    let global = ctx.global_this();
    let eval = ctx
        .realm_value_for_host(&global, "browser.eval")
        .expect("registered script evaluator");
    let value = js_str(ctx, source);
    evaluate_script(ctx, eval, value, has_use_strict_directive(source))
}

// Lumen's native entry point takes a function pointer. Consume the arguments
// before executing any script so nested evaluations can reuse the same slot.
pub(crate) fn evaluate_script(
    ctx: &mut Ctx,
    eval: Value,
    source: Value,
    strict: bool,
) -> Result<Value, Value> {
    struct Script(Value, Value);
    ctx.op_state().put(Script(eval, source));
    lumen::native::enter(ctx, strict, |ctx| {
        let Script(eval, source) = ctx.op_state().take::<Script>().expect("script arguments");
        // A null-prototype receiver selects global script declaration semantics
        // even when invoking the evaluator of a child realm.
        let receiver = ctx.new_object_with_proto(&Value::Null);
        ctx.invoke(eval, receiver, &[source])
    })
}

pub(crate) struct NativeArgs<'a>(&'a [Value]);
impl<'a> NativeArgs<'a> {
    pub(crate) fn new(values: &'a [Value]) -> Self {
        Self(values)
    }
    pub(crate) fn get(&self, index: i32) -> Value {
        self.0
            .get(index as usize)
            .cloned()
            .unwrap_or(Value::Undefined)
    }
    pub(crate) fn length(&self) -> i32 {
        self.0.len() as i32
    }
}
pub(crate) struct NativeReturn(Value);
impl Default for NativeReturn {
    fn default() -> Self {
        Self(Value::Undefined)
    }
}
impl NativeReturn {
    pub(crate) fn finish(self) -> Result<Value, Value> {
        Ok(self.0)
    }
    pub(crate) fn set(&mut self, v: Value) {
        self.0 = v;
    }
    pub(crate) fn set_double(&mut self, v: f64) {
        self.0 = Value::Num(v);
    }
    pub(crate) fn set_bool(&mut self, v: bool) {
        self.0 = Value::Bool(v);
    }
    pub(crate) fn set_int32(&mut self, v: i32) {
        self.set_double(v as f64);
    }
    pub(crate) fn set_null(&mut self) {
        self.0 = Value::Null;
    }
}
pub(crate) trait ValueExt {
    fn number_value(&self, ctx: &mut Ctx) -> Option<f64>;
    fn boolean_value(&self, ctx: &mut Ctx) -> bool;
    fn is_string(&self) -> bool;
    fn is_undefined(&self) -> bool;
    fn to_rust_string_lossy(&self, ctx: &mut Ctx) -> String;
}
impl ValueExt for Value {
    fn number_value(&self, ctx: &mut Ctx) -> Option<f64> {
        ctx.coerce_number(self).ok()
    }
    fn boolean_value(&self, ctx: &mut Ctx) -> bool {
        let f = ctx
            .realm_value_for_host(&ctx.global_this(), "browser.boolean")
            .expect("Boolean intrinsic");
        matches!(
            ctx.invoke(f, Value::Undefined, std::slice::from_ref(self)),
            Ok(Value::Bool(true))
        )
    }
    fn is_string(&self) -> bool {
        matches!(self, Value::Str(_))
    }
    fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined | Value::Empty)
    }
    fn to_rust_string_lossy(&self, ctx: &mut Ctx) -> String {
        render_value(ctx, self.clone())
    }
}

/// Recognize only the directive prologue, leaving syntax validation to Lumen's parser.
/// An escaped spelling is a string directive but does not activate strict mode.
pub(crate) fn has_use_strict_directive(source: &str) -> bool {
    fn skip_trivia(source: &str, mut pos: usize) -> (usize, bool) {
        let mut line_break = false;
        let at_start = pos == 0;
        loop {
            let tail = &source[pos..];
            if let Some(ch) = tail.chars().next() {
                if ch.is_whitespace() || ch == '\u{feff}' {
                    line_break |= matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}');
                    pos += ch.len_utf8();
                    continue;
                }
            }
            if tail.starts_with("//")
                || tail.starts_with("<!--")
                || (tail.starts_with("-->") && (line_break || at_start))
            {
                pos += 2;
                while let Some(ch) = source[pos..].chars().next() {
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                    pos += ch.len_utf8();
                }
                continue;
            }
            if tail.starts_with("/*") {
                let Some(end) = tail.find("*/") else {
                    return (source.len(), line_break);
                };
                line_break |= tail[..end]
                    .chars()
                    .any(|ch| matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
                pos += end + 2;
                continue;
            }
            return (pos, line_break);
        }
    }
    fn continues_expression(tail: &str) -> bool {
        // A line break before postfix ++/-- forces ASI, unlike unary/binary +/-.
        if tail.starts_with("++") || tail.starts_with("--") {
            return false;
        }
        if tail.starts_with("!=") {
            return true;
        }
        if tail.starts_with([
            '(', '[', '.', '`', '+', '-', '*', '/', '%', '<', '>', '=', '&', '|', '^', '?', ',',
        ]) {
            return true;
        }
        ["in", "instanceof"].iter().any(|keyword| {
            tail.strip_prefix(keyword).is_some_and(|rest| {
                !rest.chars().next().is_some_and(|ch| {
                    ch.is_alphanumeric()
                        || matches!(ch, '_' | '$' | '\\')
                        || (!ch.is_ascii() && !ch.is_whitespace() && ch != '\u{feff}')
                })
            })
        })
    }
    let mut pos = if source.starts_with("#!") {
        source
            .find(['\n', '\r', '\u{2028}', '\u{2029}'])
            .unwrap_or(source.len())
    } else {
        0
    };
    loop {
        pos = skip_trivia(source, pos).0;
        let Some(quote @ (b'\'' | b'"')) = source.as_bytes().get(pos).copied() else {
            return false;
        };
        let start = pos + 1;
        pos = start;
        let mut escaped = false;
        while let Some(byte) = source.as_bytes().get(pos).copied() {
            if byte == quote {
                break;
            }
            if byte == b'\\' {
                escaped = true;
                pos += 1;
                if pos == source.len() {
                    return false;
                }
            }
            pos += 1;
        }
        if pos == source.len() {
            return false;
        }
        let strict = !escaped && &source[start..pos] == "use strict";
        pos += 1;
        let (next, line_break) = skip_trivia(source, pos);
        let tail = &source[next..];
        if tail.starts_with(';') {
            pos = next + 1;
        } else if tail.is_empty()
            || tail.starts_with('}')
            || (line_break && !continues_expression(tail))
        {
            pos = next;
        } else {
            return false;
        }
        if strict {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_directive_prologue_obeys_comments_escapes_and_asi() {
        for source in [
            "'use strict'; missing = 1",
            "\u{feff}/* comment */\"use strict\"\nmissing = 1",
            "'another'; // comment\n'use strict';",
            "'use strict'/*\n*/++missing",
            "'use strict'\n!value",
            "#! /bin/js\n'use strict';",
            "<!-- legacy comment\n'use strict';",
            "  --> legacy comment\n'use strict';",
            "'other';\n --> legacy comment\n'use strict';",
            "'use strict'\u{2028}missing = 1",
        ] {
            assert!(has_use_strict_directive(source), "{source:?}");
        }
        for source in [
            "'use\\x20strict';",
            "'use strict' + value",
            "'use strict'\n(value)",
            "'use strict'\n[0]",
            "'use strict'\n.length",
            "'use strict'\n`tag`",
            "'use strict'\nin obj",
            "'use strict'\n!= value",
            "'use strict'\ninstanceof X",
            "'use strict'\n/value/g",
            "0; 'use strict';",
            "'other' + value; 'use strict';",
        ] {
            assert!(!has_use_strict_directive(source), "{source:?}");
        }
    }

    #[test]
    fn script_strictness_is_local_and_globals_persist() {
        let mut runtime = Runtime::new();
        let strict = runtime.eval("'use strict'; forbiddenGlobal = 1");
        assert!(
            strict
                .error
                .as_deref()
                .is_some_and(|e| e.contains("ReferenceError")),
            "{strict:?}"
        );
        let sloppy = runtime.eval("allowedGlobal = 2; allowedGlobal");
        assert_eq!(sloppy.value.as_deref(), Some("2"), "{sloppy:?}");
        let strict_property = runtime.eval("'use strict'; Object.preventExtensions({}).x = 1");
        assert!(
            strict_property
                .error
                .as_deref()
                .is_some_and(|e| e.contains("TypeError")),
            "{strict_property:?}"
        );
        assert!(runtime
            .eval("'use strict'; let strictLexical = 4;")
            .error
            .is_none());
        assert_eq!(runtime.eval("strictLexical").value.as_deref(), Some("4"));
    }
    #[test]
    fn strict_child_scripts_restore_parent_and_keep_child_lexicals() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(dom::Document::new()))),
        );
        let child = Realm::new(ctx).unwrap_or_else(|_| panic!("create child realm"));
        register_host_state(
            ctx,
            &child.global,
            HostState::new(Rc::new(RefCell::new(dom::Document::new()))),
        );
        let outputs = with_realm(ctx, &child, |ctx| {
            vec![
                eval_source(ctx, "'use strict'; childLeak = 1", "strict-child"),
                eval_source(ctx, "'use strict'; let childLexical = 7", "child-binding"),
                eval_source(ctx, "childLexical", "child-read"),
            ]
        })
        .unwrap_or_else(|_| panic!("enter child realm"));
        assert!(
            outputs[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("ReferenceError")),
            "{:?}",
            outputs[0]
        );
        assert!(outputs[1].error.is_none(), "{:?}", outputs[1]);
        assert_eq!(outputs[2].value.as_deref(), Some("7"));
        let parent = eval_source(ctx, "parentSloppy = 8; typeof childLexical", "parent");
        assert!(parent.error.is_none(), "{parent:?}");
        assert_eq!(parent.value.as_deref(), Some("undefined"));
    }
}
