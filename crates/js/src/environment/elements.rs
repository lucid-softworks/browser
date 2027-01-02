//! Shared element methods. Per-instance records are created only as needed.
use super::*;
use activation::{attr, has, tag};
pub(crate) mod controls;
mod internals;
mod partial;
mod references;
mod tables;
mod validation;
fn computed(ctx: &mut Ctx, obj: &Value, k: &str) -> Js {
    let id = ctx.member_get(obj, "__node")?;
    call(
        ctx,
        "__computedStyleProp",
        &[id, Value::str(k), Value::str("")],
    )
}
fn visible(ctx: &mut Ctx, el: &Value, opts: &Value) -> Js {
    let raw = ctx.member_get(el, "__node")?;
    if !flag(ctx, el, "isConnected")? || !call(ctx, "__rect", &[raw])?.boolean_value(ctx) {
        return Ok(Bool(false));
    }
    let opts = dictionary(ctx, opts)?;
    let opacity = flag(ctx, &opts, "opacityProperty")? || flag(ctx, &opts, "checkOpacity")?;
    if (flag(ctx, &opts, "visibilityProperty")? || flag(ctx, &opts, "checkVisibilityCSS")?)
        && !matches!(computed(ctx,el,"visibility")?,Value::Str(s) if &*s=="visible")
    {
        return Ok(Bool(false));
    }
    let mut current = el.clone();
    let limit = host_state(ctx).doc.borrow().len();
    for _ in 0..limit {
        if current.as_obj().is_none() {
            break;
        }
        if !ctx.values_strict_equal(&current, el)
            && matches!(computed(ctx,&current,"content-visibility")?,Value::Str(v) if &*v=="hidden")
        {
            return Ok(Bool(false));
        }
        if opacity && matches!(computed(ctx,&current,"opacity")?,Value::Str(v) if &*v=="0") {
            return Ok(Bool(false));
        }
        let mut p = ctx.member_get(&current, "assignedSlot")?;
        if p.as_obj().is_none() {
            p = ctx.member_get(&current, "parentElement")?
        }
        if p.as_obj().is_none() {
            let parent = ctx.member_get(&current, "parentNode")?;
            if parent.as_obj().is_some() && number(ctx, &parent, "nodeType")? == 11. {
                p = ctx.member_get(&parent, "host")?
            }
        }
        current = p;
    }
    Ok(Bool(true))
}
fn style_map(ctx: &mut Ctx, el: &Value) -> Js {
    let map = Value::Obj(ctx.new_object());
    let id = ctx.member_get(el, "__node")?;
    hidden(ctx, &map, "__id", id)?;
    methods(
        ctx,
        &map,
        &[("get", 1), ("has", 1)],
        |ctx, map, op, args| {
            let id = ctx.member_get(&map, "__id")?;
            let k = ctx.coerce_string(arg(args, 0))?.to_lowercase();
            let v = call(
                ctx,
                "__computedStyleProp",
                &[id, Value::str(k), Value::str(""), Bool(true)],
            )
            .unwrap_or(Value::str(""));
            if op == "has" {
                return Ok(Bool(v.boolean_value(ctx)));
            }
            cssom::style_map::reify(ctx, &v)
        },
    )?;
    Ok(map)
}
/// The desktop host delivers a completed pointer gesture as a click. Close
/// auto and hint panels above its nearest open panel or popover invoker.
/// Script-dispatched clicks do not go through this host input path.
pub(crate) fn dismiss_outside_popovers(ctx: &mut Ctx, target: &Value) -> Js<()> {
    use creation::document::wrap;
    let state = host_state(ctx);
    let open = state.doc.borrow().open_popovers.clone();
    if open.is_empty() {
        return Ok(());
    }
    let raw = ctx.member_get(target, "__node")?;
    let mut current = wrappers::node_id(ctx, &raw);
    let mut keep = 0;
    while let Some(id) = current {
        if let Some(index) = open.get_index_of(&id) {
            keep = keep.max(index + 1);
        }
        let invoker = matches!(&state.doc.borrow().get(id).data,
            dom::NodeData::Element(el) if matches!(el.tag.as_str(), "button" | "input"));
        if invoker {
            let button = wrap(ctx, id)?;
            let panel = ctx.member_get(&button, "popoverTargetElement")?;
            if panel.as_obj().is_some() {
                if let Ok(node) = aria::receiver(ctx, &panel) {
                    if let Some(index) = open.get_index_of(&node) {
                        keep = keep.max(index + 1);
                    }
                }
            }
        }
        current = state.doc.borrow().get(id).parent;
    }
    // Toggle handlers can remove other panels. Recheck each before closing it.
    for &id in open.iter().skip(keep).rev() {
        let dismiss = {
            let doc = state.doc.borrow();
            doc.open_popovers.contains(&id)
                && matches!(&doc.get(id).data,
                dom::NodeData::Element(el) if el.attrs.get("popover").is_some_and(|v|
                    v.is_empty() || v.eq_ignore_ascii_case("auto") || v.eq_ignore_ascii_case("hint")))
        };
        if dismiss {
            let panel = wrap(ctx, id)?;
            popover(ctx, &panel, "hidePopover", &Undefined, &Null)?;
        }
    }
    Ok(())
}

