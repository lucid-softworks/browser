use super::*;
pub(super) struct Observation {
    intersection: bool,
    targets: BTreeMap<usize, Option<(bool, usize)>>,
}
// IntersectionObserver accepts one to four absolute pixel or percentage
// margins. Preserve percentages until the observer root has a used size.
fn root_margin(value: &str) -> Option<[String; 4]> {
    let sides = value
        .split_ascii_whitespace()
        .map(|token| {
            let token = token.to_ascii_lowercase();
            let unit = if token.ends_with('%') { "%" } else { "px" };
            let number = token.strip_suffix(unit)?.parse::<f64>().ok()?;
            number.is_finite().then(|| format!("{number}{unit}"))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(match sides.as_slice() {
        [] => std::array::from_fn(|_| "0px".into()),
        [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
        [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
        [a, b, c] => [a.clone(), b.clone(), c.clone(), b.clone()],
        [a, b, c, d] => [a.clone(), b.clone(), c.clone(), d.clone()],
        _ => return None,
    })
}

fn margins(ctx: &mut Ctx, obj: &Value, width: f64) -> Js<[f64; 4]> {
    let value = field(ctx, obj, "rootMargin")?;
    let mut edges = [0.; 4];
    for (edge, token) in edges.iter_mut().zip(value.split_ascii_whitespace()) {
        *edge = if let Some(p) = token.strip_suffix('%') {
            p.parse::<f64>().unwrap_or_default() * width / 100.
        } else {
            token.trim_end_matches("px").parse().unwrap_or_default()
        };
    }
    Ok(edges)
}

pub(super) fn init(ctx: &mut Ctx, obj: &Value, opts: &Value) -> Js<()> {
    for (key, default) in [
        ("root", Null),
        ("rootMargin", Value::str("0px")),
        ("threshold", Num(0.)),
    ] {
        let v = if opts.boolean_value(ctx) {
            ctx.member_get(opts, key)?
        } else {
            Undefined
        };
        let v = if v.boolean_value(ctx) { v } else { default };
        if key == "threshold" {
            let a = ctx.make_array(vec![]);
            let values = invoke(ctx, &a, "concat", &[v])?;
            let mut levels = Vec::new();
            for value in items(ctx, &values)? {
                let threshold = ctx.coerce_number(&value)?;
                if !(0.0..=1.0).contains(&threshold) {
                    return Err(ctx.make_error("RangeError", "Threshold must be between 0 and 1"));
                }
                levels.push(threshold);
            }
            if levels.is_empty() {
                levels.push(0.);
            }
            levels.sort_by(f64::total_cmp);
            let thresholds = ctx.make_array(levels.into_iter().map(Num).collect());
            ctx.member_set(obj, "thresholds", thresholds)?;
        } else if key == "rootMargin" {
            let value = ctx.coerce_string(&v)?;
            let sides = root_margin(&value)
                .ok_or_else(|| ctx.make_error("SyntaxError", "Invalid root margin"))?;
            ctx.member_set(obj, key, Value::str(sides.join(" ")))?;
        } else {
            ctx.member_set(obj, key, v)?;
        }
    }
    Ok(())
}
pub(super) fn operation(
    ctx: &mut Ctx,
    obj: Value,
    id: usize,
    intersection: bool,
    op: &str,
    args: &[Value],
) -> Js {
    let reg = registry(ctx);
    if op == "takeRecords" {
        return Ok(ctx.make_array(vec![]));
    }
    if op != "disconnect" {
        let Some(node) = target(ctx, args)? else {
            return Ok(Undefined);
        };
        if op == "observe" {
            retain(ctx, id, obj)?;
            reg.geometry
                .borrow_mut()
                .entry(id)
                .or_insert_with(|| Observation {
                    intersection,
                    targets: BTreeMap::new(),
                })
                .targets
                .entry(node.0)
                .or_default();
            return Ok(Undefined);
        }
        if let Some(obs) = reg.geometry.borrow_mut().get_mut(&id) {
            obs.targets.remove(&node.0);
            if !obs.targets.is_empty() {
                return Ok(Undefined);
            }
        }
    }
    reg.geometry.borrow_mut().remove(&id);
    retain(ctx, id, Undefined)?;
    Ok(Undefined)
}
fn targets(ctx: &mut Ctx, frames: bool) -> Vec<(bool, usize, NodeId)> {
    let reg = registry(ctx);
    let mut out = vec![];
    for (&id, obs) in reg.geometry.borrow().iter() {
        if !frames || obs.intersection {
            out.extend(
                obs.targets
                    .keys()
                    .map(|&n| (obs.intersection, id, NodeId(n))),
            );
        }
    }
    out
}
fn observed(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let mut list = vec![];
    let mut options = BTreeMap::new();
    for (io, id, n) in targets(ctx, false) {
        let mut fields = vec![
            ("kind", Value::str(if io { "io" } else { "ro" })),
            ("observerId", Num(id as f64)),
            ("nodeId", Num(n.0 as f64)),
        ];
        if io {
            if let std::collections::btree_map::Entry::Vacant(entry) = options.entry(id) {
                let obj = observer(ctx, id)?;
                let width = number(ctx, &ctx.global_this(), "innerWidth")?;
                let edges = margins(ctx, &obj, width)?;
                let thresholds = ctx.member_get(&obj, "thresholds")?;
                entry.insert((edges, thresholds));
            }
            let (edges, thresholds) = &options[&id];
            fields.extend(
                ["mt", "mr", "mb", "ml"]
                    .into_iter()
                    .zip(edges.iter().copied().map(Num)),
            );
            fields.push(("thresholds", thresholds.clone()));
        }
        list.push(object(ctx, &fields)?);
    }
    Ok(ctx.make_array(list))
}
#[derive(Default, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
impl Rect {
    fn read(ctx: &mut Ctx, v: &Value, [x, y, w, h]: [&str; 4]) -> Js<Self> {
        Ok(Self {
            x: number(ctx, v, x)?,
            y: number(ctx, v, y)?,
            w: number(ctx, v, w)?,
            h: number(ctx, v, h)?,
        })
    }
    fn value(self, ctx: &mut Ctx) -> Js {
        let Self { x, y, w, h } = self;
        object(
            ctx,
            &[
                ("x", Num(x)),
                ("y", Num(y)),
                ("width", Num(w)),
                ("height", Num(h)),
                ("left", Num(x)),
                ("top", Num(y)),
                ("right", Num(x + w)),
                ("bottom", Num(y + h)),
            ],
        )
    }
    fn resize(self, ctx: &mut Ctx, target: Value) -> Js {
        let rect = self.value(ctx)?;
        let size = object(
            ctx,
            &[("inlineSize", Num(self.w)), ("blockSize", Num(self.h))],
        )?;
        let sizes = ctx.make_array(vec![size]);
        object(
            ctx,
            &[
                ("target", target),
                ("contentRect", rect),
                ("borderBoxSize", sizes.clone()),
                ("contentBoxSize", sizes.clone()),
                ("devicePixelContentBoxSize", sizes),
            ],
        )
    }
    fn intersection(
        self,
        ctx: &mut Ctx,
        target: Value,
        root: Rect,
        clip: Option<Rect>,
        ratio: f64,
    ) -> Js {
        let bounds = self.value(ctx)?;
        let viewport = root.value(ctx)?;
        let visible = clip.unwrap_or_default().value(ctx)?;
        let time = call(ctx, "__loopNow", &[])?;
        let fields = object(
            ctx,
            &[
                ("target", target),
                ("isIntersecting", Bool(clip.is_some())),
                // Visibility tracking is not enabled by the geometry observer.
                ("isVisible", Bool(false)),
                ("intersectionRatio", Num(ratio)),
                ("boundingClientRect", bounds),
                ("intersectionRect", visible),
                ("rootBounds", viewport),
                ("time", time),
            ],
        )?;
        let entry = ctx.new_object_with_proto(&collections::root(ctx, "intersection.prototype"));
        ctx.invoke(
            collections::root(ctx, "collections.set"),
            collections::root(ctx, "intersection.entries"),
            &[entry.clone(), fields],
        )?;
        Ok(entry)
    }
}
type Batches = BTreeMap<(bool, usize), Vec<Value>>;
fn send(ctx: &mut Ctx, batches: Batches) -> Js<()> {
    for ((resize, id), entries) in batches {
        let obj = observer(ctx, id)?;
        if matches!(obj, Undefined) {
            continue;
        }
        let batch = ctx.make_array(entries);
        dispatch(
            ctx,
            if resize {
                "ResizeObserver"
            } else {
                "IntersectionObserver"
            },
            obj,
            batch,
        );
    }
    Ok(())
}
const KEYS: [&str; 4] = ["x", "y", "width", "height"];
fn deliver(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let mut batches = Batches::new();
    for item in items(ctx, arg(args, 0))? {
        let id = number(ctx, &item, "observerId")? as usize;
        let io = &*field(ctx, &item, "kind")? == "io";
        if !registry(ctx)
            .geometry
            .borrow()
            .get(&id)
            .is_some_and(|obs| obs.intersection == io)
        {
            continue;
        }
        let v = ctx.member_get(&item, "nodeId")?;
        let Some(n) = wrappers::node_id(ctx, &v) else {
            continue;
        };
        let el = wrap(ctx, n)?;
        let rect = Rect::read(ctx, &item, KEYS)?;
        let entry = if io {
            let root = Rect {
                w: number(ctx, &item, "rootW")?,
                h: number(ctx, &item, "rootH")?,
                x: ctx
                    .member_get(&item, "rootX")?
                    .as_num_opt()
                    .unwrap_or_default(),
                y: ctx
                    .member_get(&item, "rootY")?
                    .as_num_opt()
                    .unwrap_or_default(),
            };
            let clip = if flag(ctx, &item, "isIntersecting")? {
                Some(Rect::read(ctx, &item, ["ix", "iy", "iw", "ih"])?)
            } else {
                None
            };
            let ratio = ctx
                .member_get(&item, "intersectionRatio")?
                .as_num_opt()
                .unwrap_or_default();
            rect.intersection(ctx, el, root, clip, ratio)?
        } else {
            rect.resize(ctx, el)?
        };
        batches.entry((!io, id)).or_default().push(entry);
    }
    send(ctx, batches)?;
    Ok(Undefined)
}
fn frame(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let g = ctx.global_this();
    let root = Rect {
        w: number(ctx, &g, "innerWidth")?,
        h: number(ctx, &g, "innerHeight")?,
        ..Default::default()
    };
    let mut batches = Batches::new();
    let reg = registry(ctx);
    for (_, id, n) in targets(ctx, true) {
        let obj = observer(ctx, id)?;
        if matches!(obj, Undefined) {
            continue;
        }
        let el = wrap(ctx, n)?;
        let bounds = invoke(ctx, &el, "getBoundingClientRect", &[])?;
        let b = Rect::read(ctx, &bounds, KEYS)?;
        let [top, right, bottom, left] = margins(ctx, &obj, root.w)?;
        let root = Rect {
            x: -left,
            y: -top,
            w: root.w + left + right,
            h: root.h + top + bottom,
        };
        let x = b.x.max(root.x);
        let y = b.y.max(root.y);
        let w = (root.x + root.w).min(b.x + b.w) - x;
        let h = (root.y + root.h).min(b.y + b.h) - y;
        let visible = w >= 0. && h >= 0. && flag(ctx, &el, "isConnected")?;
        let ratio = if !visible {
            0.
        } else if b.w * b.h == 0. {
            1.
        } else {
            w * h / (b.w * b.h)
        };
        let thresholds = ctx.member_get(&obj, "thresholds")?;
        let mut level = 0;
        for v in items(ctx, &thresholds)? {
            if ratio >= ctx.coerce_number(&v)? {
                level += 1;
            }
        }
        {
            let mut map = reg.geometry.borrow_mut();
            let Some(last) = map.get_mut(&id).and_then(|o| o.targets.get_mut(&n.0)) else {
                continue;
            };
            if last.replace((visible, level)) == Some((visible, level)) {
                continue;
            }
        }
        let entry = b.intersection(ctx, el, root, visible.then_some(Rect { x, y, w, h }), ratio)?;
        batches.entry((false, id)).or_default().push(entry);
    }
    let any = !batches.is_empty();
    send(ctx, batches)?;
    Ok(Bool(any))
}
fn install_entry(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let ctor =
        wrappers::Interfaces::new(ctx)?.define(ctx, "IntersectionObserverEntry", None, true)?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    let weak = global(ctx, "WeakMap")?;
    let entries = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(g, "intersection.entries", entries);
    ctx.set_realm_value_for_host(g, "intersection.prototype", proto.clone());
    for key in [
        "time",
        "rootBounds",
        "boundingClientRect",
        "intersectionRect",
        "isIntersecting",
        "isVisible",
        "intersectionRatio",
        "target",
    ] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, this, _| {
                let fields = ctx.invoke(
                    root(ctx, "collections.get"),
                    root(ctx, "intersection.entries"),
                    &[this],
                )?;
                if matches!(fields, Undefined) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                ctx.member_get(&fields, key)
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    install_entry(ctx, g)?;
    for (name, n, f) in [
        (
            "__frameIntersections",
            0,
            frame as fn(&mut Ctx, Value, &[Value]) -> Js,
        ),
        ("__observedTargets", 0, observed),
        ("__deliverObservations", 1, deliver),
    ] {
        let f = ctx.new_native_fn(name, n, Rc::new(f));
        set_host_value(ctx, name, f)?;
    }
    Ok(())
}
