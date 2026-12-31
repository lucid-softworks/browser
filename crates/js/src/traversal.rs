//! Live DOM traversal. Only wrap nodes visible to a callback or returned to script.
//! Never borrow the arena across a filter call, which may edit the tree.
use super::*;
use dom::NodeId;
use lumen::embed::WeakObject;
use navigation::Relation::{self, *};
use Value::{Bool, Null, Num, Undefined};

type Js<T = Value> = Result<T, Value>;
const ACCEPT: u32 = 1;
const REJECT: u32 = 2;
const SKIP: u32 = 3;

// The realm's WeakMap traces the root, callback and cursor while their owner
// lives. Removal notifications must not keep abandoned iterators alive.
#[derive(Default)]
struct Iterators(RefCell<Vec<WeakObject>>);

fn intrinsic(ctx: &Ctx, key: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), key)
        .expect("traversal intrinsic")
}
fn record(ctx: &mut Ctx, obj: Value, iterator: bool) -> Js {
    let bag = ctx.invoke(
        intrinsic(ctx, "traversal.get"),
        intrinsic(ctx, "traversal.map"),
        &[obj],
    )?;
    if matches!(bag, Undefined) || ctx.member_get(&bag, "iterator")?.boolean_value(ctx) != iterator
    {
        return Err(ctx.make_error("TypeError", "Invalid traversal receiver"));
    }
    Ok(bag)
}

fn node(ctx: &mut Ctx, value: &Value) -> Js<NodeId> {
    let n = ctx.member_get(value, "__node")?;
    wrappers::node_id(ctx, &n).ok_or_else(|| ctx.make_error("TypeError", "Expected a Node"))
}
fn wrap(ctx: &mut Ctx, id: NodeId) -> Js {
    if let Some(obj) = host_state(ctx)
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(WeakObject::upgrade)
    {
        return Ok(obj);
    }
    let f = host_get(ctx, "__nodeFor");
    ctx.invoke(f, Undefined, &[Num(id.0 as f64)])
}
fn unsigned(ctx: &mut Ctx, v: Value) -> Js<u32> {
    Ok(ctx.coerce_number(&v)?.trunc().rem_euclid(4294967296.) as u32)
}
fn create(ctx: &mut Ctx, args: &[Value], class: &str, iterator: bool) -> Js {
    let root = args.first().unwrap_or(&Undefined);
    node(ctx, root)?;
    let mask = match args.get(1) {
        None | Some(Undefined) => u32::MAX,
        Some(v) => unsigned(ctx, v.clone())?,
    };
    let filter = match args.get(2) {
        None | Some(Undefined) => Null,
        Some(v) => v.clone(),
    };
    let obj = ctx.new_object_with_proto(&intrinsic(ctx, class));
    let bag = ctx.new_object_with_proto(&Null);
    for (k, v) in [
        ("root", root.clone()),
        ("cursor", root.clone()),
        ("filter", filter),
        ("whatToShow", Num(mask as f64)),
        ("iterator", Bool(iterator)),
        ("active", Bool(false)),
        ("pointerBeforeReferenceNode", Bool(true)),
    ] {
        ctx.member_set(&bag, k, v)?;
    }
    ctx.invoke(
        intrinsic(ctx, "traversal.set"),
        intrinsic(ctx, "traversal.map"),
        &[obj.clone(), bag.clone()],
    )?;
    if iterator {
        let live = ctx
            .realm_resource_for_host::<Iterators>(&ctx.global_this())
            .unwrap();
        let mut list = live.0.borrow_mut();
        if list.len() == list.capacity() {
            list.retain(|w| w.upgrade().is_some());
        }
        list.push(WeakObject::new(&bag).unwrap());
    }
    Ok(obj)
}