pub(super) fn popover(ctx: &mut Ctx, el: &Value, op: &str, v: &Value, source: &Value) -> Js {
    if !has(ctx, el, "popover") {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "The element is not a popover.",
        ));
    }
    let id = aria::receiver(ctx, el)?;
    let state = host_state(ctx);
    let open = state.doc.borrow().open_popovers.contains(&id);
    let show = match op {
        "showPopover" => true,
        "hidePopover" => false,
        _ if matches!(v, Undefined) => !open,
        _ => v.boolean_value(ctx),
    };
    if show && !flag(ctx, el, "isConnected")? {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "The popover is not connected.",
        ));
    }
    if show != open {
        let (old, new) = if show {
            ("closed", "open")
        } else {
            ("open", "closed")
        };
        for before in [true, false] {
            let init = object(
                ctx,
                &[
                    ("cancelable", Bool(before && show)),
                    ("oldState", Value::str(old)),
                    ("newState", Value::str(new)),
                    ("source", source.clone()),
                ],
            )?;
            let kind = if before { "beforetoggle" } else { "toggle" };
            if !crate::events::dispatch::toggle(ctx, el, kind, &init)?.boolean_value(ctx) || !before
            {
                break;
            }
            if show && (!flag(ctx, el, "isConnected")? || !has(ctx, el, "popover")) {
                break;
            }
            {
                let mut doc = state.doc.borrow_mut();
                let showing = std::sync::Arc::make_mut(&mut doc.open_popovers);
                if show {
                    showing.insert(id);
                } else {
                    showing.shift_remove(&id);
                }
            }
            state.bump_dom_version();
        }
    }
    Ok(if op == "togglePopover" {
        Bool(state.doc.borrow().open_popovers.contains(&id))
    } else {
        Undefined
    })
}
fn click(ctx: &mut Ctx, el: &Value) -> Js {
    let link = matches!(tag(ctx, el).as_str(), "a" | "area");
    if !link && has(ctx, el, "disabled") {
        return Ok(Undefined);
    }
    let ev = event(
        ctx,
        "MouseEvent",
        "click",
        &[
            ("bubbles", Bool(true)),
            ("composed", Bool(true)),
            ("cancelable", Bool(true)),
        ],
    )?;
    invoke(ctx, el, "dispatchEvent", &[ev])?;
    Ok(Undefined)
}
pub(super) fn mp4(value: &str) -> bool {
    let mime = value.trim().to_ascii_lowercase();
    if mime == "video/mp4" {
        return true;
    }
    let Some((mime, parameter)) = mime.split_once(';') else {
        return false;
    };
    let Some((key, codecs)) = parameter.split_once('=') else {
        return false;
    };
    if mime.trim() != "video/mp4" || key.trim() != "codecs" {
        return false;
    }
    let codecs = codecs.trim();
    let codecs = codecs
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(codecs);
    let Some(id) = codecs.strip_prefix("avc1.") else {
        return false;
    };
    id.len() == 6
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(&id[..2], "42" | "4d" | "64")
        && u8::from_str_radix(&id[4..], 16)
            .is_ok_and(|v| matches!(v, 9..=13 | 20..=22 | 30..=32 | 40..=42))
}
fn media(ctx: &mut Ctx, el: &Value, op: &str, v: &Value) -> Js {
    let kind = tag(ctx, el);
    let video = kind == "video";
    match op {
        "canPlayType" => Ok(Value::str(
            if (video && mp4(&ctx.coerce_string(v)?))
                || (kind == "audio" && mse::mpeg_type(&ctx.coerce_string(v)?))
            {
                "maybe"
            } else {
                ""
            },
        )),
        "play" | "pause" => {
            if video || kind == "audio" {
                let raw = ctx.member_get(el, "__node")?;
                let id = wrappers::node_id(ctx, &raw)
                    .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                if kind == "audio" && op == "play" {
                    mse::prepare_audio(ctx, el, id)?;
                }
                let playing = host_state(ctx).doc.borrow().media_playing.get(&id) == Some(&true);
                if playing != (op == "play") {
                    call(ctx, "__mediaPlaying", &[raw, Bool(!playing)])?;
                    mse::playback_changed(ctx, el, !playing)?;
                    remote::media::notify_media_playback(ctx, !playing);
                }
                if video
                    && op == "play"
                    && !host_state(ctx).doc.borrow().media_streams.contains_key(&id)
                {
                    return super::media::play(ctx, el, id);
                }
            }
            if op == "play" {
                promise(ctx, Ok(Undefined))
            } else {
                Ok(Undefined)
            }
        }
        "addTextTrack" => {
            let kind = if v.boolean_value(ctx) {
                v.clone()
            } else {
                Value::str("")
            };
            let cues = ctx.make_array(vec![]);
            let active = ctx.make_array(vec![]);
            let track = object(
                ctx,
                &[
                    ("kind", kind),
                    ("mode", Value::str("disabled")),
                    ("cues", cues),
                    ("activeCues", active),
                ],
            )?;
            noop(
                ctx,
                &track,
                "addCue removeCue addEventListener removeEventListener",
            )?;
            Ok(track)
        }
        "getCurrentTime" => Ok(Num(0.)),
        _ => Ok(Undefined),
    }
}
fn control(ctx: &mut Ctx, el: &Value, op: &str, args: &[Value]) -> Js {
    let v = ctx.member_get(el, "value")?;
    let len = if v.boolean_value(ctx) {
        let text = Value::str(ctx.coerce_string(&v)?);
        number(ctx, &text, "length")?
    } else {
        0.
    };
    let index = |ctx: &mut Ctx, i| -> Js<f64> {
        Ok(ctx
            .coerce_number(arg(args, i))?
            .trunc()
            .rem_euclid(4294967296.) as u32 as f64)
    };
    let (start, end) = if op == "select" {
        (0., len)
    } else {
        let end = index(ctx, 1)?.min(len);
        (index(ctx, 0)?.min(end), end)
    };
    let result = activation::keyboard::range(ctx, el, Num(start), Num(end), arg(args, 2))?;
    scroll::reveal_selection(ctx, el, end as usize)?;
    Ok(result)
}
/// Fullscreen is a document top-layer transition. It never changes the
/// operating system's window mode or hides host browser controls.
fn fullscreen(ctx: &mut Ctx, element: Option<&Value>) -> Js {
    let state = host_state(ctx);
    let target = if let Some(el) = element {
        let id = aria::receiver(ctx, el)?;
        if !flag(ctx, el, "isConnected")?
            || tag(ctx, el) == "dialog"
            || state.doc.borrow().open_popovers.contains(&id)
            || !navigator::consume_activation(ctx)?
        {
            return Err(ctx.make_error(
                "TypeError",
                "Fullscreen requires an eligible connected element and user activation",
            ));
        }
        Some(id)
    } else {
        if state.doc.borrow().fullscreen_element.is_none() {
            return Err(ctx.make_error("TypeError", "Document is not fullscreen"));
        }
        None
    };
    let previous = state.doc.borrow().fullscreen_element;
    if previous != target {
        state.doc.borrow_mut().fullscreen_element = target;
        state.bump_dom_version();
        let notify = ctx.new_native_fn(
            "",
            0,
            Rc::new(move |ctx, _, _| {
                let doc = global(ctx, "document")?;
                let mut receiver = doc.clone();
                if let Some(id) = target.or(previous) {
                    if host_state(ctx).doc.borrow().in_document(id) {
                        receiver = call(ctx, "__nodeFor", &[Num(id.0 as f64)])?;
                    }
                }
                let change = event(
                    ctx,
                    "Event",
                    "fullscreenchange",
                    &[("bubbles", Bool(true)), ("composed", Bool(true))],
                )?;
                invoke(ctx, &receiver, "dispatchEvent", &[change])
            }),
        );
        call(ctx, "setTimeout", &[notify, Num(0.)])?;
    }
    Ok(Undefined)
}

