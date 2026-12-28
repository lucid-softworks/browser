//! RTCIceCandidate is a local description. Parsing the SDP attribute does
//! not contact a STUN or TURN server, and never discards the original text.
use super::*;

const SLOTS: &str = "peer.candidates";
const SIGNAL: &[&str] = &["candidate", "sdpMid", "sdpMLineIndex", "usernameFragment"];
const LOCAL: &[&str] = &["relayProtocol", "url"];
const PARSED: &[&str] = &[
    "foundation",
    "component",
    "protocol",
    "priority",
    "address",
    "port",
    "type",
    "relatedAddress",
    "relatedPort",
    "tcpType",
];

fn decimal(input: &str, digits: usize) -> Option<u32> {
    (input.len() <= digits && input.bytes().all(|b| b.is_ascii_digit()))
        .then(|| input.parse().ok())?
}
fn port(input: &str) -> Option<Value> {
    Some(Num(f64::from(u16::try_from(decimal(input, 5)?).ok()?)))
}
fn address(input: &str) -> Option<Value> {
    (input.parse::<std::net::IpAddr>().is_ok()
        || input.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }))
    .then(|| Value::str(input))
}
fn parse(input: &str) -> Option<[Value; 10]> {
    let mut parts = input.strip_prefix("candidate:")?.split(' ');
    let foundation = parts.next()?;
    if !(1..=32).contains(&foundation.len())
        || !foundation
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
    {
        return None;
    }
    let component = match decimal(parts.next()?, 3)? {
        1 => Value::str("rtp"),
        2 => Value::str("rtcp"),
        3..=256 => Null,
        _ => return None,
    };
    let protocol = parts.next()?.to_ascii_lowercase();
    let priority = decimal(parts.next()?, 10)?;
    if !matches!(protocol.as_str(), "udp" | "tcp") || !(1..=2147483647).contains(&priority) {
        return None;
    }
    let host = address(parts.next()?)?;
    let number = port(parts.next()?)?;
    if !parts.next()?.eq_ignore_ascii_case("typ") {
        return None;
    }
    let kind = parts.next()?.to_ascii_lowercase();
    let (related, related_port) = match kind.as_str() {
        "host" => (Null, Null),
        "srflx" | "prflx" | "relay" => {
            if !parts.next()?.eq_ignore_ascii_case("raddr") {
                return None;
            }
            let a = address(parts.next()?)?;
            if !parts.next()?.eq_ignore_ascii_case("rport") {
                return None;
            }
            (a, port(parts.next()?)?)
        }
        _ => return None,
    };
    let mut parts = parts.peekable();
    let mut tcp = Null;
    if protocol == "tcp"
        && (kind != "relay"
            || parts
                .peek()
                .is_some_and(|p| p.eq_ignore_ascii_case("tcptype")))
    {
        if !parts.next()?.eq_ignore_ascii_case("tcptype") {
            return None;
        }
        let value = parts.next()?.to_ascii_lowercase();
        if !matches!(value.as_str(), "active" | "passive" | "so") {
            return None;
        }
        tcp = Value::str(value);
    }
    while let Some(key) = parts.next() {
        if key.is_empty() || parts.next()?.is_empty() {
            return None;
        }
    }
    Some([
        Value::str(foundation),
        component,
        Value::str(protocol),
        Num(priority.into()),
        host,
        number,
        Value::str(kind),
        related,
        related_port,
        tcp,
    ])
}
fn slot(ctx: &mut Ctx, obj: &Value) -> Js {
    let states = collections::root(ctx, SLOTS);
    let record = invoke(ctx, &states, "get", std::slice::from_ref(obj))?;
    if record.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected RTCIceCandidate"));
    }
    Ok(record)
}

fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let input = arg(args, 0);
    if input.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Missing ICE candidate metadata"));
    }
    let record = ctx.new_object_with_proto(&Null);
    for &key in SIGNAL.iter().chain(LOCAL) {
        let raw = ctx.member_get(input, key)?;
        let value = match raw {
            Undefined if key == "candidate" => Value::str(""),
            Undefined | Null if key != "candidate" => Null,
            _ if key == "sdpMLineIndex" => {
                let n = ctx.coerce_number(&raw)?;
                Num(if n.is_finite() {
                    n.trunc().rem_euclid(65536.)
                } else {
                    0.
                })
            }
            _ => {
                let text = ctx.coerce_string(&raw)?;
                if key == "relayProtocol" && !matches!(text.as_ref(), "udp" | "tcp" | "tls") {
                    return Err(ctx.make_error("TypeError", "Invalid ICE relay protocol"));
                }
                Value::str(text)
            }
        };
        ctx.member_set(&record, key, value)?;
    }
    if matches!(ctx.member_get(&record, "sdpMid")?, Null)
        && matches!(ctx.member_get(&record, "sdpMLineIndex")?, Null)
    {
        return Err(ctx.make_error("TypeError", "Expected sdpMid or sdpMLineIndex"));
    }
    if let Some(values) = parse(&field(ctx, &record, "candidate")?) {
        for (&key, value) in PARSED.iter().zip(values) {
            ctx.member_set(&record, key, value)?;
        }
    }
    let states = collections::root(ctx, SLOTS);
    invoke(ctx, &states, "set", &[obj.clone(), record])
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let states = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, SLOTS, states);
    let ctor = constructor(ctx, "RTCIceCandidate", 0, init)?;
    hidden(ctx, &g, "RTCIceCandidate", ctor.clone())?;
    wrappers::Interfaces::new(ctx)?.install(ctx, "RTCIceCandidate", None, false)?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    for &key in SIGNAL.iter().chain(LOCAL).chain(PARSED) {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let data = slot(ctx, &obj)?;
                Ok(match ctx.member_get(&data, key)? {
                    Undefined => Null,
                    v => v,
                })
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    let json = ctx.new_native_fn(
        "toJSON",
        0,
        Rc::new(|ctx, obj, _| {
            let data = slot(ctx, &obj)?;
            let out = Value::Obj(ctx.new_object());
            for &key in SIGNAL {
                let value = ctx.member_get(&data, key)?;
                ctx.member_set(&out, key, value)?;
            }
            Ok(out)
        }),
    );
    hidden(ctx, &proto, "toJSON", json)
}
