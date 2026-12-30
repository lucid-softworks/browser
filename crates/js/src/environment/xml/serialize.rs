//! Iterative traversal keeps deeply nested documents off the Rust call stack.
use super::*;
const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
const HTML: &str = "http://www.w3.org/1999/xhtml";

fn optional(ctx: &mut Ctx, node: &Value, key: &str) -> Js<String> {
    match ctx.member_get(node, key)? {
        Null | Undefined => Ok(String::new()),
        v => Ok(ctx.coerce_string(&v)?.to_string()),
    }
}
fn attr(out: &mut String, name: &str, v: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    out.push_str(
        &v.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
            .replace('\t', "&#9;")
            .replace('\n', "&#10;")
            .replace('\r', "&#13;"),
    );
    out.push('"');
}
struct Writer {
    out: String,
    bindings: Vec<(String, String)>,
    next: usize,
}
impl Writer {
    fn lookup(&self, prefix: &str) -> Option<&str> {
        self.bindings
            .iter()
            .rev()
            .find(|(p, _)| p == prefix)
            .map(|(_, v)| v.as_str())
    }
    fn qualified(&mut self, ns: &str, preferred: &str, local: &str, base: usize) -> String {
        if ns.is_empty() {
            return local.into();
        }
        if !preferred.is_empty() && self.lookup(preferred) == Some(ns) {
            return format!("{preferred}:{local}");
        }
        for (p, v) in self.bindings.iter().rev() {
            if !p.is_empty() && v == ns && self.lookup(p) == Some(ns) {
                return format!("{p}:{local}");
            }
        }
        let p = if preferred.is_empty() || self.bindings[base..].iter().any(|(p, _)| p == preferred)
        {
            loop {
                let p = format!("ns{}", self.next);
                self.next += 1;
                if self.lookup(&p).is_none() {
                    break p;
                }
            }
        } else {
            preferred.to_owned()
        };
        self.bindings.push((p.clone(), ns.into()));
        attr(&mut self.out, &format!("xmlns:{p}"), ns);
        format!("{p}:{local}")
    }
    fn element(&mut self, ctx: &mut Ctx, node: &Value, empty: bool) -> Js<Option<String>> {
        let base = self.bindings.len();
        let ns = optional(ctx, node, "namespaceURI")?;
        let prefix = optional(ctx, node, "prefix")?;
        let local = field(ctx, node, "localName")?;
        let list = ctx.member_get(node, "attributes")?;
        let mut attrs = vec![];
        for a in items(ctx, &list)? {
            let uri = optional(ctx, &a, "namespaceURI")?;
            let p = optional(ctx, &a, "prefix")?;
            let name = field(ctx, &a, "localName")?;
            let value = field(ctx, &a, "value")?;
            if uri == XMLNS && !p.is_empty() {
                self.bindings.push((name.to_string(), value.to_string()));
            }
            attrs.push((uri, p, name, value));
        }
        self.out.push('<');
        let offset = self.out.len();
        let default = self.lookup("").unwrap_or("");
        let name = if default == ns {
            local.to_string()
        } else if !prefix.is_empty()
            || self
                .bindings
                .iter()
                .any(|(p, v)| !p.is_empty() && v == &ns && self.lookup(p) == Some(&ns))
        {
            self.qualified(&ns, &prefix, &local, base)
        } else {
            self.bindings.push((String::new(), ns.clone()));
            attr(&mut self.out, "xmlns", &ns);
            local.to_string()
        };
        self.out.insert_str(offset, &name);
        for (uri, p, key, value) in attrs {
            if uri == XMLNS {
                if !p.is_empty() {
                    attr(&mut self.out, &format!("xmlns:{key}"), &value)
                } else if name.contains(':') && self.lookup("") != Some(&value) {
                    self.bindings.push((String::new(), value.to_string()));
                    attr(&mut self.out, "xmlns", &value);
                }
            } else if key.as_ref() != "xmlns" {
                let q = self.qualified(&uri, &p, &key, base);
                attr(&mut self.out, &q, &value);
            }
        }
        if empty && (ns != HTML || html::is_void(&local)) {
            self.out.push_str(if ns == HTML { " />" } else { "/>" });
            self.bindings.truncate(base);
            return Ok(None);
        }
        self.out.push('>');
        Ok(Some(name))
    }
}
enum Step {
    Node(Value),
    Close(String, usize),
}
pub(crate) fn serialize(ctx: &mut Ctx, node: &Value) -> Js {
    let mut w = Writer {
        out: String::new(),
        bindings: vec![("xml".into(), "http://www.w3.org/XML/1998/namespace".into())],
        next: 1,
    };
    let mut work = vec![Step::Node(node.clone())];
    // Script can override childNodes. A real DOM tree never visits a node twice.
    let mut seen = std::collections::HashSet::new();
    while let Some(step) = work.pop() {
        let node = match step {
            Step::Close(name, n) => {
                w.out.push_str(&format!("</{name}>"));
                w.bindings.truncate(n);
                continue;
            }
            Step::Node(n) => n,
        };
        match number(ctx, &node, "nodeType")? as u8 {
            kind @ (1 | 9 | 11) => {
                if !seen.insert(ctx.object_addr(&node)) {
                    return Err(ctx.make_error("TypeError", "Cyclic XML node tree"));
                }
                let list = ctx.member_get(&node, "childNodes")?;
                let kids = items(ctx, &list)?;
                if kind == 1 {
                    let n = w.bindings.len();
                    if let Some(name) = w.element(ctx, &node, kids.is_empty())? {
                        work.push(Step::Close(name, n))
                    }
                }
                work.extend(kids.into_iter().rev().map(Step::Node));
            }
            3 => w.out.push_str(
                &field(ctx, &node, "data")?
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;"),
            ),
            4 => w
                .out
                .push_str(&format!("<![CDATA[{}]]>", field(ctx, &node, "data")?)),
            7 => w.out.push_str(&format!(
                "<?{} {}?>",
                field(ctx, &node, "target")?,
                field(ctx, &node, "data")?
            )),
            8 => w
                .out
                .push_str(&format!("<!--{}-->", field(ctx, &node, "data")?)),
            10 => {
                w.out
                    .push_str(&format!("<!DOCTYPE {}", field(ctx, &node, "name")?));
                let public = optional(ctx, &node, "publicId")?;
                let system = optional(ctx, &node, "systemId")?;
                if !public.is_empty() {
                    w.out.push_str(&format!(" PUBLIC \"{public}\""))
                }
                if !system.is_empty() {
                    if public.is_empty() {
                        w.out.push_str(" SYSTEM")
                    }
                    w.out.push_str(&format!(" \"{system}\""));
                }
                w.out.push('>');
            }
            _ => {}
        }
    }
    Ok(Value::str(w.out))
}
