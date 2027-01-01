//! Web IDL event hierarchy and legacy initialization.
use super::*;
use DefaultValue::*;
#[derive(Clone, Copy)]
enum DefaultValue {
    False,
    Empty,
    Zero,
    One,
    Nil,
    Missing,
    Array,
}
type Class = (
    &'static str,
    &'static str,
    &'static [(&'static str, DefaultValue)],
);
const CLASSES: &[Class] = &[
    ("Event", "", &[]),
    ("WebGLContextEvent", "Event", &[("statusMessage", Empty)]),
    ("CustomEvent", "Event", &[("detail", Nil)]),
    (
        "ToggleEvent",
        "Event",
        &[("newState", Empty), ("oldState", Empty), ("source", Nil)],
    ),
    (
        "CommandEvent",
        "Event",
        &[("command", Empty), ("source", Nil)],
    ),
    ("UIEvent", "Event", &[("view", Nil), ("detail", Zero)]),
    ("FocusEvent", "UIEvent", &[("relatedTarget", Nil)]),
    (
        "MouseEvent",
        "UIEvent",
        &[
            ("screenX", Zero),
            ("screenY", Zero),
            ("clientX", Zero),
            ("clientY", Zero),
            ("button", Zero),
            ("buttons", Zero),
            ("ctrlKey", False),
            ("shiftKey", False),
            ("altKey", False),
            ("metaKey", False),
            ("relatedTarget", Nil),
            ("movementX", Zero),
            ("movementY", Zero),
        ],
    ),
    (
        "WheelEvent",
        "MouseEvent",
        &[
            ("deltaX", Zero),
            ("deltaY", Zero),
            ("deltaZ", Zero),
            ("deltaMode", Zero),
        ],
    ),
    ("DragEvent", "MouseEvent", &[("dataTransfer", Nil)]),
    (
        "PointerEvent",
        "MouseEvent",
        &[
            ("pointerId", Zero),
            ("width", One),
            ("height", One),
            ("pressure", Zero),
            ("tangentialPressure", Zero),
            ("tiltX", Zero),
            ("tiltY", Zero),
            ("twist", Zero),
            ("altitudeAngle", Zero),
            ("azimuthAngle", Zero),
            ("pointerType", Empty),
            ("isPrimary", False),
        ],
    ),
    (
        "KeyboardEvent",
        "UIEvent",
        &[
            ("key", Empty),
            ("code", Empty),
            ("location", Zero),
            ("repeat", False),
            ("isComposing", False),
            ("ctrlKey", False),
            ("shiftKey", False),
            ("altKey", False),
            ("metaKey", False),
            ("charCode", Zero),
            ("keyCode", Zero),
            ("which", Zero),
        ],
    ),
    ("CompositionEvent", "UIEvent", &[("data", Empty)]),
    (
        "InputEvent",
        "UIEvent",
        &[("data", Nil), ("inputType", Empty), ("isComposing", False)],
    ),
    (
        "TouchEvent",
        "UIEvent",
        &[
            ("touches", Array),
            ("targetTouches", Array),
            ("changedTouches", Array),
            ("ctrlKey", False),
            ("shiftKey", False),
            ("altKey", False),
            ("metaKey", False),
        ],
    ),
    ("PopStateEvent", "Event", &[("state", Nil)]),
    (
        "HashChangeEvent",
        "Event",
        &[("oldURL", Empty), ("newURL", Empty)],
    ),
    ("PageTransitionEvent", "Event", &[("persisted", False)]),
    ("BeforeUnloadEvent", "Event", &[("returnValue", Empty)]),
    (
        "MessageEvent",
        "Event",
        &[
            ("data", Nil),
            ("origin", Empty),
            ("lastEventId", Empty),
            ("source", Nil),
            ("ports", Array),
        ],
    ),
    (
        "ProgressEvent",
        "Event",
        &[
            ("lengthComputable", False),
            ("loaded", Zero),
            ("total", Zero),
        ],
    ),
    (
        "ErrorEvent",
        "Event",
        &[
            ("message", Empty),
            ("filename", Empty),
            ("lineno", Zero),
            ("colno", Zero),
            ("error", Nil),
        ],
    ),
    (
        "PromiseRejectionEvent",
        "Event",
        &[("promise", Nil), ("reason", Missing)],
    ),
    (
        "StorageEvent",
        "Event",
        &[
            ("key", Nil),
            ("oldValue", Nil),
            ("newValue", Nil),
            ("url", Empty),
            ("storageArea", Nil),
        ],
    ),
    (
        "AnimationEvent",
        "Event",
        &[
            ("animationName", Empty),
            ("elapsedTime", Zero),
            ("pseudoElement", Empty),
        ],
    ),
    (
        "TransitionEvent",
        "Event",
        &[
            ("propertyName", Empty),
            ("elapsedTime", Zero),
            ("pseudoElement", Empty),
        ],
    ),
    (
        "CloseEvent",
        "Event",
        &[("code", Zero), ("reason", Empty), ("wasClean", False)],
    ),
    (
        "DeviceMotionEvent",
        "Event",
        &[
            ("acceleration", Nil),
            ("accelerationIncludingGravity", Nil),
            ("rotationRate", Nil),
            ("interval", Zero),
        ],
    ),
    (
        "DeviceOrientationEvent",
        "Event",
        &[
            ("alpha", Nil),
            ("beta", Nil),
            ("gamma", Nil),
            ("absolute", False),
        ],
    ),
    ("TextEvent", "UIEvent", &[("data", Empty)]),
    ("ExtendableEvent", "Event", &[]),
    (
        "ExtendableMessageEvent",
        "ExtendableEvent",
        &[
            ("data", Nil),
            ("origin", Empty),
            ("lastEventId", Empty),
            ("source", Nil),
            ("ports", Array),
        ],
    ),
    (
        "FetchEvent",
        "ExtendableEvent",
        &[
            ("request", Nil),
            ("clientId", Empty),
            ("resultingClientId", Empty),
            ("replacesClientId", Empty),
            ("preloadResponse", Nil),
            ("handled", Nil),
        ],
    ),
    ("CookieChangeEvent", "Event", &[]),
    ("ExtendableCookieChangeEvent", "ExtendableEvent", &[]),
];

