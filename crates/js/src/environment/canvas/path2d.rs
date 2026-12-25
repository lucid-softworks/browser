//! Reusable canvas paths keep their own coordinates until painted.
use super::*;
use layout::svg::geometry::{flatten_path, Affine};
use lumen::embed::WeakObject;
use std::collections::HashMap;

#[derive(Default)]
struct Paths(RefCell<HashMap<usize, (WeakObject, Shared)>>);

fn paths(ctx: &Ctx) -> Rc<Paths> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("installed Path2D")
}

fn lookup(ctx: &Ctx, value: &Value) -> Option<Shared> {
    let addr = ctx.object_addr(value)?;
    let paths = paths(ctx);
    let map = paths.0.borrow();
    let (owner, data) = map.get(&addr)?;
    owner.upgrade()?;
    Some(data.clone())
}

pub(super) fn transformed(ctx: &Ctx, value: &Value, m: Matrix) -> Option<Lines> {
    let source = lookup(ctx, value)?;
    let mut lines = source.borrow().path.lines();
    for point in lines.iter_mut().flatten() {
        *point = m.apply(point[0], point[1]);
    }
    Some(lines)
}

fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let data = Shared::default();
    let source = arg(args, 0);
    if let Some(other) = lookup(ctx, source) {
        data.borrow_mut().path = other.borrow().path.clone();
    } else if !matches!(source, Undefined) {
        let d = ctx.coerce_string(source)?;
        let (lines, closed) = flatten_path(&d, &Affine::identity());
        for (points, close) in lines.into_iter().zip(closed) {
            let mut line: Vec<Point> = points
                .into_iter()
                .map(|(x, y)| [x as f64, y as f64])
                .collect();
            if close && line.first() != line.last() {
                line.push(line[0]);
            }
            data.borrow_mut().path.append(vec![line]);
        }
    }
    let paths = paths(ctx);
    let mut map = paths.0.borrow_mut();
    // Sweep dead wrappers before growing the table, without rooting JS objects.
    if map.len() == map.capacity() {
        map.retain(|_, (owner, _)| owner.upgrade().is_some());
    }
    map.insert(
        ctx.object_addr(obj).unwrap(),
        (WeakObject::new(obj).unwrap(), data),
    );
    Ok(Undefined)
}

fn method(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let data =
        lookup(ctx, &obj).ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
    if op != "addPath" {
        return geometry::apply(ctx, &data, op, args);
    }
    let mut matrix = Matrix::default();
    let transform = arg(args, 1);
    if !matches!(transform, Undefined | Null) {
        for (i, key) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
            let v = ctx.member_get(transform, key)?;
            if !matches!(v, Undefined) {
                matrix.0[i] = ctx.coerce_number(&v)?;
            }
        }
    }
    let lines = transformed(ctx, arg(args, 0), matrix)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected Path2D"))?;
    if matrix.0.iter().all(|n| n.is_finite()) {
        data.borrow_mut().path.append(lines);
    }
    Ok(Undefined)
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    ctx.set_realm_resource_for_host(&g, Rc::new(Paths::default()));
    let ctor = constructor(ctx, "Path2D", 0, init)?;
    ctx.member_set(&g, "Path2D", ctor)?;
    let proto = prototype(ctx, "Path2D")?;
    methods(ctx, &proto, geometry::PATH_METHODS, method)?;
    methods(ctx, &proto, &[("addPath", 1)], method)
}
