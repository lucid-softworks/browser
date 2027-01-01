//! Queries and fences have asynchronous visibility even with CPU rendering.
use super::*;
use std::cell::Cell;

const ANY_SAMPLES_PASSED: i32 = 0x8c2f;
const CONSERVATIVE: i32 = 0x8d6a;
const PRIMITIVES_WRITTEN: i32 = 0x8c88;
const CURRENT_QUERY: i32 = 0x8865;
const QUERY_RESULT: i32 = 0x8866;
const AVAILABLE: i32 = 0x8867;
const COMPLETE: i32 = 0x9117;
const SIGNALED: i32 = 0x9119;
const UNSIGNALED: i32 = 0x9118;
const WAIT_FAILED: i32 = 0x911d;
const ALREADY_SIGNALED: i32 = 0x911a;
const TIMEOUT_EXPIRED: i32 = 0x911b;

fn after_task(ctx: &mut Ctx) -> Js<Rc<Cell<bool>>> {
    let ready = Rc::new(Cell::new(false));
    let signal = ready.clone();
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |_, _, _| {
            signal.set(true);
            Ok(Undefined)
        }),
    );
    crate::timers::queue_task(ctx, task)?;
    Ok(ready)
}

#[derive(Default)]
struct Query {
    target: i32,
    deleted: bool,
    result: u32,
    ready: Rc<Cell<bool>>,
}
#[derive(Default)]
pub(super) struct Queries {
    pool: Pool<Query>,
    active: [Option<usize>; 2],
    fences: Pool<Option<Rc<Cell<bool>>>>,
}
impl Queries {
    pub(super) fn written(&mut self, n: u32) {
        if let Some(i) = self.active[1] {
            self.pool[i].result = self.pool[i].result.wrapping_add(n)
        }
    }
    pub(super) fn passed(&mut self) {
        if let Some(i) = self.active[0] {
            self.pool[i].result = 1
        }
    }
}
impl Gl {
    pub(in super::super) fn sample_passed(&mut self) {
        if let Some(v) = &mut self.v2 {
            v.queries.passed()
        }
    }
    pub(super) fn query_call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let b = arg(args, 1);
        let n = |ctx: &mut Ctx, v: &Value| ctx.coerce_number(v).map(int);
        let q = &mut self.v2.as_mut().unwrap().queries;
        match op {
            "createQuery" => q.pool.add_reusing(
                ctx,
                "WebGLQuery",
                Query::default(),
                &mut self.error,
                |i, _| q.active.contains(&Some(i)),
            ),
            "isQuery" => {
                Ok(Bool(q.pool.find(ctx, a).is_some_and(|i| {
                    !q.pool[i].deleted && q.pool[i].target != 0
                })))
            }
            "deleteQuery" => {
                if matches!(a, Null) {
                    return Ok(Undefined);
                }
                let Some(i) = q.pool.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                q.pool[i].deleted = true;
                for slot in &mut q.active {
                    if *slot == Some(i) {
                        *slot = None
                    }
                }
                Ok(Undefined)
            }
            "getQueryParameter" => {
                let Some(i) = q.pool.find(ctx, a).filter(|&i| {
                    !q.pool[i].deleted && q.pool[i].target != 0 && !q.active.contains(&Some(i))
                }) else {
                    self.fail(INVALID_OPERATION)?;
                    return Ok(Null);
                };
                let query = &q.pool[i];
                match n(ctx, b)? {
                    AVAILABLE => Ok(Bool(query.ready.get())),
                    QUERY_RESULT if !query.ready.get() => Ok(Null),
                    QUERY_RESULT => Ok(Num(query.result.into())),
                    _ => {
                        self.fail(INVALID_ENUM)?;
                        Ok(Null)
                    }
                }
            }
            "getQuery" | "beginQuery" | "endQuery" => {
                let target = n(ctx, a)?;
                let slot = match target {
                    ANY_SAMPLES_PASSED | CONSERVATIVE => 0,
                    PRIMITIVES_WRITTEN => 1,
                    _ => return self.fail(INVALID_ENUM),
                };
                let current = q.active[slot].filter(|&i| q.pool[i].target == target);
                if op == "getQuery" {
                    if n(ctx, b)? != CURRENT_QUERY {
                        self.fail(INVALID_ENUM)?;
                        return Ok(Null);
                    }
                    return Ok(q.pool.value(current));
                }
                if op == "beginQuery" {
                    let Some(i) = q.pool.find(ctx, b) else {
                        return self.fail(INVALID_OPERATION);
                    };
                    let query = &mut q.pool[i];
                    if q.active[slot].is_some()
                        || query.deleted
                        || query.target != 0 && query.target != target
                    {
                        return self.fail(INVALID_OPERATION);
                    }
                    query.target = target;
                    query.result = 0;
                    q.active[slot] = Some(i);
                } else {
                    let Some(i) = current else {
                        return self.fail(INVALID_OPERATION);
                    };
                    q.pool[i].ready = after_task(ctx)?;
                    q.active[slot] = None;
                }
                Ok(Undefined)
            }
            "fenceSync" => {
                if n(ctx, a)? != COMPLETE {
                    self.fail(INVALID_ENUM)?;
                    return Ok(Null);
                }
                if n(ctx, b)? != 0 {
                    self.fail(INVALID_VALUE)?;
                    return Ok(Null);
                }
                let flag = after_task(ctx)?;
                // The queued completion owns the flag, never a pool index.
                // A recycled slot therefore cannot signal the new fence early.
                q.fences
                    .add_reusing(ctx, "WebGLSync", Some(flag), &mut self.error, |_, _| false)
            }
            "isSync" => Ok(Bool(
                q.fences.find(ctx, a).is_some_and(|i| q.fences[i].is_some()),
            )),
            "deleteSync" => {
                if matches!(a, Null) {
                    return Ok(Undefined);
                }
                let Some(i) = q.fences.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                q.fences[i] = None;
                Ok(Undefined)
            }
            _ => {
                let Some(flag) = q.fences.find(ctx, a).and_then(|i| q.fences[i].as_ref()) else {
                    self.fail(INVALID_OPERATION)?;
                    return Ok(match op {
                        "clientWaitSync" => Num(WAIT_FAILED.into()),
                        "getSyncParameter" => Null,
                        _ => Undefined,
                    });
                };
                let key = n(ctx, b)?;
                if op == "getSyncParameter" {
                    return Ok(Num(match key {
                        0x9112 => 0x9116,
                        0x9113 => COMPLETE,
                        0x9114 => {
                            if flag.get() {
                                SIGNALED
                            } else {
                                UNSIGNALED
                            }
                        }
                        0x9115 => 0,
                        _ => {
                            self.fail(INVALID_ENUM)?;
                            return Ok(Null);
                        }
                    } as f64));
                }
                let timeout = ctx.coerce_number(arg(args, 2))?;
                if op == "waitSync" {
                    if key != 0 || timeout != -1. {
                        return self.fail(INVALID_VALUE);
                    }
                    return Ok(Undefined);
                }
                if !matches!(key, 0 | 1) || timeout != 0. {
                    self.fail(if timeout != 0. {
                        INVALID_OPERATION
                    } else {
                        INVALID_VALUE
                    })?;
                    return Ok(Num(WAIT_FAILED.into()));
                }
                Ok(Num(if flag.get() {
                    ALREADY_SIGNALED
                } else {
                    TIMEOUT_EXPIRED
                } as f64))
            }
        }
    }
}
