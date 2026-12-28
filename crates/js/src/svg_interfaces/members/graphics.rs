//! Shared SVG bounds for DOM geometry, intersection queries and pointer hits.
use super::*;
use dom::NodeId;
use matrix::Matrix;
#[derive(Clone, Copy, Default)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
impl Rect {
    fn from([x, y, w, h]: [f64; 4]) -> Self {
        Self { x, y, w, h }
    }
    fn read(ctx: &mut Ctx, obj: &Value) -> Js<Self> {
        Ok(Self::from([
            field(ctx, obj, "x")?,
            field(ctx, obj, "y")?,
            field(ctx, obj, "width")?,
            field(ctx, obj, "height")?,
        ]))
    }
    fn object(self, ctx: &mut Ctx) -> Js {
        geometry::make(ctx, "SVGRect", &[self.x, self.y, self.w, self.h])
    }
    fn mapped(self, m: Matrix) -> Self {
        let mut low = [f64::INFINITY; 2];
        let mut high = [f64::NEG_INFINITY; 2];
        for x in [self.x, self.x + self.w] {
            for y in [self.y, self.y + self.h] {
                let p = m.point(x, y);
                for i in 0..2 {
                    low[i] = low[i].min(p[i]);
                    high[i] = high[i].max(p[i]);
                }
            }
        }
        Self::from([low[0], low[1], high[0] - low[0], high[1] - low[1]])
    }
    fn union(self, b: Self) -> Self {
        let x = self.x.min(b.x);
        let y = self.y.min(b.y);
        Self::from([
            x,
            y,
            (self.x + self.w).max(b.x + b.w) - x,
            (self.y + self.h).max(b.y + b.h) - y,
        ])
    }
    fn overlaps(self, b: Self) -> bool {
        self.x < b.x + b.w && self.y < b.y + b.h && self.x + self.w > b.x && self.y + self.h > b.y
    }
}
fn field(ctx: &mut Ctx, obj: &Value, name: &str) -> Js<f64> {
    let v = ctx.member_get(obj, name)?;
    ctx.coerce_number(&v)
}
fn node(ctx: &mut Ctx, el: &Value) -> Js<NodeId> {
    let n = ctx.member_get(el, "__node")?;
    wrappers::node_id(ctx, &n).ok_or_else(|| ctx.make_error("TypeError", "Expected SVG element"))
}
fn wrap(ctx: &mut Ctx, id: NodeId) -> Js {
    ctx.invoke(root(ctx, "svg.nodeFor"), Undefined, &[Num(id.0 as f64)])
}
fn tag(ctx: &mut Ctx, id: NodeId) -> String {
    match &host_state(ctx).doc.borrow().get(id).data {
        dom::NodeData::Element(e) if e.namespace.as_deref() == Some(elements::NS) => {
            e.tag.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}
fn raw(ctx: &mut Ctx, id: NodeId, key: &str) -> String {
    match &host_state(ctx).doc.borrow().get(id).data {
        dom::NodeData::Element(e) => e.attrs.get(key).cloned().unwrap_or_default(),
        _ => String::new(),
    }
}
fn num(ctx: &mut Ctx, id: NodeId, key: &str) -> f64 {
    geometry::length(&raw(ctx, id, key)).0
}
fn transform(ctx: &mut Ctx, id: NodeId) -> Matrix {
    values::transforms(&raw(ctx, id, "transform"))
        .iter()
        .fold(Matrix::IDENTITY, |m, (kind, v)| {
            m.product(Matrix::transform(kind, v).0)
        })
}
fn ctm(ctx: &mut Ctx, mut id: NodeId) -> Js<Matrix> {
    let mut m = Matrix::IDENTITY;
    loop {
        match tag(ctx, id).as_str() {
            "" => break,
            "svg" => {
                let v = animation::vector(&raw(ctx, id, "viewBox"));
                if v.len() == 4 && v[2] > 0. && v[3] > 0. {
                    let rect = ctx.member_get(&ctx.global_this(), "__rect")?;
                    let r = ctx.invoke(rect, Undefined, &[Num(id.0 as f64)])?;
                    let mut size = [v[2], v[3]];
                    for (i, key) in ["width", "height"].iter().enumerate() {
                        let mut n = if r.boolean_value(ctx) {
                            field(ctx, &r, key)?
                        } else {
                            0.
                        };
                        if !n.is_finite() || n <= 0. {
                            n = num(ctx, id, key)
                        }
                        if n > 0. {
                            size[i] = n
                        }
                    }
                    let s = (size[0] / v[2]).min(size[1] / v[3]);
                    m = Matrix([s, 0., 0., s, -v[0] * s, -v[1] * s]).product(m);
                }
                break;
            }
            _ => m = transform(ctx, id).product(m),
        }
        let Some(parent) = host_state(ctx).doc.borrow().get(id).parent else {
            break;
        };
        id = parent;
    }
    Ok(m)
}
/// SVG graphics inside a viewport are painted by SVG rather than by
/// layout. Project their local bounds into the outer CSS box.
pub(crate) fn client_rect(ctx: &mut Ctx, id: NodeId) -> Js<Option<[f64; 4]>> {
    let name = tag(ctx, id);
    if name == "svg"
        || !(graphic(&name) || container(&name) || matches!(name.as_str(), "tspan" | "textpath"))
    {
        return Ok(None);
    }
    let mut root = id;
    loop {
        let name = tag(ctx, root);
        if name == "svg" {
            break;
        }
        if name.is_empty()
            || matches!(
                name.as_str(),
                "defs" | "symbol" | "marker" | "clippath" | "mask"
            )
        {
            return Ok(None);
        }
        let el = wrap(ctx, root)?;
        if style(ctx, &el, "display")? == "none" {
            return Ok(None);
        }
        let Some(parent) = host_state(ctx).doc.borrow().get(root).parent else {
            return Ok(None);
        };
        root = parent;
    }
    let rect = ctx.member_get(&ctx.global_this(), "__rect")?;
    let viewport = ctx.invoke(rect, Undefined, &[Num(root.0 as f64)])?;
    if viewport.as_obj().is_none() {
        return Ok(None);
    }
    let b = bounds(ctx, id)?.mapped(ctm(ctx, id)?);
    Ok(Some([
        field(ctx, &viewport, "left")? + b.x,
        field(ctx, &viewport, "top")? + b.y,
        b.w,
        b.h,
    ]))
}

fn style(ctx: &mut Ctx, el: &Value, name: &str) -> Js<String> {
    let v = computed::query(ctx, el, name)?;
    Ok(ctx.coerce_string(&v)?.to_string())
}
fn count(ctx: &mut Ctx, el: &Value) -> Js<f64> {
    let v = ctx.member_get(el, "textContent")?;
    Ok(match v {
        Value::Str(s) => primitives::decode_lumen_string(&s).encode_utf16().count() as f64,
        _ => 0.,
    })
}
fn shape(name: &str) -> bool {
    matches!(
        name,
        "path" | "rect" | "circle" | "ellipse" | "line" | "polygon" | "polyline"
    )
}
fn graphic(name: &str) -> bool {
    shape(name) || matches!(name, "text" | "image" | "use")
}
fn container(name: &str) -> bool {
    matches!(name, "g" | "svg" | "a" | "switch" | "symbol" | "marker")
}
fn children(ctx: &mut Ctx, id: NodeId) -> Vec<NodeId> {
    host_state(ctx).doc.borrow().get(id).children.clone()
}

// Evaluate post-order with an explicit stack. A <use> may refer to one of
// its ancestors, so only follow references outside the active path.
fn bounds(ctx: &mut Ctx, id: NodeId) -> Js<Rect> {
    enum Step {
        Enter(NodeId),
        Finish(NodeId, usize, bool),
    }
    let mut active = std::collections::HashSet::new();
    let mut stack = vec![Step::Enter(id)];
    let mut out: Vec<(NodeId, Rect)> = vec![];
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(id) => {
                if !active.insert(id) {
                    continue;
                }
                let name = tag(ctx, id);
                let r = if shape(&name) {
                    let el = wrap(ctx, id)?;
                    Rect::from(geometry::bounds(ctx, &el)?)
                } else if matches!(name.as_str(), "text" | "textpath" | "tref" | "tspan") {
                    let el = wrap(ctx, id)?;
                    let mut fs =
                        geometry::length(&style(ctx, &el, "font-size").unwrap_or_default()).0;
                    if fs == 0. {
                        fs = 16.
                    }
                    Rect::from([
                        num(ctx, id, "x"),
                        num(ctx, id, "y") - 0.8 * fs,
                        count(ctx, &el)? * fs,
                        fs,
                    ])
                } else if name == "use" {
                    let el = wrap(ctx, id)?;
                    let target = elements::target(ctx, &el)?;
                    if target.boolean_value(ctx) {
                        let linked = node(ctx, &target)?;
                        stack.push(Step::Finish(id, out.len(), true));
                        stack.push(Step::Enter(linked));
                        continue;
                    }
                    Rect::default()
                } else if container(&name) {
                    stack.push(Step::Finish(id, out.len(), false));
                    for child in children(ctx, id) {
                        let name = tag(ctx, child);
                        if graphic(&name) || container(&name) {
                            stack.push(Step::Enter(child))
                        }
                    }
                    continue;
                } else {
                    Rect::default()
                };
                active.remove(&id);
                out.push((id, r));
            }
            Step::Finish(id, start, reference) => {
                let mut total: Option<Rect> = None;
                for (child, mut r) in out.drain(start..) {
                    if reference {
                        r.x += num(ctx, id, "x");
                        r.y += num(ctx, id, "y");
                    } else {
                        if r.w == 0. && r.h == 0. && !shape(&tag(ctx, child)) {
                            continue;
                        }
                        r = r.mapped(transform(ctx, child));
                    }
                    total = Some(total.map_or(r, |a| a.union(r)));
                }
                active.remove(&id);
                out.push((id, total.unwrap_or_default()));
            }
        }
    }
    Ok(out.pop().unwrap().1)
}
fn viewport(ctx: &mut Ctx, id: NodeId) -> Js<Rect> {
    Ok(bounds(ctx, id)?.mapped(ctm(ctx, id)?))
}
fn hit(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let [el, x, y, ..] = args else {
        return Ok(Null);
    };
    if !el.boolean_value(ctx) {
        return Ok(Null);
    }
    let id = node(ctx, el)?;
    let x = ctx.coerce_number(x)?;
    let y = ctx.coerce_number(y)?;
    match hit_node(ctx, id, x, y)? {
        Some(hit) => wrap(ctx, hit),
        None => Ok(Null),
    }
}