pub(super) fn members(ctx: &mut Ctx, obj: &Value, name: &str, init: &Value, bag: &Value) -> Js<()> {
    let &(_, parent, fields) = CLASSES.iter().find(|row| row.0 == name).unwrap();
    if !parent.is_empty() {
        members(ctx, obj, parent, init, bag)?;
    }
    for &(key, default) in fields {
        let mut v = field(ctx, init, key)?;
        if matches!(v, Undefined) {
            v = match default {
                False => Bool(false),
                Empty => Value::str(""),
                Zero => Num(0.),
                One => Num(1.),
                Nil => Null,
                Missing => Undefined,
                Array => ctx.make_array(vec![]),
            };
        }
        if matches!(name, "ToggleEvent" | "WebGLContextEvent") {
            if key == "source" {
                if !matches!(v, Null) {
                    aria::receiver(ctx, &v)?;
                }
            } else {
                v = Value::str(ctx.coerce_string(&v)?);
            }
            ctx.member_set(bag, key, v)?;
            continue;
        }
        if matches!(key, "view" | "relatedTarget") && !matches!(v, Null) && v.as_obj().is_none() {
            return Err(ctx.make_error("TypeError", "Event target must be an object or null"));
        }
        if matches!(key, "screenX" | "screenY" | "clientX" | "clientY") {
            let coordinate = ctx.coerce_number(&v)?;
            if !coordinate.is_finite() {
                return Err(ctx.make_error("TypeError", "Mouse coordinates must be finite"));
            }
            v = Num(coordinate);
        }
        if key == "request" && !v.boolean_value(ctx) {
            return Err(ctx.make_error("TypeError", "FetchEvent requires a request"));
        }
        if key == "url" {
            let s = ctx.coerce_string(&v)?;
            v = js_str(ctx, &primitives::decode_lumen_string(&s));
        }
        wrappers::hidden(ctx, obj, key, v)?;
    }
    if matches!(name, "CookieChangeEvent" | "ExtendableCookieChangeEvent") {
        for key in ["changed", "deleted"] {
            let input = field(ctx, init, key)?;
            let array = if matches!(input, Null | Undefined) {
                ctx.make_array(vec![])
            } else {
                ctx.invoke(root(ctx, "events.slice"), input, &[])?
            };
            let frozen = ctx.invoke(root(ctx, "events.freeze"), Undefined, &[array])?;
            ctx.member_set(bag, key, frozen)?;
        }
    }
    Ok(())
}

