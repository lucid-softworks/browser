//! DOM ranges. Endpoints keep the actual wrapper (including foreign
//! documents) while comparisons and tree traversal use arena IDs.
use super::*;
use creation::document::wrap;
use dom::NodeId;
use mutations::character;
mod contents;
mod highlight;
pub(crate) mod live;
mod selection;

fn id(ctx: &mut Ctx, v: &Value) -> Option<NodeId> {
    if matches!(v, Null | Undefined) {
        return None;
    }
    let n = ctx.member_get(v, "__node").ok()?;
    wrappers::node_id(ctx, &n)
}
fn num(n: NodeId) -> Value {
    Num(n.0 as f64)
}
fn uint(ctx: &mut Ctx, v: &Value) -> Js<usize> {
    Ok(ctx.coerce_number(v)?.trunc().rem_euclid(4294967296.) as u32 as usize)
}
fn kind(ctx: &mut Ctx, n: NodeId) -> i32 {
    node_type(&host_state(ctx).doc.borrow().get(n).data)
}
fn length(ctx: &mut Ctx, n: NodeId) -> Js<usize> {
    match kind(ctx, n) {
        3 | 4 | 7 | 8 => {
            let v = call(ctx, "__textContent", &[num(n)])?;
            Ok(number(ctx, &v, "length")? as usize)
        }
        _ => Ok(host_state(ctx).doc.borrow().get(n).children.len()),
    }
}
fn parent(ctx: &mut Ctx, n: NodeId) -> Option<NodeId> {
    host_state(ctx).doc.borrow().get(n).parent
}
fn index(ctx: &mut Ctx, n: NodeId) -> Option<(NodeId, usize)> {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let p = doc.get(n).parent?;
    Some((p, doc.get(p).children.iter().position(|&id| id == n)?))
}
fn root(ctx: &mut Ctx, mut n: NodeId) -> NodeId {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    while let Some(p) = doc.get(n).parent {
        n = p
    }
    n
}
fn contains(ctx: &mut Ctx, a: NodeId, mut n: NodeId) -> bool {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    while n != a {
        let Some(p) = doc.get(n).parent else {
            return false;
        };
        n = p;
    }
    true
}
fn common(ctx: &mut Ctx, mut a: NodeId, b: NodeId) -> Option<NodeId> {
    while !contains(ctx, a, b) {
        a = parent(ctx, a)?;
    }
    Some(a)
}
fn invalid(ctx: &mut Ctx) -> Value {
    exception(ctx, "InvalidNodeTypeError", "Invalid boundary container.")
}
fn wrong(ctx: &mut Ctx) -> Value {
    exception(
        ctx,
        "WrongDocumentError",
        "The object is in the wrong document.",
    )
}
fn required(ctx: &mut Ctx, v: &Value, op: &str) -> Js<Option<NodeId>> {
    let n = id(ctx, v);
    if n.is_none() {
        let ctor = global(ctx, "Node")?;
        if !ctx.instance_of_value(v, &ctor)? {
            return Err(ctx.make_error(
                "TypeError",
                format!("Failed to execute '{op}' on 'Range': parameter 1 is not of type 'Node'."),
            ));
        }
    }
    Ok(n)
}
#[derive(Clone)]
struct Point {
    node: Value,
    id: Option<NodeId>,
    offset: usize,
}
impl Point {
    fn new(ctx: &mut Ctx, node: Value, offset: usize) -> Self {
        Self {
            id: id(ctx, &node),
            node,
            offset,
        }
    }
    fn read(ctx: &mut Ctx, r: &Value, start: bool) -> Js<Self> {
        let node = ctx.member_get(r, if start { "_sc" } else { "_ec" })?;
        let offset = number(ctx, r, if start { "_so" } else { "_eo" })? as u32 as usize;
        Ok(Self::new(ctx, node, offset))
    }
    fn write(&self, ctx: &mut Ctx, r: &Value, start: bool) -> Js<()> {
        ctx.member_set(r, if start { "_sc" } else { "_ec" }, self.node.clone())?;
        ctx.member_set(
            r,
            if start { "_so" } else { "_eo" },
            Num(self.offset as f64),
        )
    }
    fn valid(ctx: &mut Ctx, node: &Value, v: &Value, op: &str) -> Js<Self> {
        let id = required(ctx, node, op)?;
        if id.is_some_and(|n| kind(ctx, n) == 10) {
            return Err(invalid(ctx));
        }
        let offset = uint(ctx, v)?;
        if offset
            > match id {
                Some(n) => length(ctx, n)?,
                None => 0,
            }
        {
            return Err(exception(
                ctx,
                "IndexSizeError",
                &format!("The offset {offset} is larger than the node's length."),
            ));
        }
        Ok(Self {
            node: node.clone(),
            id,
            offset,
        })
    }
    fn same(&self, ctx: &Ctx, other: &Self) -> bool {
        self.offset == other.offset && ctx.values_strict_equal(&self.node, &other.node)
    }
    fn same_root(&self, ctx: &mut Ctx, other: &Self) -> bool {
        match (self.id, other.id) {
            (Some(a), Some(b)) => root(ctx, a) == root(ctx, b),
            _ => ctx.values_strict_equal(&self.node, &other.node),
        }
    }
    fn cmp(&self, ctx: &mut Ctx, other: &Self) -> i8 {
        if self.id == other.id {
            return self.offset.cmp(&other.offset) as i8;
        }
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let path = |p: &Point| {
            let mut parts = p.id.map(|id| tree::path(&doc, id).1).unwrap_or_default();
            parts.push(p.offset);
            parts
        };
        path(self).cmp(&path(other)) as i8
    }
    fn set(&self, ctx: &mut Ctx, r: &Value, start: bool) -> Js<()> {
        let opposite = Self::read(ctx, r, !start)?;
        if !self.same_root(ctx, &opposite) || self.cmp(ctx, &opposite) == if start { 1 } else { -1 }
        {
            self.write(ctx, r, !start)?;
        }
        self.write(ctx, r, start)
    }
}
fn pair(ctx: &mut Ctx, r: &Value) -> Js<(Point, Point)> {
    Ok((Point::read(ctx, r, true)?, Point::read(ctx, r, false)?))
}
fn assign(ctx: &mut Ctx, r: &Value, a: &Point, b: &Point) -> Js<()> {
    a.write(ctx, r, true)?;
    b.write(ctx, r, false)
}
fn create(ctx: &mut Ctx) -> Js {
    let ctor = global(ctx, "Range")?;
    ctx.construct_value(ctor, &[])
}
fn init(ctx: &mut Ctx, r: &Value, _: &[Value]) -> Js {
    let doc = global(ctx, "document")?;
    let p = Point::new(ctx, doc, 0);
    assign(ctx, r, &p, &p)?;
    live::register(ctx, r);
    Ok(Undefined)
}
fn static_init(ctx: &mut Ctx, r: &Value, args: &[Value]) -> Js {
    let opts = arg(args, 0);
    if matches!(opts, Null | Undefined) {
        return Err(ctx.make_error("TypeError", "StaticRange requires an initializer"));
    }
    for (key, name) in [
        ("startContainer", "_sc"),
        ("startOffset", "_so"),
        ("endContainer", "_ec"),
        ("endOffset", "_eo"),
    ] {
        let v = ctx.member_get(opts, key)?;
        if matches!(v, Undefined) {
            return Err(ctx.make_error("TypeError", format!("StaticRange requires {key}")));
        }
        let v = if key.ends_with("Offset") {
            Num(uint(ctx, &v)? as f64)
        } else {
            let t = if let Some(n) = id(ctx, &v) {
                kind(ctx, n)
            } else {
                ctx.member_get(&v, "nodeType")?.as_num_opt().unwrap_or(-1.) as i32
            };
            if t < 0 {
                return Err(ctx.make_error("TypeError", "Expected a Node"));
            }
            if matches!(t, 2 | 10) {
                return Err(invalid(ctx));
            }
            v
        };
        ctx.member_set(r, name, v)?;
    }
    Ok(Undefined)
}
fn get(ctx: &mut Ctx, r: Value, op: &str) -> Js {
    let key = match op {
        "startContainer" => "_sc",
        "endContainer" => "_ec",
        "startOffset" => "_so",
        "endOffset" => "_eo",
        _ => {
            let (a, b) = pair(ctx, &r)?;
            if op == "collapsed" {
                return Ok(Bool(a.same(ctx, &b)));
            }
            return match (a.id, b.id) {
                (Some(i), Some(j)) if i != j => match common(ctx, i, j) {
                    Some(n) => wrap(ctx, n),
                    None => Ok(a.node),
                },
                (None, _) => Ok(b.node),
                _ => Ok(a.node),
            };
        }
    };
    ctx.member_get(&r, key)
}
fn boundary(ctx: &mut Ctx, r: Value, op: &str, args: &[Value]) -> Js {
    let node = arg(args, 0);
    match op {
        "setStart" | "setEnd" => {
            Point::valid(ctx, node, arg(args, 1), op)?.set(ctx, &r, op == "setStart")?
        }
        "collapse" => {
            let start = node.boolean_value(ctx);
            Point::read(ctx, &r, start)?.write(ctx, &r, !start)?;
        }
        "compareBoundaryPoints" => {
            let h = uint(ctx, node)? as u16;
            if h > 3 {
                return Err(exception(
                    ctx,
                    "NotSupportedError",
                    "Invalid comparison method.",
                ));
            }
            let other = arg(args, 1);
            if matches!(other, Undefined | Null)
                || matches!(ctx.member_get(other, "_sc")?, Undefined)
            {
                return Err(ctx.make_error("TypeError", "Expected a Range"));
            }
            let a = Point::read(ctx, &r, matches!(h, 0 | 3))?;
            let b = Point::read(ctx, other, h < 2)?;
            if !a.same_root(ctx, &b) {
                return Err(wrong(ctx));
            }
            return Ok(Num(a.cmp(ctx, &b) as f64));
        }
        "comparePoint" | "isPointInRange" | "intersectsNode" => {
            let n = required(ctx, node, op)?;
            let (a, b) = pair(ctx, &r)?;
            let mut p = Point {
                node: node.clone(),
                id: n,
                offset: 0,
            };
            if !a.same_root(ctx, &p) {
                return if op == "comparePoint" {
                    Err(wrong(ctx))
                } else {
                    Ok(Bool(false))
                };
            }
            if op == "intersectsNode" {
                let Some((parent, i)) = n.and_then(|n| index(ctx, n)) else {
                    return Ok(Bool(true));
                };
                p.id = Some(parent);
                p.offset = i;
                if p.cmp(ctx, &b) >= 0 {
                    return Ok(Bool(false));
                }
                p.offset += 1;
                return Ok(Bool(p.cmp(ctx, &a) > 0));
            }
            let p = Point::valid(ctx, node, arg(args, 1), op)?;
            let v = if p.cmp(ctx, &a) < 0 {
                -1.
            } else if p.cmp(ctx, &b) > 0 {
                1.
            } else {
                0.
            };
            return Ok(if op == "comparePoint" {
                Num(v)
            } else {
                Bool(v == 0.)
            });
        }
        "selectNodeContents" => {
            let mut point = Point::valid(ctx, node, &Num(0.), op)?;
            point.write(ctx, &r, true)?;
            if let Some(n) = point.id {
                point.offset = length(ctx, n)?;
            }
            point.write(ctx, &r, false)?;
        }
        _ => {
            let n = required(ctx, node, op)?;
            let (parent, i) = n.and_then(|n| index(ctx, n)).ok_or_else(|| invalid(ctx))?;
            let mut p = Point {
                node: wrap(ctx, parent)?,
                id: Some(parent),
                offset: i,
            };
            if op == "selectNode" {
                p.write(ctx, &r, true)?;
                p.offset += 1;
                p.write(ctx, &r, false)?;
            } else {
                p.offset += usize::from(op.ends_with("After"));
                p.set(ctx, &r, op.starts_with("setStart"))?;
            }
        }
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    live::install(ctx, &g)?;
    for (name, arity, f) in [
        ("Range", 0, init as fn(&mut Ctx, &Value, &[Value]) -> Js),
        ("StaticRange", 1, static_init),
    ] {
        let ctor = constructor(ctx, name, arity, f)?;
        hidden(ctx, &g, name, ctor.clone())?;
        api.install(ctx, name, Some("AbstractRange"), false)?;
        let p = ctx.member_get(&ctor, "prototype")?;
        for key in [
            "startContainer",
            "endContainer",
            "startOffset",
            "endOffset",
            "collapsed",
            "commonAncestorContainer",
        ] {
            let f = ctx.new_native_fn(key, 0, Rc::new(move |ctx, r, _| get(ctx, r, key)));
            ctx.define_accessor_value(&p, key, Some(f), None, true);
        }
        if name == "StaticRange" {
            continue;
        }
        for (i, k) in [
            "START_TO_START",
            "START_TO_END",
            "END_TO_END",
            "END_TO_START",
        ]
        .into_iter()
        .enumerate()
        {
            hidden(ctx, &ctor, k, Num(i as f64))?;
            hidden(ctx, &p, k, Num(i as f64))?;
        }
        methods(
            ctx,
            &p,
            &[
                ("setStart", 2),
                ("setEnd", 2),
                ("setStartBefore", 1),
                ("setStartAfter", 1),
                ("setEndBefore", 1),
                ("setEndAfter", 1),
                ("collapse", 1),
                ("selectNode", 1),
                ("selectNodeContents", 1),
                ("compareBoundaryPoints", 2),
                ("comparePoint", 2),
                ("isPointInRange", 2),
                ("intersectsNode", 1),
            ],
            boundary,
        )?;
        contents::install(ctx, &p)?;
    }
    highlight::install(ctx, &g)?;
    selection::install(ctx, &g)
}
