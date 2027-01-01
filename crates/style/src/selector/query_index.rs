//! Invert simple relative selectors. For a:has(> b), mark the parents of
//! matching b elements and intersect with a in document order. The same walk
//! handles chains by applying one combinator at a time, right to left.
use super::*;
use dom::{Document, NodeId};
use std::collections::HashMap;

#[derive(Default)]
pub struct QueryIndex {
    version: Option<u64>,
    postings: Option<Postings>,
}

#[derive(Default)]
struct Postings {
    is_xml: bool,
    tags: HashMap<String, Vec<NodeId>>,
    classes: HashMap<String, Vec<NodeId>>,
    ids: HashMap<String, Vec<NodeId>>,
    previous: Vec<Option<NodeId>>,
}

impl QueryIndex {
    /// The owner supplies a generation that changes on every DOM edit.
    /// Only build an index after distinct queries on the same large document.
    pub fn query(
        &mut self,
        doc: &Document,
        version: u64,
        selectors: &str,
        target: Option<NodeId>,
    ) -> Option<QuerySnapshot> {
        let groups = query_groups(doc, doc.root(), selectors, target)?;
        if let [group] = groups.as_slice() {
            if doc.len() >= 256 && eligible(group) {
                if self.version.replace(version) != Some(version) {
                    self.postings = None;
                } else {
                    let index = self.postings.get_or_insert_with(|| Postings::build(doc));
                    return Some(QuerySnapshot {
                        nodes: index.select(doc, group),
                        tree_only: true,
                    });
                }
            }
        }
        Some(scan_groups(doc, doc.root(), &groups, false))
    }
}

// Only bypass compound matching when a single posting list represents
// every test on the element. Complex conditions use the normal matcher.
fn simple(c: &Compound) -> bool {
    c.type_ns == NsConstraint::Unspecified
        && c.attrs.is_empty()
        && c.ids.len() + c.classes.len() + usize::from(c.type_part.is_some()) == 1
}

fn eligible(group: &ComplexSelector) -> bool {
    let [(_, subject)] = group.parts.as_slice() else {
        return false;
    };
    if !simple(subject) || NAMESPACE_BINDINGS.with(|env| env.borrow().default_ns.is_some()) {
        return false;
    }
    let [Pseudo::Has(list)] = subject.pseudos.as_slice() else {
        return subject.pseudos.is_empty();
    };
    list.iter().all(|relative| {
        relative.parts[..relative.parts.len() - 1]
            .iter()
            .all(|(_, c)| simple(c) && c.pseudos.is_empty())
    })
}

impl Postings {
    fn build(doc: &Document) -> Self {
        let mut index = Self {
            is_xml: doc.is_xml,
            previous: vec![None; doc.len()],
            ..Self::default()
        };
        let mut work = vec![doc.root()];
        while let Some(id) = work.pop() {
            if let Some(el) = el_of(doc, id) {
                index
                    .tags
                    .entry(if doc.is_xml {
                        el.tag.clone()
                    } else {
                        el.tag.to_ascii_lowercase()
                    })
                    .or_default()
                    .push(id);
                if let Some(key) = el.id() {
                    index.ids.entry(key.to_owned()).or_default().push(id);
                }
                for class in el.classes() {
                    let ids = index.classes.entry(class.to_owned()).or_default();
                    if ids.last() != Some(&id) {
                        ids.push(id);
                    }
                }
            }
            let mut next: Option<NodeId> = None;
            for &child in doc.get(id).children.iter().rev() {
                if el_of(doc, child).is_some() {
                    if let Some(right) = next {
                        index.previous[right.0] = Some(child);
                    }
                    next = Some(child);
                }
                work.push(child);
            }
        }
        index
    }

    fn candidates(&self, c: &Compound) -> &[NodeId] {
        let ids = if let Some(tag) = &c.type_part {
            if self.is_xml {
                self.tags.get(tag)
            } else {
                self.tags.get(&tag.to_ascii_lowercase())
            }
        } else if let Some(class) = c.classes.first() {
            self.classes.get(class)
        } else {
            self.ids.get(&c.ids[0])
        };
        ids.map_or(&[], Vec::as_slice)
    }

    fn select(&self, doc: &Document, group: &ComplexSelector) -> Vec<NodeId> {
        let subject = &group.parts[0].1;
        let [Pseudo::Has(list)] = subject.pseudos.as_slice() else {
            return self.candidates(subject).to_vec();
        };
        let mut anchors = vec![false; doc.len()];
        for relative in list {
            let mut matched: Option<Vec<bool>> = None;
            for pair in relative.parts.windows(2) {
                let comb = pair[1].0;
                let mut marked = vec![false; doc.len()];
                for &id in self.candidates(&pair[0].1) {
                    if matched.as_ref().is_some_and(|set| !set[id.0]) {
                        continue;
                    }
                    let mut node = id;
                    loop {
                        let previous = match comb {
                            Combinator::Child | Combinator::Descendant => doc.get(node).parent,
                            Combinator::NextSibling | Combinator::SubsequentSibling => {
                                self.previous[node.0]
                            }
                            Combinator::Subject => unreachable!(),
                        };
                        let Some(prev) = previous else { break };
                        // A prior walk already covered the rest of this path.
                        if std::mem::replace(&mut marked[prev.0], true)
                            || matches!(comb, Combinator::Child | Combinator::NextSibling)
                        {
                            break;
                        }
                        node = prev;
                    }
                }
                matched = Some(marked);
            }
            if let Some(marked) = matched {
                for &id in self.candidates(subject) {
                    anchors[id.0] |= marked[id.0];
                }
            }
        }
        self.candidates(subject)
            .iter()
            .copied()
            .filter(|id| anchors[id.0])
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_walk_matches_scan_before_and_after_tree_edits() {
        let rows = "<div class='item item'><i></i> text <!-- gap --><b><em id=dup></em></b></div><p class=end></p>".repeat(50);
        let mut doc = html::parse(&format!("<main>{rows}</main><aside>{rows}</aside>"));
        let mut index = QueryIndex::default();
        let main = query_descendants(&doc, doc.root(), "main", None).unwrap()[0];
        for version in 0..2 {
            index.query(&doc, version, "div:has(i)", None).unwrap();
            for selector in [
                ".item",
                "*.item",
                "em",
                "#dup",
                ".item:has(> i + b > em)",
                "div:has(+ .end)",
                "p:has(~ div)",
                "main:has(#dup)",
                "main:has(> strong)",
                ".item:has(.nothing, #dup)",
                "div:has(> em, ~ p)",
                "p:has(+ .missing)",
                "aside:has(> div ~ p)",
                "div:has([id])",
                "main:has(:is(i, b))",
                ".item:not(:has(i))",
            ] {
                let expected = query_descendants(&doc, doc.root(), selector, None).unwrap();
                let actual = index.query(&doc, version, selector, None).unwrap();
                assert_eq!(actual.nodes, expected, "{selector} at version {version}");
            }
            assert!(index.postings.is_some());
            doc.append_element(main, "strong");
        }
    }
}