struct Walk {
    state: Rc<HostState>,
    root: NodeId,
    cursor: NodeId,
    bag: Value,
    mask: u32,
    filter: Value,
}
impl Walk {
    fn read(ctx: &mut Ctx, bag: Value) -> Js<Self> {
        let root = ctx.member_get(&bag, "root")?;
        let cursor = ctx.member_get(&bag, "cursor")?;
        Ok(Self {
            state: host_state(ctx),
            root: node(ctx, &root)?,
            cursor: node(ctx, &cursor)?,
            mask: ctx.member_get(&bag, "whatToShow")?.as_num_opt().unwrap() as u32,
            filter: ctx.member_get(&bag, "filter")?,
            bag,
        })
    }
    fn at(&self, n: NodeId, r: Relation) -> Option<NodeId> {
        let doc = self.state.doc.borrow();
        let template =
            |id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "template");
        // The arena stores template children on the element. TreeWalker and
        // NodeIterator see a separate, parentless DocumentFragment instead.
        match r {
            Child(_) if template(n) => None,
            Child(_) if matches!(doc.get(n).data, dom::NodeData::DocumentFragment) => {
                let source = self
                    .state
                    .template_pairs
                    .borrow()
                    .get(&n)
                    .copied()
                    .unwrap_or(n);
                navigation::related(&doc, source, r, false)
            }
            Parent => {
                let parent = navigation::related(&doc, n, Parent, false)?;
                if template(parent) {
                    self.state.template_pairs.borrow().get(&parent).copied()
                } else {
                    Some(parent)
                }
            }
            _ => navigation::related(&doc, n, r, false),
        }
    }
    fn filter(&self, ctx: &mut Ctx, n: NodeId) -> Js<u32> {
        if ctx.member_get(&self.bag, "active")?.boolean_value(ctx) {
            let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
            return Err(ctx.construct_value(
                ctor,
                &[
                    Value::str("NodeFilter is already executing."),
                    Value::str("InvalidStateError"),
                ],
            )?);
        }
        let ty = primitives::node_type(&self.state.doc.borrow().get(n).data);
        if self.mask & (1 << (ty - 1)) == 0 {
            return Ok(SKIP);
        }
        if matches!(self.filter, Null) {
            return Ok(ACCEPT);
        }
        ctx.member_set(&self.bag, "active", Bool(true))?;
        let result = (|| {
            let value = wrap(ctx, n)?;
            let (f, this) = if self.filter.is_callable() {
                (self.filter.clone(), Undefined)
            } else {
                (
                    ctx.member_get(&self.filter, "acceptNode")?,
                    self.filter.clone(),
                )
            };
            let result = ctx.invoke(f, this, &[value])?;
            unsigned(ctx, result)
        })();
        ctx.member_set(&self.bag, "active", Bool(false))?;
        result
    }
    // First sibling in this direction, climbing through exhausted subtrees.
    fn outside(&self, mut n: NodeId, reverse: bool, boundary: NodeId) -> Option<NodeId> {
        while n != self.root && n != boundary {
            if let Some(s) = self.at(n, Sibling(reverse)) {
                return Some(s);
            }
            n = self.at(n, Parent)?;
        }
        None
    }
    fn preceding(&self, n: NodeId) -> Option<NodeId> {
        if n == self.root {
            return None;
        }
        let Some(mut p) = self.at(n, Sibling(true)) else {
            return self.at(n, Parent);
        };
        while let Some(last) = self.at(p, Child(true)) {
            p = last
        }
        Some(p)
    }
    fn iterate(&self, ctx: &mut Ctx, reverse: bool) -> Js<Option<NodeId>> {
        let before = ctx
            .member_get(&self.bag, "pointerBeforeReferenceNode")?
            .boolean_value(ctx);
        let mut n = self.cursor;
        let mut step = before == reverse;
        loop {
            if step {
                let next = if reverse {
                    self.preceding(n)
                } else {
                    self.at(n, Child(false))
                        .or_else(|| self.outside(n, false, self.root))
                };
                let Some(next) = next else { return Ok(None) };
                n = next;
            }
            // NodeIterator never prunes descendants, even for FILTER_REJECT.
            let accepted = self.filter(ctx, n)? == ACCEPT;
            // A callback may detach the candidate. Continue from the live
            // reference adjusted by pre-removal, never from a detached subtree.
            if !self.contains(self.root, n) {
                if accepted {
                    return Ok(Some(n));
                }
                let current = ctx.member_get(&self.bag, "cursor")?;
                n = node(ctx, &current)?;
                step = ctx
                    .member_get(&self.bag, "pointerBeforeReferenceNode")?
                    .boolean_value(ctx)
                    == reverse;
                continue;
            }
            if accepted {
                return Ok(Some(n));
            }
            step = true;
        }
    }
    fn walk(&self, ctx: &mut Ctx, method: &str) -> Js<Option<NodeId>> {
        let mut n = self.cursor;
        match method {
            "firstChild" | "lastChild" | "nextNode" => {
                let reverse = method == "lastChild";
                let boundary = if method == "nextNode" {
                    self.root
                } else {
                    self.cursor
                };
                let mut descend = true;
                loop {
                    let child = if descend {
                        self.at(n, Child(reverse))
                    } else {
                        None
                    };
                    let Some(next) = child.or_else(|| self.outside(n, reverse, boundary)) else {
                        break;
                    };
                    n = next;
                    let result = self.filter(ctx, n)?;
                    if result == ACCEPT {
                        return Ok(Some(n));
                    }
                    descend = result == SKIP;
                }
            }
            "nextSibling" | "previousSibling" => {
                let reverse = method == "previousSibling";
                while n != self.root {
                    let mut candidate = self.at(n, Sibling(reverse));
                    while let Some(s) = candidate {
                        n = s;
                        candidate = match self.filter(ctx, n)? {
                            ACCEPT => return Ok(Some(n)),
                            SKIP => self
                                .at(n, Child(reverse))
                                .or_else(|| self.at(n, Sibling(reverse))),
                            _ => self.at(n, Sibling(reverse)),
                        };
                    }
                    let Some(parent) = self.at(n, Parent) else {
                        break;
                    };
                    n = parent;
                    if n == self.root || self.filter(ctx, n)? == ACCEPT {
                        break;
                    }
                }
            }
            "parentNode" | "previousNode" => {
                while n != self.root {
                    if method == "previousNode" {
                        while let Some(prev) = self.at(n, Sibling(true)) {
                            n = prev;
                            let mut result = self.filter(ctx, n)?;
                            while result != REJECT {
                                let Some(last) = self.at(n, Child(true)) else {
                                    break;
                                };
                                n = last;
                                result = self.filter(ctx, n)?;
                            }
                            if result == ACCEPT {
                                return Ok(Some(n));
                            }
                        }
                    }
                    let Some(parent) = self.at(n, Parent) else {
                        break;
                    };
                    n = parent;
                    if self.filter(ctx, n)? == ACCEPT {
                        return Ok(Some(n));
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(None)
    }
    fn update(&self, ctx: &mut Ctx, id: NodeId, before: bool) -> Js {
        let value = wrap(ctx, id)?;
        ctx.member_set(&self.bag, "cursor", value.clone())?;
        ctx.member_set(&self.bag, "pointerBeforeReferenceNode", Bool(before))?;
        Ok(value)
    }
    fn contains(&self, ancestor: NodeId, mut n: NodeId) -> bool {
        while n != ancestor {
            let Some(parent) = self.at(n, Parent) else {
                return false;
            };
            n = parent;
        }
        true
    }
    fn removing(&self, ctx: &mut Ctx, id: NodeId) -> Js<()> {
        if self.contains(id, self.root) || !self.contains(id, self.cursor) {
            return Ok(());
        }
        let before = ctx
            .member_get(&self.bag, "pointerBeforeReferenceNode")?
            .boolean_value(ctx);
        if let Some(next) = self.outside(id, false, self.root).filter(|_| before) {
            self.update(ctx, next, true)?;
        } else if let Some(prev) = self.preceding(id) {
            self.update(ctx, prev, false)?;
        }
        Ok(())
    }
}
// Called before detaching a node, including implicit removal during a move.
// Snapshot weak entries before wrapping any replacement reference node.
pub(super) fn before_remove(ctx: &mut Ctx, id: NodeId) {
    let Some(live) = ctx.realm_resource_for_host::<Iterators>(&ctx.global_this()) else {
        return;
    };
    let mut records = Vec::new();
    live.0.borrow_mut().retain(|w| {
        if let Some(bag) = w.upgrade() {
            records.push(bag);
            true
        } else {
            false
        }
    });
    for bag in records {
        // A stale wrapper must not prevent a DOM mutation or invalidate other iterators.
        let _ = Walk::read(ctx, bag).and_then(|walk| walk.removing(ctx, id));
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let ctor = ctx.member_get(&g, "Document")?;
    let doc = ctx.member_get(&ctor, "prototype")?;
    let weak = ctx.member_get(&g, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    for (key, method) in [("traversal.get", "get"), ("traversal.set", "set")] {
        let f = ctx.member_get(&map, method)?;
        ctx.set_realm_value_for_host(&g, key, f);
    }
    ctx.set_realm_value_for_host(&g, "traversal.map", map);
    ctx.set_realm_resource_for_host(&g, Rc::new(Iterators::default()));
    let constants = Value::Obj(ctx.new_object());
    for (key, v) in [
        ("FILTER_ACCEPT", ACCEPT),
        ("FILTER_REJECT", REJECT),
        ("FILTER_SKIP", SKIP),
        ("SHOW_ALL", u32::MAX),
    ] {
        ctx.member_set(&constants, key, Num(v as f64))?;
    }
    for (i, name) in [
        "ELEMENT",
        "ATTRIBUTE",
        "TEXT",
        "CDATA_SECTION",
        "ENTITY_REFERENCE",
        "ENTITY",
        "PROCESSING_INSTRUCTION",
        "COMMENT",
        "DOCUMENT",
        "DOCUMENT_TYPE",
        "DOCUMENT_FRAGMENT",
        "NOTATION",
    ]
    .iter()
    .enumerate()
    {
        ctx.member_set(&constants, &format!("SHOW_{name}"), Num((1u32 << i) as f64))?;
    }
    wrappers::hidden(ctx, &g, "NodeFilter", constants)?;
    for (class, factory, iterator) in [
        ("TreeWalker", "createTreeWalker", false),
        ("NodeIterator", "createNodeIterator", true),
    ] {
        let ctor = ctx.member_get(&g, class)?;
        let p = ctx.member_get(&ctor, "prototype")?;
        ctx.set_realm_value_for_host(&g, class, p.clone());
        let f = ctx.new_native_fn(
            factory,
            1,
            Rc::new(move |ctx, _, args| {
                // Node IDs are arena-local. Register removal notifications and
                // resolve wrappers in the root's realm even for a borrowed factory.
                if let Some(root) = args.first().filter(|v| v.as_obj().is_some()) {
                    if let Some(native) = creation::receiver_method(ctx, root, factory)? {
                        return ctx.invoke(native, Undefined, args);
                    }
                }
                create(ctx, args, class, iterator)
            }),
        );
        ctx.set_realm_value_for_host(&g, factory, f.clone());
        wrappers::hidden(ctx, &doc, factory, f)?;
        let attributes: &[&str] = if iterator {
            &[
                "root",
                "filter",
                "whatToShow",
                "referenceNode",
                "pointerBeforeReferenceNode",
            ]
        } else {
            &["root", "filter", "whatToShow", "currentNode"]
        };
        for &name in attributes {
            let key = if matches!(name, "currentNode" | "referenceNode") {
                "cursor"
            } else {
                name
            };
            let get = ctx.new_native_fn(
                &format!("get {name}"),
                0,
                Rc::new(move |ctx, obj, _| {
                    let bag = record(ctx, obj, iterator)?;
                    ctx.member_get(&bag, key)
                }),
            );
            let set = (name == "currentNode").then(|| {
                ctx.new_native_fn(
                    "set currentNode",
                    1,
                    Rc::new(|ctx, obj, args| {
                        let bag = record(ctx, obj, false)?;
                        let v = args.first().unwrap_or(&Undefined);
                        node(ctx, v)?;
                        ctx.member_set(&bag, "cursor", v.clone())?;
                        Ok(Undefined)
                    }),
                )
            });
            ctx.define_accessor_value(&p, name, Some(get), set, true);
        }
        let methods: &[&str] = if iterator {
            &["nextNode", "previousNode", "detach"]
        } else {
            &[
                "nextNode",
                "previousNode",
                "parentNode",
                "firstChild",
                "lastChild",
                "previousSibling",
                "nextSibling",
            ]
        };
        for &name in methods {
            let f = ctx.new_native_fn(
                name,
                0,
                Rc::new(move |ctx, obj, _| {
                    let bag = record(ctx, obj, iterator)?;
                    if name == "detach" {
                        return Ok(Undefined);
                    }
                    let walk = Walk::read(ctx, bag)?;
                    let reverse = name == "previousNode";
                    let result = if iterator {
                        walk.iterate(ctx, reverse)?
                    } else {
                        walk.walk(ctx, name)?
                    };
                    match result {
                        Some(n) if iterator && !walk.contains(walk.root, n) => wrap(ctx, n),
                        Some(n) => walk.update(ctx, n, reverse),
                        None => Ok(Null),
                    }
                }),
            );
            wrappers::hidden(ctx, &p, name, f)?;
        }
    }
    Ok(())
}