pub(super) fn legacy(ctx: &mut Ctx, obj: &Value, op: &str, args: &[Value]) -> Js<()> {
    let value = |i: usize, default: Value| match arg(args, i) {
        Undefined => default,
        v => v.clone(),
    };
    let text = |ctx: &mut Ctx, i: usize, default: Value| match arg(args, i) {
        Null | Undefined => Ok(default),
        v => ctx.coerce_string(v).map(|s| Value::Str(s.into())),
    };
    match op {
        "initEvent" => return Ok(()),
        "initCustomEvent" => return wrappers::hidden(ctx, obj, "detail", value(3, Null)),
        "initStorageEvent" => {
            for (i, key) in ["key", "oldValue", "newValue", "url"].iter().enumerate() {
                let v = text(
                    ctx,
                    3 + i,
                    if *key == "url" { Value::str("") } else { Null },
                )?;
                wrappers::hidden(ctx, obj, key, v)?;
            }
            return wrappers::hidden(ctx, obj, "storageArea", value(7, Null));
        }
        _ => {}
    }
    wrappers::hidden(ctx, obj, "view", value(3, Null))?;
    let detail = if matches!(op, "initUIEvent" | "initMouseEvent") {
        value(4, Num(0.))
    } else {
        Num(0.)
    };
    wrappers::hidden(ctx, obj, "detail", detail)?;
    let offset = match op {
        "initMouseEvent" => {
            for (key, i) in [
                ("screenX", 5),
                ("screenY", 6),
                ("clientX", 7),
                ("clientY", 8),
                ("button", 13),
            ] {
                wrappers::hidden(ctx, obj, key, value(i, Num(0.)))?;
            }
            wrappers::hidden(ctx, obj, "relatedTarget", value(14, Null))?;
            9
        }
        "initKeyboardEvent" => {
            let key = text(ctx, 4, Value::str(""))?;
            wrappers::hidden(ctx, obj, "key", key)?;
            wrappers::hidden(ctx, obj, "location", value(5, Num(0.)))?;
            6
        }
        "initTextEvent" => {
            let data = text(ctx, 4, Value::str(""))?;
            return wrappers::hidden(ctx, obj, "data", data);
        }
        _ => return Ok(()),
    };
    for (i, key) in ["ctrlKey", "altKey", "shiftKey", "metaKey"]
        .iter()
        .enumerate()
    {
        let v = arg(args, i + offset).boolean_value(ctx);
        wrappers::hidden(ctx, obj, key, Bool(v))?;
    }
    Ok(())
}