/// Layout owns the clipped viewport. SVG descendants are painted into that
/// viewport without CSS boxes, so test them in reverse paint order.
pub(crate) fn hit_node(ctx: &mut Ctx, id: NodeId, x: f64, y: f64) -> Js<Option<NodeId>> {
    if tag(ctx, id) != "svg" {
        return Ok(None);
    }
    let rect = ctx.member_get(&ctx.global_this(), "__rect")?;
    let r = ctx.invoke(rect, Undefined, &[Num(id.0 as f64)])?;
    if r.as_obj().is_none() {
        return Ok(None);
    }
    let x = x - field(ctx, &r, "left")?;
    let y = y - field(ctx, &r, "top")?;
    let mut stack = children(ctx, id);
    while let Some(n) = stack.pop() {
        let name = tag(ctx, n);
        if !graphic(&name) && !matches!(name.as_str(), "g" | "a" | "svg" | "switch") {
            continue;
        }
        let el = wrap(ctx, n)?;
        if style(ctx, &el, "display")? == "none" {
            continue;
        }
        if !graphic(&name) {
            stack.extend(children(ctx, n));
            continue;
        }
        if name == "rect" {
            if rect_hit(ctx, n, &el, x, y)? {
                return Ok(Some(n));
            }
        } else {
            let b = viewport(ctx, n)?;
            if x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h {
                return Ok(Some(n));
            }
        }
    }
    Ok(None)
}