fn operation(ctx: &mut Ctx, el: Value, op: &'static str, args: &[Value]) -> Js {
    let v = arg(args, 0);
    match op {
        "requestFullscreen" | "exitFullscreen" => {
            let result = fullscreen(ctx, (op == "requestFullscreen").then_some(&el));
            promise(ctx, result)
        }
        "click" => click(ctx, &el),
        "checkVisibility" => {
            aria::receiver(ctx, &el)?;
            visible(ctx, &el, v)
        }
        "computedStyleMap" => style_map(ctx, &el),
        "moveBefore" => invoke(ctx, &el, "insertBefore", &[v.clone(), arg(args, 1).clone()]),
        "attachInternals" => internals::attach(ctx, &el),
        "showPopover" | "togglePopover" if v.as_obj().is_some() => {
            let force = if op == "togglePopover" {
                ctx.member_get(v, "force")?
            } else {
                Undefined
            };
            let source = ctx.member_get(v, "source")?;
            if !matches!(source, Undefined | Null) {
                aria::receiver(ctx, &source)?;
            }
            popover(ctx, &el, op, &force, &source)
        }
        "showPopover" | "hidePopover" | "togglePopover" => popover(ctx, &el, op, v, &Null),
        "stepDown" | "stepUp" => input::numeric::step(ctx, &el, op == "stepUp", v),
        "select" | "setSelectionRange" => control(ctx, &el, op, args),
        "matches" => {
            if args.is_empty() || number(ctx, &el, "nodeType")? != 1. {
                return Err(ctx.make_error("TypeError", "Expected an element and a selector"));
            }
            let id = ctx.member_get(&el, "__node")?;
            let selector = ctx.coerce_string(v)?;
            let result = call(ctx, "__elementMatches", &[id, Value::str(selector)])?;
            if matches!(result, Null) {
                return Err(exception(ctx, "SyntaxError", "Invalid selector"));
            }
            Ok(result)
        }
        _ => media(ctx, &el, op, v),
    }
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    for (kind,names) in [
        ("Document","exitFullscreen"),
        ("Element","requestFullscreen click checkVisibility computedStyleMap moveBefore attachInternals showPopover hidePopover togglePopover matches"),
        ("HTMLInputElement","stepUp stepDown setSelectionRange select"),
        ("HTMLTextAreaElement","setSelectionRange select"),
        ("HTMLElement","pauseAnimations unpauseAnimations setCurrentTime getCurrentTime"),
        ("HTMLMediaElement","play pause load canPlayType addTextTrack"),("HTMLAnchorElement","click"),("HTMLAreaElement","click")
    ]{
        let proto=prototype(ctx,kind)?;
        for k in names.split_whitespace(){
            let n=match k{"togglePopover"|"checkVisibility"|"matches"|"canPlayType"|"addTextTrack"=>1,"moveBefore"=>2,"setSelectionRange"=>3,_=>0};
            let f=ctx.new_native_fn(k,n,Rc::new(move|ctx,el,args|{
                if matches!(kind, "HTMLInputElement" | "HTMLTextAreaElement") {
                    reflection::checked_receiver(ctx, &el, kind)?;
                }
                operation(ctx,el,k,args)
            }));
            hidden(ctx,&proto,k,f.clone())?;
            if k=="matches"{hidden(ctx,&proto,"webkitMatchesSelector",f)?;}
        }
    }
    let document = prototype(ctx, "Document")?;
    let get = ctx.new_native_fn(
        "get fullscreenElement",
        0,
        Rc::new(|ctx, _, _| {
            let current = host_state(ctx).doc.borrow().fullscreen_element;
            match current {
                Some(id) => call(ctx, "__nodeFor", &[Num(id.0 as f64)]),
                None => Ok(Null),
            }
        }),
    );
    ctx.define_accessor_value(&document, "fullscreenElement", Some(get), None, true);
    tables::install(ctx)?;
    activation::forms::install_collection(ctx)?;
    let ctor = ctx.new_native_fn("Option", 0, Rc::new(controls::option));
    let proto = prototype(ctx, "HTMLOptionElement")?;
    ctx.set_constructor_prototype(&ctor, &proto);
    let global = ctx.global_this();
    hidden(ctx, &global, "Option", ctor)?;
    let select = prototype(ctx, "HTMLSelectElement")?;
    controls::install_accessors(
        ctx,
        &select,
        "select",
        "value options selectedOptions selectedIndex",
    );
    let add = ctx.new_native_fn("add", 1, Rc::new(controls::add_option));
    hidden(ctx, &select, "add", add)?;
    let input = prototype(ctx, "HTMLInputElement")?;
    let show = ctx.new_native_fn("showPicker", 0, Rc::new(controls::show_picker));
    hidden(ctx, &input, "showPicker", show)?;
    controls::install_checkedness(ctx, &input);
    let dialog = prototype(ctx, "HTMLDialogElement")?;
    methods(
        ctx,
        &dialog,
        &[
            ("show", 0),
            ("showModal", 0),
            ("close", 0),
            ("requestClose", 0),
        ],
        controls::dialog,
    )?;
    references::install(ctx)?;
    internals::install(ctx)?;
    validation::install(ctx)?;
    let input = prototype(ctx, "HTMLInputElement")?;
    input::numeric::install(ctx, &input);
    partial::install(ctx)
}