fn create(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let input = ctx.coerce_string(arg(args, 0))?.to_ascii_lowercase();
    let key = match input.as_str() {
        "events" | "htmlevents" | "svgevents" => "event",
        "uievents" => "uievent",
        "mouseevents" => "mouseevent",
        other => other,
    };
    let Some(name) = [
        "Event",
        "CustomEvent",
        "UIEvent",
        "MouseEvent",
        "KeyboardEvent",
        "CompositionEvent",
        "FocusEvent",
        "MessageEvent",
        "HashChangeEvent",
        "BeforeUnloadEvent",
        "DragEvent",
        "StorageEvent",
        "TextEvent",
        "DeviceMotionEvent",
        "DeviceOrientationEvent",
    ]
    .into_iter()
    .find(|n| n.eq_ignore_ascii_case(key)) else {
        return exception(ctx, "NotSupportedError", "Unsupported event interface");
    };
    let proto = ctx.member_get(&root(ctx, "events.prototypes"), name)?;
    let obj = ctx.new_object_with_proto(&proto);
    initialize(ctx, &obj, name, None, &Undefined)
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    let prototypes = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "events.prototypes", prototypes.clone());
    for &(name, parent, _) in CLASSES {
        let ctor = environment::constructor(ctx, name, 1, move |ctx, obj, args| {
            if args.is_empty() {
                return Err(ctx.make_error("TypeError", "Event constructor requires an event type"));
            }
            initialize(ctx, obj, name, args.first(), arg(args, 1))
        })?;
        api.builtin(ctx, &g, name, ctor.clone())?;
        let base = if parent.is_empty() {
            None
        } else {
            Some(ctx.member_get(&g, parent)?)
        };
        api.define(ctx, name, base.as_ref(), false)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        ctx.member_set(&prototypes, name, proto.clone())?;
        let keys: &[&'static str] = match name {
            "Event" => &[
                "type",
                "bubbles",
                "cancelable",
                "composed",
                "defaultPrevented",
                "isTrusted",
                "eventPhase",
                "target",
                "currentTarget",
                "timeStamp",
                "srcElement",
                "returnValue",
                "cancelBubble",
            ],
            "WebGLContextEvent" => &["statusMessage"],
            "ToggleEvent" => &["oldState", "newState", "source"],
            "MouseEvent" => &["pageX", "pageY", "offsetX", "offsetY", "x", "y"],
            "CookieChangeEvent" | "ExtendableCookieChangeEvent" => &["changed", "deleted"],
            _ => &[],
        };
        for &key in keys {
            let getter = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, obj, _| get(ctx, obj, key)),
            );
            let setter = matches!(key, "returnValue" | "cancelBubble").then(|| {
                ctx.new_native_fn(
                    &format!("set {key}"),
                    1,
                    Rc::new(move |ctx, obj, args| action(ctx, obj, key, args)),
                )
            });
            ctx.define_accessor_value(&proto, key, Some(getter), setter, true);
        }
    }
    api.constants(
        ctx,
        "Event",
        &[
            ("NONE", 0),
            ("CAPTURING_PHASE", 1),
            ("AT_TARGET", 2),
            ("BUBBLING_PHASE", 3),
        ],
    )?;
    for (class, name, n) in [
        ("ExtendableEvent", "waitUntil", 1),
        ("FetchEvent", "respondWith", 1),
        ("Event", "preventDefault", 0),
        ("Event", "stopPropagation", 0),
        ("Event", "stopImmediatePropagation", 0),
        ("Event", "composedPath", 0),
        ("InputEvent", "getTargetRanges", 0),
        ("Event", "initEvent", 3),
        ("CustomEvent", "initCustomEvent", 4),
        ("UIEvent", "initUIEvent", 5),
        ("MouseEvent", "initMouseEvent", 15),
        ("KeyboardEvent", "initKeyboardEvent", 10),
        ("MouseEvent", "getModifierState", 1),
        ("KeyboardEvent", "getModifierState", 1),
        ("StorageEvent", "initStorageEvent", 8),
        ("TextEvent", "initTextEvent", 5),
    ] {
        let proto = ctx.member_get(&prototypes, class)?;
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, obj, args| action(ctx, obj, name, args)),
        );
        api.builtin(ctx, &proto, name, f)?;
    }
    let doc = ctx.member_get(&g, "document")?;
    let create = ctx.new_native_fn("createEvent", 1, Rc::new(create));
    api.builtin(ctx, &doc, "createEvent", create)?;
    Ok(())
}