fn rect_hit(ctx: &mut Ctx, id: NodeId, el: &Value, x: f64, y: f64) -> Js<bool> {
    let Some(inverse) = ctm(ctx, id)?.inverse() else {
        return Ok(false);
    };
    let [x, y] = inverse.point(x, y);
    let b = bounds(ctx, id)?;
    if b.w <= 0. || b.h <= 0. {
        return Ok(false);
    }
    let prop = |ctx: &mut Ctx, key: &str| {
        presentation::computed(ctx, el, key).map(|v| v.unwrap_or_default())
    };
    let events = prop(ctx, "pointer-events")?;
    if events == "none"
        || ((events.starts_with("visible") || events == "auto")
            && prop(ctx, "visibility")? != "visible")
    {
        return Ok(false);
    }
    let painted = matches!(events.as_str(), "auto" | "visiblepainted" | "painted");
    let fill = !matches!(events.as_str(), "stroke" | "visiblestroke")
        && (!painted || prop(ctx, "fill")? != "none");
    // Signed distance to the closest axis-aligned edge in local coordinates.
    // Both edges of the centered stroke are inclusive, including miter corners.
    let distance = (x - b.x).min(b.x + b.w - x).min(y - b.y).min(b.y + b.h - y);
    if fill && distance >= 0. {
        return Ok(true);
    }
    if matches!(events.as_str(), "fill" | "visiblefill" | "bounding-box")
        || (painted && prop(ctx, "stroke")? == "none")
    {
        return Ok(false);
    }
    let width = geometry::length(&prop(ctx, "stroke-width")?).0;
    Ok(width > 0. && distance.abs() <= width * 0.5)
}
fn intersection(ctx: &mut Ctx, el: Value, args: &[Value]) -> Js {
    let rect = Rect::read(ctx, &args[0])?;
    let root = if args[1].boolean_value(ctx) {
        &args[1]
    } else {
        &el
    };
    let id = node(ctx, root)?;
    let mut stack: Vec<_> = children(ctx, id).into_iter().rev().collect();
    let mut out = vec![];
    while let Some(n) = stack.pop() {
        let name = tag(ctx, n);
        if matches!(
            name.as_str(),
            "" | "defs"
                | "clippath"
                | "mask"
                | "symbol"
                | "marker"
                | "pattern"
                | "lineargradient"
                | "radialgradient"
                | "filter"
        ) {
            continue;
        }
        let obj = wrap(ctx, n)?;
        if style(ctx, &obj, "display").unwrap_or_default() == "none" {
            continue;
        }
        if graphic(&name) {
            let mut pe = style(ctx, &obj, "pointer-events").unwrap_or_default();
            if pe.is_empty() {
                pe = raw(ctx, n, "pointer-events")
            }
            if pe != "none" && viewport(ctx, n)?.overlaps(rect) {
                out.push(obj)
            }
        }
        if name != "use" {
            stack.extend(children(ctx, n).into_iter().rev());
        }
    }
    Ok(ctx.make_array(out))
}
fn text(ctx: &mut Ctx, el: Value, args: &[Value], op: &str) -> Js {
    let n = count(ctx, &el)?;
    if op == "getNumberOfChars" {
        return Ok(Num(n));
    }
    let id = node(ctx, &el)?;
    let b = bounds(ctx, id)?;
    let w = b.w / n.max(1.);
    if op == "getCharNumAtPosition" {
        let Some(p) = args.first().filter(|v| v.boolean_value(ctx)) else {
            return Ok(Num(-1.));
        };
        let i = ((field(ctx, p, "x")? - b.x) / w).floor();
        return Ok(Num(if i >= 0. && i < n { i } else { -1. }));
    }
    let i = ctx.coerce_number(args.first().unwrap_or(&Num(0.)))?;
    match op {
        "getComputedTextLength" => Ok(Num(b.w)),
        "getSubStringLength" => Ok(Num(w * (n - i).min(ctx.coerce_number(&args[1])?).max(0.))),
        "getRotationOfChar" => {
            let list = animation::vector(&raw(ctx, id, "rotate"));
            Ok(Num(list
                .get(i as usize)
                .or_else(|| list.last())
                .copied()
                .unwrap_or_default()))
        }
        "getExtentOfChar" => geometry::make(ctx, "SVGRect", &[b.x + i * w, b.y, w, b.h]),
        _ => geometry::make(
            ctx,
            "SVGPoint",
            &[
                b.x + (i + f64::from(op == "getEndPositionOfChar")) * w,
                b.y + b.h,
            ],
        ),
    }
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let p = proto(ctx, "SVGTextContentElement")?;
    for (op, n) in [
        ("getNumberOfChars", 0),
        ("getComputedTextLength", 0),
        ("getSubStringLength", 2),
        ("getRotationOfChar", 1),
        ("getStartPositionOfChar", 1),
        ("getEndPositionOfChar", 1),
        ("getExtentOfChar", 1),
        ("getCharNumAtPosition", 0),
    ] {
        operation(
            ctx,
            &p,
            op,
            n,
            Rc::new(move |ctx, el, args| text(ctx, el, args, op)),
        )?;
    }
    let p = proto(ctx, "SVGGraphicsElement")?;
    for op in ["getCTM", "getScreenCTM", "getBBox"] {
        operation(
            ctx,
            &p,
            op,
            0,
            Rc::new(move |ctx, el, _| {
                let id = node(ctx, &el)?;
                if op == "getBBox" {
                    bounds(ctx, id)?.object(ctx)
                } else {
                    ctm(ctx, id)?.object(ctx)
                }
            }),
        )?;
    }
    let p = proto(ctx, "SVGGeometryElement")?;
    for key in ["isPointInFill", "isPointInStroke"] {
        operation(ctx, &p, key, 0, Rc::new(|_, _, _| Ok(Bool(false))))?;
    }
    reflected(
        ctx,
        "SVGGeometryElement",
        "pathLength",
        Property::Number(0.),
    )?;
    let p = proto(ctx, "SVGSVGElement")?;
    for op in ["checkIntersection", "checkEnclosure"] {
        operation(
            ctx,
            &p,
            op,
            2,
            Rc::new(move |ctx, _, args| {
                let id = node(ctx, &args[0])?;
                let b = viewport(ctx, id)?;
                let r = Rect::read(ctx, &args[1])?;
                Ok(Bool(if op == "checkIntersection" {
                    b.overlaps(r)
                } else {
                    b.x >= r.x && b.y >= r.y && b.x + b.w <= r.x + r.w && b.y + b.h <= r.y + r.h
                }))
            }),
        )?;
    }
    operation(ctx, &p, "getIntersectionList", 2, Rc::new(intersection))?;
    operation(
        ctx,
        &p,
        "getEnclosureList",
        2,
        Rc::new(|ctx, _, _| Ok(ctx.make_array(vec![]))),
    )?;
    let f = ctx.new_native_fn("__svgHitTest", 3, Rc::new(hit));
    ctx.member_set(&ctx.global_this(), "__svgHitTest", f)?;
    Ok(())
}
