use crate::*;

/// Locate applicable imports using the same selector grammar as the cascade.
/// Ignored style rules leave the import section open.
pub fn stylesheet_imports(source: &str) -> Vec<(String, Option<String>)> {
    css::stylesheet_imports_with_selector_check(source, |text| {
        parse_complex(text).as_ref().is_some_and(valid_pseudos)
    })
}

/// If any selector in `selectors` matches `el`, return the highest specificity among the
/// matching ones (encoded as id*100 + class*10 + type). `None` if none match.
///
/// The cascade now matches via [`SelectorIndex`] rather than calling this per rule, but it is
/// retained as the reference single-rule matcher (used by tests / external callers).
#[allow(dead_code)]
pub(crate) fn rule_specificity(
    selectors: &[String],
    doc: &dom::Document,
    id: dom::NodeId,
) -> Option<u32> {
    let mut best: Option<u32> = None;
    for sel in selectors {
        if let Some(c) = compile_selector(sel) {
            if complex_matches(doc, id, &c.selector) {
                best = Some(best.map_or(c.specificity, |b| b.max(c.specificity)));
            }
        }
    }
    best
}

// ===========================================================================================
// Complex selector engine
// ===========================================================================================
//
// A *complex* selector is a sequence of compound selectors joined by combinators, evaluated
// right-to-left. We parse each selector string into a [`ComplexSelector`] (a `Vec` of
// `(Combinator, Compound)` stored RIGHTMOST-FIRST) and match it against a `(doc, node_id)`
// pair by walking the appropriate tree axis for each combinator, with backtracking for the
// descendant / general-sibling axes.
//
// Pseudo-ELEMENTS (`::before`, `::after`, `::placeholder`, `::marker`) are OUT OF SCOPE: a
// selector containing one is treated as non-matching (its parse returns `None`, so the rule is
// dropped from the index) — we never crash on it.

/// How a compound relates to the compound on its right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Combinator {
    /// Rightmost compound (no left neighbor) — the "subject" of the selector.
    Subject,
    /// Descendant (whitespace): some ancestor matches.
    Descendant,
    /// Child (`>`): the parent matches.
    Child,
    /// Adjacent sibling (`+`): the immediately-preceding element sibling matches.
    NextSibling,
    /// General sibling (`~`): some preceding element sibling matches.
    SubsequentSibling,
}

/// Selector inputs whose effect can escape the branch being restyled.
#[derive(Default)]
pub(crate) struct NonlocalSelectors {
    siblings: Vec<Compound>,
    ancestors: Vec<Compound>,
    preceding: Vec<Compound>,
}

impl NonlocalSelectors {
    pub(crate) fn record(&mut self, selector: &ComplexSelector, mut outside: bool) {
        for (combinator, compound) in &selector.parts {
            outside |= matches!(
                combinator,
                Combinator::NextSibling | Combinator::SubsequentSibling
            );
            if outside {
                // Nested alternatives are indexed separately. Only :empty
                // can change on the parent when its own children change.
                let mut gate = compound.clone();
                gate.pseudos.retain(|p| matches!(p, Pseudo::Empty));
                if !gate.classes.is_empty() || !gate.attrs.is_empty() || !gate.pseudos.is_empty() {
                    self.siblings.push(gate);
                }
            }
            for pseudo in &compound.pseudos {
                match pseudo {
                    Pseudo::FilteredNth(_, _, list) => {
                        for nested in list {
                            self.record(nested, true);
                        }
                    }
                    Pseudo::Has(list) => {
                        // Keep the simple tests on the anchor so unrelated
                        // tags and classes never require a descendant scan.
                        let mut anchor = compound.clone();
                        anchor.pseudos.clear();
                        if list.iter().any(|s| {
                            matches!(
                                s.parts.last(),
                                Some((Combinator::NextSibling | Combinator::SubsequentSibling, _))
                            )
                        }) {
                            self.preceding.push(anchor.clone());
                        }
                        self.ancestors.push(anchor);
                        for nested in list {
                            self.record(nested, true);
                        }
                    }
                    Pseudo::Is(list) | Pseudo::Where(list) | Pseudo::Not(list) => {
                        for nested in list {
                            self.record(nested, outside);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn affected(
        &self,
        old: &dom::Document,
        doc: &dom::Document,
        roots: &[dom::NodeId],
        structural: bool,
    ) -> bool {
        let changed = |id, tests: &[Compound]| {
            tests.iter().any(|test| {
                compound_matches(old, id, test, None) != compound_matches(doc, id, test, None)
            })
        };
        // Evaluating :has() at every ancestor repeatedly traverses the
        // document. Only check the cheap anchor conditions, then use the
        // full cascade if an edit could change the relative match.
        let candidate = |id, tests: &[Compound]| {
            tests.iter().any(|test| {
                compound_matches(old, id, test, None) || compound_matches(doc, id, test, None)
            })
        };
        let mut seen = std::collections::HashSet::new();
        for &root in roots {
            if changed(root, &self.siblings) {
                return true;
            }
            if !structural || self.ancestors.is_empty() {
                continue;
            }
            // Children of an edited parent are recomputed together. Outside
            // that subtree only ancestors and their earlier siblings can
            // reach the edited nodes through a relative selector.
            let mut current = Some(root);
            while let Some(id) = current {
                if !seen.insert(id) {
                    break;
                }
                if candidate(id, &self.ancestors) {
                    return true;
                }
                if !self.preceding.is_empty()
                    && prev_element_siblings(doc, id)
                        .into_iter()
                        .any(|sib| candidate(sib, &self.preceding))
                {
                    return true;
                }
                current = parent_of(doc, id);
            }
        }
        false
    }
}

/// Class tests present in a single document cascade. A class write that
/// changes no test cannot affect selector matching, even on related nodes.
#[derive(Default)]
pub struct ClassDependencies {
    names: std::collections::HashSet<String>,
    attributes: Vec<AttrSel>,
}

pub(crate) fn valid_pseudos(selector: &ComplexSelector) -> bool {
    selector.parts.iter().all(|(_, c)| {
        c.pseudos.iter().all(|p| match p {
            Pseudo::Unknown => false,
            Pseudo::Not(args) | Pseudo::Has(args) | Pseudo::FilteredNth(_, _, args) => {
                args.iter().all(valid_pseudos)
            }
            _ => true,
        })
    })
}
impl ClassDependencies {
    pub(crate) fn record(&mut self, selector: &ComplexSelector) {
        for (_, compound) in &selector.parts {
            self.record_compound(compound);
        }
    }

    fn record_compound(&mut self, compound: &Compound) {
        self.names.extend(compound.classes.iter().cloned());
        self.attributes.extend(
            compound
                .attrs
                .iter()
                .filter(|a| a.name.eq_ignore_ascii_case("class"))
                .cloned(),
        );
        for pseudo in &compound.pseudos {
            if let Pseudo::Host(Some(filter)) = pseudo {
                self.record_compound(filter);
            } else if let Pseudo::Has(list)
            | Pseudo::Not(list)
            | Pseudo::Is(list)
            | Pseudo::FilteredNth(_, _, list)
            | Pseudo::Where(list) = pseudo
            {
                for nested in list {
                    self.record(nested);
                }
            }
        }
    }

    /// Compare the old and new class attribute, including presence, token
    /// membership, and raw attribute comparisons such as [class$="-active"].
    pub fn affected(&self, old: Option<&str>, new: &str) -> bool {
        let before = old.unwrap_or_default();
        let changed = |from: &str, to: &str| {
            from.split_whitespace().any(|name| {
                self.names.contains(name) && !to.split_whitespace().any(|other| other == name)
            })
        };
        changed(before, new)
            || changed(new, before)
            || self.attributes.iter().any(|a| {
                attr_value_matches(old, a, false) != attr_value_matches(Some(new), a, false)
            })
    }
}

/// One attribute selector `[name OP value FLAG]`.
#[derive(Debug, Clone)]
pub(crate) struct AttrSel {
    name: String,
    op: AttrOp,
    value: String,
    case_insensitive: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrOp {
    /// `[attr]` — present.
    Exists,
    /// `[attr=val]`.
    Equals,
    /// `[attr~=val]` — whitespace-separated word.
    Includes,
    /// `[attr|=val]` — val or val-`-`….
    DashMatch,
    /// `[attr^=val]` — prefix.
    Prefix,
    /// `[attr$=val]` — suffix.
    Suffix,
    /// `[attr*=val]` — substring.
    Substring,
}

/// A pseudo-class. Structural ones need tree/sibling position; state ones consult interaction
/// state or element attributes; functional ones recurse into nested selector lists.
#[derive(Debug, Clone)]
pub(crate) enum Pseudo {
    // Structural
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Heading(Option<Vec<i32>>),
    NthChild(NthArg),
    NthLastChild(NthArg),
    FilteredNth(NthArg, bool, Vec<ComplexSelector>),
    Dir(bool),
    ControlState(String),
    NthOfType(NthArg),
    NthLastOfType(NthArg),
    Root,
    Empty,
    // State (attribute-derived)
    Checked,
    Indeterminate,
    Disabled,
    Enabled,
    Required,
    Optional,
    Link, // <a href> (also :any-link)
    /// `:visited` matches only in the paint-only link color cascade.
    Visited,
    // State (interaction)
    Hover,
    Focus,
    Active,
    FocusWithin,
    FocusVisible,
    Modal,
    Fullscreen,
    PopoverOpen,
    /// `:lang(<ident>)` — matches if the element's (inherited) `lang` equals the argument or begins
    /// with `<arg>-`. The argument is stored lowercased.
    Lang(String),
    // Functional
    Has(Vec<ComplexSelector>),
    Not(Vec<ComplexSelector>),
    Is(Vec<ComplexSelector>),
    Where(Vec<ComplexSelector>),
    /// A shadow stylesheet’s own host, optionally filtered by a compound selector.
    Host(Option<Box<Compound>>),
    /// Recognized-but-never-matches (`:default`, `:placeholder-shown`,
    /// etc.) — best-effort: parses cleanly so the rest of the selector still works, but the
    /// element never matches it.
    NeverMatch,
    /// Unrecognized syntax is an error in unforgiving DOM selector lists.
    Unknown,
    Target(Option<dom::NodeId>),
    ScrollTarget(std::cmp::Ordering),
    Scope(Option<dom::NodeId>),
}

/// An `An+B` argument for `:nth-*`.
#[derive(Debug, Clone, Copy)]
pub struct NthArg {
    a: i32,
    b: i32,
}

impl NthArg {
    /// Does a 1-based index `n` satisfy `An+B`? i.e. exists k>=0 with n == a*k + b.
    pub fn matches(&self, n: i32) -> bool {
        if self.a == 0 {
            return n == self.b;
        }
        let diff = i64::from(n) - i64::from(self.b);
        let a = i64::from(self.a);
        diff % a == 0 && diff / a >= 0
    }
}

/// The namespace component of a type/universal selector (`svg|`, `*|`, `|`, or none).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum NsConstraint {
    /// No namespace prefix written. With a declared default `@namespace`, the type is constrained to
    /// it; otherwise (no default) it matches any namespace.
    #[default]
    Unspecified,
    /// `*|` — explicitly any namespace.
    Any,
    /// `|` — explicitly the null namespace (no namespace).
    None,
    /// `prefix|` — the namespace bound to `prefix` by an `@namespace` rule.
    Prefixed(String),
}

/// A compound selector: an optional type plus any number of class/id/attr/pseudo simples.
#[derive(Debug, Clone, Default)]
pub(crate) struct Compound {
    /// Leading type, lowercased. `None` = universal (`*`) or no explicit type.
    type_part: Option<String>,
    /// The namespace component of the (possibly implied universal) type selector.
    type_ns: NsConstraint,
    classes: Vec<String>,
    ids: Vec<String>,
    attrs: Vec<AttrSel>,
    pseudos: Vec<Pseudo>,
}

/// A full complex selector, stored rightmost-compound-first. `parts[0]` is the subject.
#[derive(Debug, Clone)]
pub(crate) struct ComplexSelector {
    parts: Vec<(Combinator, Compound)>,
    specificity: u32,
    /// A trailing `::before`/`::after` (or legacy `:before`/`:after`) on the subject compound.
    /// `None` for an ordinary element selector.
    pseudo_element: Option<PseudoElement>,
}

/// What we bucket a compiled selector under in the [`SelectorIndex`]: the most-selective simple
/// part of the RIGHTMOST (subject) compound.
#[derive(Debug, Clone)]
pub(crate) enum BucketKey {
    Id(String),
    Class(String),
    Type(String),
    Attribute(String),
    Universal,
}

/// A CSS pseudo-element. `Before`/`After` generate content boxes during layout; everything else is
/// modeled as `Other(key)` so author rules targeting it can still match (for `getComputedStyle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
    /// Any other pseudo-element (`::marker`, `::placeholder`, `::highlight(name)`,
    /// `::picker(select)`, …), stored as its normalized key (lowercased name, plus a normalized
    /// `(arg)` for functional pseudos). These don't generate layout boxes here, but they DO match
    /// author rules so `getComputedStyle(el, "::marker")` can return the pseudo's cascaded style.
    Other(String),
}

impl PseudoElement {
    /// The canonical key two selectors / a getComputedStyle arg compare equal on.
    pub fn key(&self) -> String {
        match self {
            PseudoElement::Before => "before".to_string(),
            PseudoElement::After => "after".to_string(),
            PseudoElement::Other(k) => k.clone(),
        }
    }
}

/// Negative filter for mandatory selector tests along the current tree path.
/// A hash collision only sends an extra candidate to the full matcher.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PathFilter([u64; 16]);

fn token(name: &str) -> u16 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    hash.write(name.as_bytes());
    (hash.finish() % 1024) as u16
}

impl PathFilter {
    fn add(&mut self, name: &str) {
        let bit = token(name);
        self.0[usize::from(bit / 64)] |= 1 << (bit % 64);
    }

    pub(crate) fn include(&mut self, el: &dom::ElementData) {
        for name in el.classes() {
            self.add(name);
        }
        if let Some(id) = el.id() {
            self.add(id);
        }
        for attr in el.attrs.keys() {
            if attr.bytes().any(|b| b.is_ascii_uppercase()) {
                self.add(&attr.to_ascii_lowercase());
            } else {
                self.add(attr);
            }
        }
    }

    pub(crate) fn for_node(doc: &dom::Document, node: dom::NodeId) -> Self {
        let mut filter = Self::default();
        let mut parent = parent_of(doc, node);
        while let Some(id) = parent {
            if let Some(el) = el_of(doc, id) {
                filter.include(el);
            }
            parent = parent_of(doc, id);
        }
        filter
    }

    pub(crate) fn allows(&self, required: &[u16; 3]) -> bool {
        required
            .iter()
            .all(|&bit| bit == u16::MAX || self.0[usize::from(bit / 64)] & (1 << (bit % 64)) != 0)
    }
}

/// A compiled selector ready for the index: the parsed [`ComplexSelector`] plus its bucket key.
#[derive(Debug, Clone)]
pub(crate) struct Compiled {
    pub(crate) required: [u16; 3],
    pub(crate) selector: ComplexSelector,
    pub(crate) key: BucketKey,
    pub(crate) specificity: u32,
    /// `Some` if this selector targets a `::before`/`::after` pseudo-element. The rest of the
    /// selector still matches the ORIGINATING element normally; this just routes the result.
    pub(crate) pseudo_element: Option<PseudoElement>,
}

impl Compound {
    fn targets_host(&self) -> bool {
        self.attrs
            .first()
            .is_some_and(|a| a.name == "data-wpt-shadow-host")
            || self.pseudos.iter().any(|p| matches!(p, Pseudo::Host(_)))
    }
}

impl Compiled {
    pub(crate) fn targets_adopting_host(&self) -> bool {
        let parts = &self.selector.parts;
        parts.len() == 1 && parts[0].1.targets_host()
    }

    // Constructed sheets are mirrored with a host prefix. The prefix
    // must match the immediate shadow host, not an outer component.
    pub(crate) fn in_adopted_scope(&self, doc: &dom::Document, id: dom::NodeId) -> bool {
        let parts = &self.selector.parts;
        if parts.len() < 2 {
            return true;
        }
        let Some(attr) = parts
            .last()
            .and_then(|(_, c)| c.attrs.first())
            .filter(|attr| attr.name == "data-wpt-shadow-host")
        else {
            return true;
        };
        doc.containing_shadow_root(id)
            .and_then(|root| doc.get(root).parent)
            .and_then(|host| el_of(doc, host))
            .is_some_and(|el| attr_matches(el, attr))
    }

    pub(crate) fn bucket_key(&self) -> &BucketKey {
        &self.key
    }
}

/// Specificity weights packed into a sortable u32 (a*10000 + b*100 + c), matching the existing
/// scheme's magnitude (id=100, class=10, type=1 historically; the new packing keeps the same
/// relative ordering with more headroom for many components).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Spec {
    a: u32, // ids
    b: u32, // classes / attrs / pseudo-classes
    c: u32, // types / pseudo-elements
}

impl Spec {
    fn pack(&self) -> u32 {
        self.a.min(9999) * 10000 + self.b.min(99) * 100 + self.c.min(99)
    }
    fn add(&mut self, o: Spec) {
        self.a += o.a;
        self.b += o.b;
        self.c += o.c;
    }
    fn max_with(self, o: Spec) -> Spec {
        if (self.a, self.b, self.c) >= (o.a, o.b, o.c) {
            self
        } else {
            o
        }
    }
}

/// Parse one (possibly complex) selector string into a [`Compiled`], or `None` if it uses
/// syntax we never match — chiefly pseudo-ELEMENTS (`::before`) or malformed input. This is the
/// single source of truth for selector parsing used by the cascade index.
pub(crate) fn compile_selector(sel: &str) -> Option<Compiled> {
    let selector = parse_complex(sel)?;
    let specificity = selector.specificity;
    // Bucket key = most-selective simple part of the rightmost (subject) compound.
    let subject = &selector.parts[0].1;
    let key = if let Some(id) = subject.ids.first() {
        BucketKey::Id(id.clone())
    } else if let Some(class) = subject.classes.first() {
        BucketKey::Class(class.clone())
    } else if let Some(t) = &subject.type_part {
        BucketKey::Type(t.to_lowercase())
    } else if let Some(attr) = subject.attrs.first() {
        BucketKey::Attribute(attr.name.to_ascii_lowercase())
    } else {
        BucketKey::Universal
    };
    let pseudo_element = selector.pseudo_element.clone();
    // The subject is already indexed by class, ID, tag or attribute. Attribute names
    // and direct tests on ancestors prune large tag and universal buckets.
    // Siblings need not be on this path and functional pseudos can have alternatives.
    let mut required = [u16::MAX; 3];
    let mut slots = required.iter_mut();
    for (comb, part) in &selector.parts {
        if matches!(comb, Combinator::Child | Combinator::Descendant) {
            for name in part.classes.iter().chain(&part.ids) {
                if let Some(slot) = slots.next() {
                    *slot = token(name);
                }
            }
        } else if *comb != Combinator::Subject {
            continue;
        }
        for attr in &part.attrs {
            if let Some(slot) = slots.next() {
                *slot = token(&attr.name.to_ascii_lowercase());
            }
        }
    }
    Some(Compiled {
        required,
        selector,
        key,
        specificity,
        pseudo_element,
    })
}

/// Parse a complex selector into rightmost-first `(Combinator, Compound)` parts, computing its
/// specificity. Returns `None` if any compound fails to parse (e.g. a pseudo-element).
pub(crate) fn parse_complex(sel: &str) -> Option<ComplexSelector> {
    let chars: Vec<char> = css::trim_selector(sel).chars().collect();
    if chars.is_empty() {
        return None;
    }
    // Tokenize into (combinator-to-the-left, compound-text) pairs, left-to-right, then reverse.
    // We split on top-level whitespace / `>` / `+` / `~` (not inside [], (), or quotes).
    let mut parts: Vec<(Combinator, String)> = Vec::new();
    let mut cur = String::new();
    // Combinator that precedes the NEXT compound to be flushed (relates it to the PREVIOUS
    // compound). The first compound has no preceding combinator (`Subject`).
    let mut pending_comb = Combinator::Subject;
    let mut i = 0;
    let mut depth_brk = 0i32; // []
    let mut depth_par = 0i32; // ()
    let mut quote: Option<char> = None;
    let n = chars.len();
    // Flush the current compound text, tagged with the pending combinator; reset pending to the
    // "no combinator seen yet" sentinel for the next compound.
    let flush =
        |cur: &mut String, pending: &mut Combinator, parts: &mut Vec<(Combinator, String)>| {
            if !cur.is_empty() {
                parts.push((*pending, std::mem::take(cur)));
                *pending = Combinator::Subject; // sentinel; overwritten before next flush
            }
        };
    while i < n {
        let c = chars[i];
        // A backslash followed by a newline in a CSS string continues
        // the string without contributing a character to its value.
        if quote.is_some() && c == '\\' && matches!(chars.get(i + 1), Some('\r' | '\n' | '\x0c')) {
            i += if chars[i + 1..].starts_with(&['\r', '\n']) {
                3
            } else {
                2
            };
            continue;
        }
        // Keep escaped combinators and hex terminators inside the compound.
        if c == '\\' {
            let start = i;
            consume_escape(&chars, &mut i)?;
            cur.extend(&chars[start..i]);
            continue;
        }
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '[' => {
                depth_brk += 1;
                cur.push(c);
            }
            ']' => {
                depth_brk -= 1;
                cur.push(c);
            }
            '(' => {
                depth_par += 1;
                cur.push(c);
            }
            ')' => {
                depth_par -= 1;
                cur.push(c);
            }
            _ if depth_brk > 0 || depth_par > 0 => cur.push(c),
            c if c.is_ascii_whitespace() => {
                // Whitespace: flush the current compound, then tentatively mark the next
                // combinator as descendant. An explicit combinator immediately after overrides
                // it (so `.a > .b` parses Child, not Descendant).
                flush(&mut cur, &mut pending_comb, &mut parts);
                pending_comb = Combinator::Descendant;
                while i + 1 < n && chars[i + 1].is_ascii_whitespace() {
                    i += 1;
                }
            }
            '>' | '+' | '~' => {
                if cur.is_empty() && !matches!(pending_comb, Combinator::Descendant) {
                    return None;
                }
                // Explicit combinator relates the NEXT compound to the previous one. Flush the
                // current compound first (handles the no-whitespace case `a>b`).
                flush(&mut cur, &mut pending_comb, &mut parts);
                pending_comb = match c {
                    '>' => Combinator::Child,
                    '+' => Combinator::NextSibling,
                    _ => Combinator::SubsequentSibling,
                };
                while i + 1 < n && chars[i + 1].is_ascii_whitespace() {
                    i += 1;
                }
            }
            _ => cur.push(c),
        }
        i += 1;
    }
    if cur.is_empty() {
        return None;
    }
    flush(&mut cur, &mut pending_comb, &mut parts);
    // `parts[i].0` is the combinator BEFORE compound i (linking it to compound i-1) in source
    // order. We want each compound to carry the combinator linking it to its RIGHT neighbor:
    //   right_link[i] = before[i+1]   (and the last compound's right_link = Subject).
    // Then reversing puts the subject at index 0, and every `match_from` step at index `idx`
    // reads the combinator relating `parts[idx]` to `parts[idx-1]` (its source-right neighbor).
    let k = parts.len();
    let mut right_link: Vec<Combinator> = Vec::with_capacity(k);
    for i in 0..k {
        if i + 1 < k {
            right_link.push(parts[i + 1].0);
        } else {
            right_link.push(Combinator::Subject);
        }
    }

    let mut out: Vec<(Combinator, Compound)> = Vec::with_capacity(k);
    let mut spec = Spec::default();
    let mut pseudo_element = None;
    // Build rightmost-first. Only the rightmost (subject, source-last) compound may carry a
    // trailing `::before`/`::after`.
    for i in (0..k).rev() {
        let is_subject = i == k - 1;
        let (compound, cspec, pe) = parse_compound(&parts[i].1)?;
        // A pseudo-element is only valid on the subject; anywhere else it's malformed.
        if pe.is_some() && !is_subject {
            return None;
        }
        if is_subject {
            pseudo_element = pe;
        }
        spec.add(cspec);
        out.push((right_link[i], compound));
    }
    Some(ComplexSelector {
        parts: out,
        specificity: spec.pack(),
        pseudo_element,
    })
}

/// Parse a single compound selector (`type.class#id[attr]:pseudo`...). Returns the compound and
/// its specificity, or `None` on a pseudo-element / malformed token.
pub(crate) fn parse_compound(text: &str) -> Option<(Compound, Spec, Option<PseudoElement>)> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut compound = Compound::default();
    let mut spec = Spec::default();
    // Set when we strip a trailing `::before`/`::after` (or legacy single-colon). The pseudo-element
    // must be the LAST token in the compound, so once seen, nothing else may follow.
    let mut pseudo_element: Option<PseudoElement> = None;

    // Type names can contain escaped delimiters, e.g. a custom tag
    // selected as G\:TEST. Only an unescaped colon begins a pseudo-class.
    let type_name = |i: &mut usize| -> Option<String> {
        let mut name = String::new();
        while *i < n && is_name_char(chars[*i]) {
            if chars[*i] == '\\' {
                name.push(consume_escape(&chars, i)?);
            } else {
                name.push(chars[*i]);
                *i += 1;
            }
        }
        (!name.is_empty()).then_some(name)
    };
    // Optional leading namespace prefix + type / universal. A `|` may appear after an ident, a `*`,
    // or at the very start (`|tag` = null namespace). Recognize: `prefix|tag`, `prefix|*`, `*|tag`,
    // `*|*`, `|tag`, `|*`, plain `tag`, plain `*`.
    // First, read an optional prefix token (`ident`, `*`, or empty) that is immediately followed by
    // a `|` (but not `||`, the column combinator).
    let has_ns_pipe = {
        // Scan a tentative prefix: empty, `*`, or an ident, then require a single `|` not followed
        // by another `|`.
        let mut k = i;
        if k < n && chars[k] == '*' {
            k += 1;
        } else {
            while k < n && (chars[k].is_alphanumeric() || chars[k] == '-' || chars[k] == '_') {
                k += 1;
            }
        }
        k < n && chars[k] == '|' && !(k + 1 < n && chars[k + 1] == '|')
    };
    if has_ns_pipe {
        let pstart = i;
        if i < n && chars[i] == '*' {
            i += 1;
            compound.type_ns = NsConstraint::Any;
        } else {
            while i < n && (chars[i].is_alphanumeric() || chars[i] == '-' || chars[i] == '_') {
                i += 1;
            }
            let prefix: String = chars[pstart..i].iter().collect();
            compound.type_ns = if prefix.is_empty() {
                NsConstraint::None
            } else {
                NsConstraint::Prefixed(prefix)
            };
        }
        i += 1; // consume the `|`
                // Now read the type / universal that follows the namespace prefix.
        if i < n && chars[i] == '*' {
            i += 1; // universal within this namespace
        } else if i < n && !matches!(chars[i], '.' | '#' | '[' | ':') {
            compound.type_part = Some(type_name(&mut i)?);
            spec.c += 1;
        } else {
            return None; // `ns|` with no type/universal is invalid
        }
    } else if i < n
        && chars[i] != '.'
        && chars[i] != '#'
        && chars[i] != '['
        && chars[i] != ':'
        && chars[i] != '*'
    {
        compound.type_part = Some(type_name(&mut i)?);
        spec.c += 1;
    } else if i < n && chars[i] == '*' {
        i += 1; // universal, no specificity, no type constraint
    }

    while i < n {
        match chars[i] {
            '.' | '#' => {
                let is_id = chars[i] == '#';
                i += 1;
                if chars.get(i).is_some_and(char::is_ascii_digit)
                    || (chars.get(i) == Some(&'-')
                        && chars.get(i + 1).is_none_or(char::is_ascii_digit))
                {
                    return None;
                }
                let mut name = String::new();
                while i < n && is_name_char(chars[i]) {
                    if chars[i] == '\\' {
                        name.push(consume_escape(&chars, &mut i)?);
                    } else {
                        name.push(chars[i]);
                        i += 1;
                    }
                }
                if name.is_empty() {
                    return None;
                }
                if is_id {
                    compound.ids.push(name);
                    spec.a += 1;
                } else {
                    compound.classes.push(name);
                    spec.b += 1;
                }
            }
            '[' => {
                // Read up to the matching ']' (no nested brackets in attribute selectors).
                let start = i + 1;
                let mut j = start;
                let mut quote: Option<char> = None;
                while j < n {
                    let c = chars[j];
                    if c == '\\' {
                        consume_escape(&chars, &mut j)?;
                        continue;
                    }
                    if let Some(q) = quote {
                        if c == q {
                            quote = None;
                        }
                    } else if c == '"' || c == '\'' {
                        quote = Some(c);
                    } else if c == ']' {
                        break;
                    }
                    j += 1;
                }
                // CSS consumes an open attribute block through EOF.
                let inner: String = chars[start..j].iter().collect();
                let attr = parse_attr(&inner)?;
                compound.attrs.push(attr);
                spec.b += 1;
                i = j + 1;
            }
            ':' => {
                // A pseudo-element uses double-colon (`::before`) syntax; legacy CSS2 also allowed
                // single-colon (`:before`). Detect either and, for the two we support, strip them
                // (routing the result to the element's ::before/::after style); a pseudo-element
                // must be the rightmost token, so nothing may follow it.
                let double_colon = i + 1 < n && chars[i + 1] == ':';
                let name_start = if double_colon { i + 2 } else { i + 1 };
                let mut j = name_start;
                while j < n && is_name_char(chars[j]) {
                    j += 1;
                }
                let pe_name: String = chars[name_start..j].iter().collect();
                let pe_name_l = pe_name.to_ascii_lowercase();
                // A pseudo-element may be functional (`::highlight(name)`, `::picker(select)`); its
                // `(arg)` is part of the pseudo-element token.
                let mut after_pe = j;
                let pe_arg: Option<String> = if after_pe < n && chars[after_pe] == '(' {
                    let astart = after_pe + 1;
                    let mut depth = 1i32;
                    let mut k = astart;
                    while k < n && depth > 0 {
                        if chars[k] == '\\' {
                            consume_escape(&chars, &mut k)?;
                            continue;
                        }
                        match chars[k] {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    // An open function block is implicitly closed at EOF.
                    let a: String = chars[astart..k].iter().collect();
                    after_pe = (k + 1).min(n);
                    Some(a)
                } else {
                    None
                };
                // `::before` / `:before` and `::after` / `:after` are the box-generating pseudos.
                // Single-colon is legacy CSS2 syntax, valid only for the four original pseudo-
                // elements; every other pseudo-element requires double-colon.
                let legacy_single = matches!(
                    pe_name_l.as_str(),
                    "before" | "after" | "first-line" | "first-letter"
                );
                let known_pe = if !double_colon && !legacy_single {
                    None
                } else {
                    match pe_name_l.as_str() {
                        name if name.starts_with("view-transition") && double_colon => {
                            let tail: String = chars[after_pe..].iter().collect();
                            let key = view_transition_pseudo(name, pe_arg.as_deref(), &tail)?;
                            if !tail.is_empty() {
                                spec.b += 1;
                            }
                            after_pe = n;
                            Some(PseudoElement::Other(key))
                        }
                        "column" if double_colon && pe_arg.is_none() && after_pe < n => {
                            let tail = chars[after_pe..]
                                .iter()
                                .collect::<String>()
                                .to_ascii_lowercase();
                            let suffix = tail.strip_prefix("::scroll-marker")?;
                            if !matches!(suffix, "" | ":target-current") {
                                return None;
                            }
                            spec.c += 1;
                            if !suffix.is_empty() {
                                spec.b += 1;
                            }
                            after_pe = n;
                            Some(PseudoElement::Other(format!(
                                "column::scroll-marker{suffix}"
                            )))
                        }
                        "scroll-button" | "scroll-marker" | "scroll-marker-group"
                            if double_colon =>
                        {
                            let mut key = pseudo_element_key(&pe_name_l, pe_arg.as_deref())?;
                            let state = chars[after_pe..]
                                .iter()
                                .collect::<String>()
                                .to_ascii_lowercase();
                            if !state.is_empty() {
                                let valid = match state.as_str() {
                                    ":focus" | ":active" | ":hover" | ":focus-visible"
                                    | ":focus-within" => true,
                                    ":enabled" | ":disabled" => pe_name_l == "scroll-button",
                                    ":target-before" | ":target-after" | ":target-current" => {
                                        pe_name_l == "scroll-marker"
                                    }
                                    _ => false,
                                };
                                if !valid {
                                    return None;
                                }
                                spec.b += 1;
                                key.push_str(&state);
                                after_pe = n;
                            }
                            Some(PseudoElement::Other(key))
                        }
                        "slotted" if double_colon => {
                            let arg = pe_arg.as_deref()?.trim();
                            let tail: String = chars[after_pe..].iter().collect();
                            let (key, specificity) = parse_slotted(arg, &tail, false)?;
                            spec.add(specificity);
                            after_pe = n;
                            Some(PseudoElement::Other(key))
                        }
                        "before" if pe_arg.is_none() => Some(PseudoElement::Before),
                        "after" if pe_arg.is_none() => Some(PseudoElement::After),
                        _ => pseudo_element_key(&pe_name_l, pe_arg.as_deref())
                            .map(PseudoElement::Other),
                    }
                };
                if let Some(pe) = known_pe {
                    // A pseudo-element must be the rightmost token in the compound.
                    if after_pe != n {
                        return None;
                    }
                    pseudo_element = Some(pe);
                    // A pseudo-element contributes one type-level (c) specificity unit.
                    spec.c += 1;
                    i = after_pe;
                    continue;
                }
                // Double-colon syntax is *only* for pseudo-elements; an unrecognized one is invalid.
                if double_colon {
                    return None;
                }
                i += 1;
                let start = i;
                while i < n && is_name_char(chars[i]) {
                    i += 1;
                }
                let name: String = chars[start..i].iter().collect();
                let name_l = name.to_ascii_lowercase();
                // Functional pseudo with `(...)`.
                let arg = if i < n && chars[i] == '(' {
                    let astart = i + 1;
                    let mut depth = 1i32;
                    let mut j = astart;
                    let mut quote: Option<char> = None;
                    while j < n && depth > 0 {
                        if chars[j] == '\\' {
                            consume_escape(&chars, &mut j)?;
                            continue;
                        }
                        let c = chars[j];
                        if let Some(q) = quote {
                            if c == q {
                                quote = None;
                            }
                        } else if c == '"' || c == '\'' {
                            quote = Some(c);
                        } else if c == '(' {
                            depth += 1;
                        } else if c == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        j += 1;
                    }
                    if j >= n {
                        return None;
                    }
                    let a: String = chars[astart..j].iter().collect();
                    i = j + 1;
                    Some(a)
                } else {
                    None
                };
                let (pseudo, pspec) = parse_pseudo(&name_l, arg.as_deref())?;
                spec.add(pspec);
                compound.pseudos.push(pseudo);
            }
            '*' => return None, // universal not allowed mid-compound
            _ => return None,
        }
    }
    Some((compound, spec, pseudo_element))
}

/// ::slotted() takes exactly one compound, followed only by a tree-abiding
/// pseudo-element or a forgiving selector-list pseudo-class. A supports
/// query must reject the latter when its arguments cannot follow ::slotted.
fn parse_slotted(arg: &str, tail: &str, strict: bool) -> Option<(String, Spec)> {
    let arg = arg.trim();
    let (_, mut spec, pseudo) = parse_compound(arg)?;
    if arg.is_empty() || pseudo.is_some() {
        return None;
    }
    let suffix = tail.to_ascii_lowercase();
    match suffix.as_str() {
        "" => {}
        "::before"
        | "::after"
        | "::details-content"
        | "::file-selector-button"
        | "::placeholder"
        | "::marker"
        | "::picker(select)"
        | "::picker-icon"
        | "::scroll-marker-group"
        | "::scroll-marker"
        | "::checkmark" => spec.c += 1,
        s if s.starts_with("::scroll-button(") => {
            let direction = s
                .strip_prefix("::scroll-button(")?
                .strip_suffix(')')?
                .trim();
            if !matches!(
                direction,
                "*" | "up"
                    | "right"
                    | "down"
                    | "left"
                    | "block-start"
                    | "block-end"
                    | "inline-start"
                    | "inline-end"
            ) {
                return None;
            }
            spec.c += 1;
        }
        s if !strict && (s.starts_with(":is(") || s.starts_with(":where(")) => {
            let (_, body) = s.split_once('(')?;
            let body = body.strip_suffix(')')?;
            let mut depth = 0usize;
            for c in body.chars() {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.checked_sub(1)?,
                    _ => {}
                }
            }
            if depth != 0 {
                return None;
            }
            return Some((format!("slotted({arg}){tail}"), spec));
        }
        _ => return None,
    }
    Some((format!("slotted({arg}){suffix}"), spec))
}

pub fn slotted_pseudo(arg: &str, tail: &str, strict: bool) -> Option<String> {
    parse_slotted(arg, tail, strict).map(|(key, _)| key)
}

/// Validate and normalize a pseudo-element `name` (already lowercased) plus its optional functional
/// `arg` into a canonical key. Returns `None` for unrecognized pseudo-elements or malformed args.
/// `before`/`after` are handled by the caller as their own enum variants; this covers the rest.
///
/// The key is the lowercased name, plus `(arg)` for functional pseudos where `arg` is the
/// normalized (unescaped, lowercased ident) argument. The accepted set mirrors the WPT corpus.
pub(crate) fn pseudo_element_key(name: &str, arg: Option<&str>) -> Option<String> {
    // Functional pseudo-elements: name -> validator for the argument.
    //   ::highlight(<ident>), ::view-transition-*(<ident>|*), ::picker(<ident>)
    let functional: &[&str] = &[
        "highlight",
        "part",
        "view-transition-group",
        "view-transition-image-pair",
        "view-transition-old",
        "view-transition-new",
        "picker",
    ];
    // Tree-structural / plain pseudo-elements (no argument).
    let plain: &[&str] = &[
        "first-line",
        "first-letter",
        "scroll-marker",
        "scroll-marker-group",
        "column",
        "marker",
        "placeholder",
        "selection",
        "backdrop",
        "file-selector-button",
        "-webkit-scrollbar",
        "grammar-error",
        "spelling-error",
        "target-text",
        "view-transition",
        "checkmark",
        "picker-icon",
    ];

    match arg {
        Some(raw) if name == "scroll-button" => crate::overflow::scroll_button(raw),
        Some(raw) => {
            if !functional.contains(&name) {
                return None; // a non-functional pseudo got an argument → invalid
            }
            // The argument must be a single CSS identifier. Surrounding whitespace is allowed;
            // escapes are decoded. (`*` is NOT accepted for view-transition-* in getComputedStyle.)
            let trimmed = raw.trim_matches(|c: char| c.is_ascii_whitespace());
            let ident = decode_css_ident(trimmed).filter(|s| is_css_ident(s))?;
            // `::picker(...)` only accepts the literal `select` keyword as its argument.
            if name == "picker" && !ident.eq_ignore_ascii_case("select") {
                return None;
            }
            if name == "part" {
                return Some(format!("part({ident})"));
            }
            Some(format!("{name}({})", ident.to_lowercase()))
        }
        None => {
            if plain.contains(&name) {
                Some(name.to_string())
            } else {
                None // functional pseudo without an argument, or unknown name
            }
        }
    }
}

/// Selector syntax differs from getComputedStyle's pseudo argument. Preserve
/// escapes so an identifier spelling `\*` remains distinct from a wildcard.
pub fn view_transition_pseudo(name: &str, arg: Option<&str>, tail: &str) -> Option<String> {
    if name == "view-transition" {
        return (arg.is_none() && tail.is_empty()).then(|| name.to_owned());
    }
    if !matches!(
        name,
        "view-transition-group"
            | "view-transition-image-pair"
            | "view-transition-old"
            | "view-transition-new"
    ) || !(tail.is_empty() || tail.eq_ignore_ascii_case(":only-child"))
    {
        return None;
    }
    let raw = arg?.trim();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    loop {
        if i == 0 && chars.first() == Some(&'*') {
            i += 1;
        } else {
            let mut ident = String::new();
            let start = i;
            while let Some(&c) = chars.get(i) {
                if c == '\\' {
                    ident.push(consume_escape(&chars, &mut i)?);
                } else if is_name_char(c) {
                    if c.is_ascii_digit() && (i == start || i == start + 1 && chars[start] == '-') {
                        return None;
                    }
                    ident.push(c);
                    i += 1;
                } else {
                    break;
                }
            }
            if ident.is_empty()
                || chars[start..i] == ['-']
                || matches!(
                    ident.to_ascii_lowercase().as_str(),
                    "default" | "inherit" | "initial" | "unset" | "revert" | "revert-layer"
                )
            {
                return None;
            }
        }
        match chars.get(i) {
            Some('.') => i += 1,
            None => break,
            _ => return None,
        }
    }
    Some(format!("{name}({raw}){}", tail.to_ascii_lowercase()))
}

/// Whether `s` is a valid CSS identifier: non-empty, may not start with a digit (nor `-` followed
/// by a digit), and contains only name characters. Used to validate pseudo-element arguments.
pub(crate) fn is_css_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let valid_start = |c: char| c.is_ascii_alphabetic() || c == '_' || c == '-' || !c.is_ascii();
    if !valid_start(first) {
        return false;
    }
    // `-` alone, or `-` followed by a digit, is not a valid identifier start.
    if first == '-' {
        match s.chars().nth(1) {
            None => return false,
            Some(c) if c.is_ascii_digit() => return false,
            _ => {}
        }
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
}

pub(crate) use css::consume_escape;

/// Decode a CSS identifier that may contain escapes (`\61`, `\ `, …). Returns `None` if the input
/// isn't a valid identifier (contains a raw delimiter, etc.). Used to normalize pseudo-element
/// names and functional arguments coming from `getComputedStyle`'s string argument.
pub(crate) fn decode_css_ident(s: &str) -> Option<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            out.push(consume_escape(&chars, &mut i)?);
        } else if c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
            out.push(c);
            i += 1;
        } else {
            return None; // raw delimiter (space, comma, paren, …) is not part of an identifier
        }
    }
    Some(out)
}

/// Decode one CSS <custom-ident>, excluding CSS-wide and reserved keywords.
pub fn custom_ident(s: &str) -> Option<String> {
    if matches!(s, "" | "-")
        || s.strip_prefix('-')
            .unwrap_or(s)
            .starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let name = decode_css_ident(s)?;
    (!matches!(
        name.to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "revert-rule" | "default"
    ))
    .then_some(name)
}

/// The result of normalizing `getComputedStyle`'s second (`pseudoElt`) argument per CSSOM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GcsPseudo {
    /// No pseudo (empty / null / a token that doesn't start with `:`) — use the element's own style.
    Element,
    /// A valid, recognized pseudo-element. Carries the canonical key (`"before"`, `"highlight(x)"`).
    Pseudo(String),
    /// A syntactically-valid-looking but unrecognized/invalid pseudo — yields an empty style.
    Invalid,
}

/// Normalize the `pseudoElt` argument of `getComputedStyle(elt, pseudoElt)` per the CSSOM
/// "legacy pseudo-element parsing" rules:
///   - empty / no leading `:` → ignore (use the element).
///   - one or two leading colons + a valid pseudo-element identifier (and nothing else) → that
///     pseudo-element; single-colon is legacy and only valid for before/after/first-line/first-letter.
///   - anything else (trailing tokens, unknown identifier, double-colon-required pseudos with a
///     single colon, malformed functional args) → invalid (empty style).
pub fn parse_gcs_pseudo(arg: &str) -> GcsPseudo {
    let chars: Vec<char> = arg.chars().collect();
    let n = chars.len();
    if n == 0 || chars[0] != ':' {
        return GcsPseudo::Element;
    }
    let double = n >= 2 && chars[1] == ':';
    let name_start = if double { 2 } else { 1 };
    // Read the identifier (name chars, including escapes — a backslash escapes the next run).
    let mut i = name_start;
    while i < n {
        let c = chars[i];
        if c == '\\' {
            // Consume the escape (hex run or single char) as part of the ident token.
            i += 1;
            if i < n && chars[i].is_ascii_hexdigit() {
                let mut len = 0;
                while i < n && len < 6 && chars[i].is_ascii_hexdigit() {
                    i += 1;
                    len += 1;
                }
                if i < n && chars[i].is_ascii_whitespace() {
                    i += 1;
                }
            } else if i < n {
                i += 1;
            }
        } else if c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
            i += 1;
        } else {
            break;
        }
    }
    let name_raw: String = chars[name_start..i].iter().collect();
    let Some(name) = decode_css_ident(&name_raw) else {
        return GcsPseudo::Invalid;
    };
    let name_l = name.to_ascii_lowercase();

    // Optional functional argument. Per the CSSOM legacy-pseudo grammar, an unterminated `(` is
    // tolerated (auto-closed at end of input): `::highlight(\nname` parses like `::highlight(name)`.
    let arg_opt: Option<String> = if i < n && chars[i] == '(' {
        let astart = i + 1;
        let mut k = astart;
        while k < n && chars[k] != ')' {
            k += 1;
        }
        let a: String = chars[astart..k].iter().collect();
        // Consume the `)` if present; otherwise we're at end of input (auto-closed).
        i = if k < n { k + 1 } else { k };
        Some(a)
    } else {
        None
    };

    // Nothing (except trailing whitespace? no — CSSOM forbids trailing tokens) may follow.
    if i != n {
        return GcsPseudo::Invalid;
    }

    // before/after (both colon forms) and the legacy four (single colon ok); everything else needs
    // double colon.
    let legacy_single = matches!(
        name_l.as_str(),
        "before" | "after" | "first-line" | "first-letter"
    );
    if !double && !legacy_single {
        return GcsPseudo::Invalid;
    }
    match name_l.as_str() {
        "before" if arg_opt.is_none() => GcsPseudo::Pseudo("before".to_string()),
        "after" if arg_opt.is_none() => GcsPseudo::Pseudo("after".to_string()),
        _ => match pseudo_element_key(&name_l, arg_opt.as_deref()) {
            Some(key) => GcsPseudo::Pseudo(key),
            None => GcsPseudo::Invalid,
        },
    }
}

/// Read exactly one value token and an optional case modifier. A quoted
/// string ends at its closing delimiter even when the modifier is adjacent.
pub fn attribute_selector_value(raw: &str) -> Option<(String, Option<char>)> {
    let chars: Vec<_> = raw.trim_ascii().chars().collect();
    let mut value = String::new();
    let mut i = 0;
    if let Some(&quote @ ('\'' | '"')) = chars.first() {
        i += 1;
        loop {
            match *chars.get(i)? {
                c if c == quote => {
                    i += 1;
                    break;
                }
                '\\' => value.push(consume_escape(&chars, &mut i)?),
                '\n' | '\r' | '\x0c' => return None,
                c => {
                    value.push(c);
                    i += 1;
                }
            }
        }
    } else {
        if chars.first().is_none_or(char::is_ascii_digit)
            || (chars.first() == Some(&'-') && chars.get(1).is_none_or(char::is_ascii_digit))
        {
            return None;
        }
        while let Some(&c) = chars.get(i) {
            if c == '\\' {
                value.push(consume_escape(&chars, &mut i)?);
            } else if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii() {
                value.push(c);
                i += 1;
            } else {
                break;
            }
        }
        if value.is_empty() {
            return None;
        }
    }
    let tail: String = chars[i..].iter().collect();
    let flag = match decode_css_ident(tail.trim_ascii())?
        .to_ascii_lowercase()
        .as_str()
    {
        "" => None,
        "i" => Some('i'),
        "s" => Some('s'),
        _ => return None,
    };
    Some((value, flag))
}

/// Parse the inside of an attribute selector, including the presence-only form.
pub(crate) fn parse_attr(inner: &str) -> Option<AttrSel> {
    let (name, op, value, flag) = if let Some((lhs, raw)) = inner.split_once('=') {
        let (name, op) = match lhs.as_bytes().last() {
            Some(b'~') => (&lhs[..lhs.len() - 1], AttrOp::Includes),
            Some(b'|') => (&lhs[..lhs.len() - 1], AttrOp::DashMatch),
            Some(b'^') => (&lhs[..lhs.len() - 1], AttrOp::Prefix),
            Some(b'$') => (&lhs[..lhs.len() - 1], AttrOp::Suffix),
            Some(b'*') => (&lhs[..lhs.len() - 1], AttrOp::Substring),
            _ => (lhs, AttrOp::Equals),
        };
        let (value, flag) = attribute_selector_value(raw)?;
        (name, op, value, flag)
    } else {
        (inner, AttrOp::Exists, String::new(), None)
    };
    let (prefix, local) = name
        .trim_ascii()
        .split_once('|')
        .unwrap_or(("", name.trim_ascii()));
    if local.is_empty()
        || local == "-"
        || local
            .strip_prefix('-')
            .unwrap_or(local)
            .starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let mut name = decode_css_ident(local)?;
    if !matches!(prefix, "" | "*") {
        name = format!("{}|{name}", decode_css_ident(prefix)?);
    }
    Some(AttrSel {
        name: name.to_ascii_lowercase(),
        op,
        value,
        case_insensitive: flag.map(|c| c == 'i'),
    })
}

/// Parse a pseudo-class by name (+ optional functional argument). Returns the pseudo and its
/// specificity contribution. `None` only for genuinely unparseable functional args.
pub(crate) fn parse_pseudo(name: &str, arg: Option<&str>) -> Option<(Pseudo, Spec)> {
    let class_spec = Spec { a: 0, b: 1, c: 0 };
    let p = match name {
        "first-child" => Pseudo::FirstChild,
        "last-child" => Pseudo::LastChild,
        "only-child" => Pseudo::OnlyChild,
        "first-of-type" => Pseudo::FirstOfType,
        "last-of-type" => Pseudo::LastOfType,
        "only-of-type" => Pseudo::OnlyOfType,
        "root" => Pseudo::Root,
        "empty" => Pseudo::Empty,
        "checked" => Pseudo::Checked,
        "indeterminate" => Pseudo::Indeterminate,
        "disabled" => Pseudo::Disabled,
        "enabled" => Pseudo::Enabled,
        "required" => Pseudo::Required,
        "optional" => Pseudo::Optional,
        "link" | "any-link" => Pseudo::Link,
        "visited" => Pseudo::Visited,
        "hover" => Pseudo::Hover,
        "focus" => Pseudo::Focus,
        "active" => Pseudo::Active,
        "focus-within" => Pseudo::FocusWithin,
        "focus-visible" => Pseudo::FocusVisible,
        "modal" => Pseudo::Modal,
        "fullscreen" => Pseudo::Fullscreen,
        "popover-open" => Pseudo::PopoverOpen,
        // Best-effort never-match (parse cleanly, never match).
        "target" => Pseudo::Target(None),
        "target-before" => Pseudo::ScrollTarget(std::cmp::Ordering::Less),
        "target-current" => Pseudo::ScrollTarget(std::cmp::Ordering::Equal),
        "target-after" => Pseudo::ScrollTarget(std::cmp::Ordering::Greater),
        "scope" => Pseudo::Scope(None),
        "host" => {
            if let Some(arg) = arg {
                let (inner, specificity, pseudo) = parse_compound(arg.trim())?;
                if arg.trim().is_empty() || pseudo.is_some() {
                    return None;
                }
                let mut spec = class_spec;
                spec.add(specificity);
                return Some((Pseudo::Host(Some(Box::new(inner))), spec));
            }
            Pseudo::Host(None)
        }
        "dir" => Pseudo::Dir(match arg?.trim().to_ascii_lowercase().as_str() {
            "rtl" => true,
            "ltr" => false,
            _ => return None,
        }),
        "default" | "placeholder-shown" | "read-only" | "read-write" | "in-range"
        | "out-of-range" | "valid" | "invalid" => Pseudo::ControlState(name.into()),
        "defined" | "host-context" | "autofill" => Pseudo::NeverMatch,
        "lang" => {
            let a = arg?.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if a.is_empty() {
                return None;
            }
            Pseudo::Lang(a.to_ascii_lowercase())
        }
        "heading" => Pseudo::Heading(match arg {
            Some(s) => Some(heading_levels(s)?),
            None => None,
        }),
        "nth-child" | "nth-last-child" => {
            let arg = arg?;
            let last = name == "nth-last-child";
            if let Some(i) = arg.as_bytes().windows(4).position(|w| {
                w[0].is_ascii_whitespace()
                    && w[1..3].eq_ignore_ascii_case(b"of")
                    && w[3].is_ascii_whitespace()
            }) {
                let selectors = parse_selector_list(arg[i + 4..].trim())?;
                if selectors.iter().any(|s| s.pseudo_element.is_some()) {
                    return None;
                }
                let mut spec = selectors.iter().fold(Spec::default(), |acc, s| {
                    acc.max_with(unpack_spec(s.specificity))
                });
                spec.add(class_spec);
                return Some((
                    Pseudo::FilteredNth(parse_nth(arg[..i].trim())?, last, selectors),
                    spec,
                ));
            }
            if last {
                Pseudo::NthLastChild(parse_nth(arg)?)
            } else {
                Pseudo::NthChild(parse_nth(arg)?)
            }
        }
        "nth-of-type" => Pseudo::NthOfType(parse_nth(arg?)?),
        "nth-last-of-type" => Pseudo::NthLastOfType(parse_nth(arg?)?),
        "has" => {
            let mut list = Vec::new();
            let mut spec = Spec::default();
            for piece in split_selector_list(arg?) {
                if piece.trim().is_empty() {
                    return None;
                }
                // A universal anchor contributes no specificity. The parser supplies
                // the implicit descendant combinator or consumes an explicit >, +, ~.
                let relative = parse_complex(&format!("* {piece}"))?;
                if relative.parts.len() < 2 || invalid_relative(&relative) {
                    return None;
                }
                spec = spec.max_with(unpack_spec(relative.specificity));
                list.push(relative);
            }
            return Some((Pseudo::Has(list), spec));
        }
        "not" => {
            let list = parse_selector_list(arg?)?;
            if list
                .iter()
                .any(|selector| selector.pseudo_element.is_some())
            {
                return None;
            }
            let s = list.iter().fold(Spec::default(), |acc, c| {
                acc.max_with(unpack_spec(c.specificity))
            });
            return Some((Pseudo::Not(list), s));
        }
        "is" | "matches" => {
            let list = parse_selector_list(arg?)?;
            let s = list.iter().fold(Spec::default(), |acc, c| {
                acc.max_with(unpack_spec(c.specificity))
            });
            return Some((Pseudo::Is(list), s));
        }
        "where" => {
            let list = parse_selector_list(arg?)?;
            // :where() contributes ZERO specificity.
            return Some((Pseudo::Where(list), Spec::default()));
        }
        // Unknown pseudo-class: best-effort never-match (don't drop the rule — the rest of the
        // compound may still be useful, but this element won't match it).
        _ => Pseudo::Unknown,
    };
    Some((p, class_spec))
}

/// Unpack a packed specificity back to components (for `:is`/`:not` "most specific arg").
pub(crate) fn unpack_spec(packed: u32) -> Spec {
    Spec {
        a: packed / 10000,
        b: (packed / 100) % 100,
        c: packed % 100,
    }
}

/// Parse a comma-separated selector list (the argument of `:is/:where/:not`).
pub(crate) fn parse_selector_list(arg: &str) -> Option<Vec<ComplexSelector>> {
    let mut out = Vec::new();
    for piece in split_selector_list(arg) {
        let p = piece.trim();
        if p.is_empty() {
            continue;
        }
        out.push(parse_complex(p)?);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Split a selector list on top-level commas (not inside [], (), or quotes).
pub(crate) fn split_selector_list(s: &str) -> Vec<String> {
    let s = css::strip_comments(s);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut brk = 0i32;
    let mut par = 0i32;
    let mut quote: Option<char> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            cur.push(c);
            cur.extend(chars.next());
            continue;
        }
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '[' => {
                brk += 1;
                cur.push(c);
            }
            ']' => {
                brk -= 1;
                cur.push(c);
            }
            '(' => {
                par += 1;
                cur.push(c);
            }
            ')' => {
                par -= 1;
                cur.push(c);
            }
            ',' if brk == 0 && par == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Parse an `An+B` micro-syntax (`odd`, `even`, `3`, `2n`, `2n+1`, `-n+3`, `n`).
pub fn parse_nth(arg: &str) -> Option<NthArg> {
    fn integer(digits: &str, negative: bool) -> Option<i32> {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // Clamp while accumulating so the negative limit is representable.
        Some(digits.bytes().fold(0i32, |n, b| {
            let digit = i32::from(b - b'0');
            n.saturating_mul(10)
                .saturating_add(if negative { -digit } else { digit })
        }))
    }
    fn signed(s: &str) -> Option<i32> {
        integer(s.strip_prefix(['+', '-']).unwrap_or(s), s.starts_with('-'))
    }
    let whitespace = [' ', '\n', '\r', '\t', '\x0c'];
    let s = arg.trim_matches(whitespace);
    if s.eq_ignore_ascii_case("odd") {
        return Some(NthArg { a: 2, b: 1 });
    }
    if s.eq_ignore_ascii_case("even") {
        return Some(NthArg { a: 2, b: 0 });
    }
    let Some((coefficient, tail)) = s.split_once(['n', 'N']) else {
        return Some(NthArg {
            a: 0,
            b: signed(s)?,
        });
    };
    // The leading sign, coefficient and n must be contiguous. Whitespace
    // can surround the offset sign, but must never join separate numbers.
    let a = match coefficient {
        "" | "+" => 1,
        "-" => -1,
        _ => signed(coefficient)?,
    };
    let tail = tail.trim_start_matches(whitespace);
    let b = if tail.is_empty() {
        0
    } else {
        let digits = tail
            .strip_prefix(['+', '-'])?
            .trim_start_matches(whitespace);
        integer(digits, tail.starts_with('-'))?
    };
    Some(NthArg { a, b })
}

impl std::fmt::Display for NthArg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.a {
            0 => return write!(f, "{}", self.b),
            1 => f.write_str("n")?,
            -1 => f.write_str("-n")?,
            a => write!(f, "{a}n")?,
        }
        if self.b != 0 {
            write!(f, "{:+}", self.b)?
        }
        Ok(())
    }
}

/// A valid CSS identifier for our purposes: letters, digits, `-`, `_`, not starting empty.
pub(crate) fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_name_char)
}

/// A character allowed inside a class/id/type/pseudo name.
pub(crate) fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '\\' || !c.is_ascii()
}

// ===========================================================================================
// Matching against the tree (right-to-left, with backtracking)
// ===========================================================================================

/// Helper: borrow an element's [`ElementData`] for a node id, if it is an element.
pub(crate) fn el_of(doc: &dom::Document, id: dom::NodeId) -> Option<&dom::ElementData> {
    if id.0 >= doc.len() {
        return None;
    }
    match &doc.get(id).data {
        dom::NodeData::Element(e) => Some(e),
        _ => None,
    }
}

/// Element parent of `id` (skips non-element ancestors — though in practice the parent of an
/// element is the document or another element).
pub(crate) fn parent_of(doc: &dom::Document, id: dom::NodeId) -> Option<dom::NodeId> {
    doc.get(id).parent
}

/// Preceding *element* sibling of `id` (immediately before, skipping text/comment nodes).
pub(crate) fn prev_element_sibling(doc: &dom::Document, id: dom::NodeId) -> Option<dom::NodeId> {
    let parent = parent_of(doc, id)?;
    let kids = &doc.get(parent).children;
    let pos = kids.iter().position(|&c| c == id)?;
    kids[..pos]
        .iter()
        .rev()
        .copied()
        .find(|&c| el_of(doc, c).is_some())
}

/// All preceding element siblings of `id`, nearest-first.
pub(crate) fn prev_element_siblings(doc: &dom::Document, id: dom::NodeId) -> Vec<dom::NodeId> {
    let Some(parent) = parent_of(doc, id) else {
        return Vec::new();
    };
    let kids = &doc.get(parent).children;
    let Some(pos) = kids.iter().position(|&c| c == id) else {
        return Vec::new();
    };
    kids[..pos]
        .iter()
        .rev()
        .copied()
        .filter(|&c| el_of(doc, c).is_some())
        .collect()
}

/// ParentNode has no namespace resolver. Reject undeclared prefixes and
/// unknown pseudos even inside nested selectors, before visiting any node.
pub(crate) fn prepare_query(
    selector: &mut ComplexSelector,
    target: Option<dom::NodeId>,
    scope: Option<dom::NodeId>,
) -> bool {
    for (_, c) in &mut selector.parts {
        if matches!(c.type_ns, NsConstraint::Prefixed(_))
            || c.attrs.iter().any(|a| !is_ident(&a.name))
        {
            return false;
        }
        for pseudo in &mut c.pseudos {
            match pseudo {
                Pseudo::Unknown => return false,
                Pseudo::Target(node) => *node = target,
                Pseudo::Scope(node) => *node = scope,
                // DOM queries must never reveal a link's visited state.
                Pseudo::Visited => *pseudo = Pseudo::NeverMatch,
                Pseudo::Not(args) | Pseudo::Has(args) | Pseudo::FilteredNth(_, _, args) => {
                    if !args.iter_mut().all(|arg| prepare_query(arg, target, scope)) {
                        return false;
                    }
                }
                Pseudo::Is(args) | Pseudo::Where(args) => {
                    args.retain_mut(|arg| prepare_query(arg, target, scope))
                }
                _ => {}
            }
        }
    }
    true
}

/// Parse the whole (unforgiving) selector list once. An invalid selector is
/// distinct from an empty snapshot, including when the root has no children.
pub fn query_descendants(
    doc: &dom::Document,
    root: dom::NodeId,
    selectors: &str,
    target: Option<dom::NodeId>,
) -> Option<Vec<dom::NodeId>> {
    query_snapshot(doc, root, selectors, target).map(|snapshot| snapshot.nodes)
}

/// Only tree-dependent results can be reused across calls at one DOM version.
pub struct QuerySnapshot {
    pub nodes: Vec<dom::NodeId>,
    pub tree_only: bool,
}

fn tree_only(sel: &ComplexSelector) -> bool {
    sel.parts.iter().all(|(_, c)| {
        c.pseudos.iter().all(|p| match p {
            Pseudo::Has(args) | Pseudo::Not(args) | Pseudo::Is(args) | Pseudo::Where(args) => {
                args.iter().all(tree_only)
            }
            Pseudo::Root
            | Pseudo::Scope(_)
            | Pseudo::Empty
            | Pseudo::FirstChild
            | Pseudo::LastChild
            | Pseudo::OnlyChild
            | Pseudo::FirstOfType
            | Pseudo::LastOfType
            | Pseudo::OnlyOfType
            | Pseudo::NthChild(_)
            | Pseudo::NthLastChild(_)
            | Pseudo::NthOfType(_)
            | Pseudo::NthLastOfType(_) => true,
            _ => false,
        })
    })
}

mod query_index;
pub use query_index::QueryIndex;

pub fn query_snapshot(
    doc: &dom::Document,
    root: dom::NodeId,
    selectors: &str,
    target: Option<dom::NodeId>,
) -> Option<QuerySnapshot> {
    Some(scan_groups(
        doc,
        root,
        &query_groups(doc, root, selectors, target)?,
        false,
    ))
}

/// Validate the complete list before stopping at its first match in tree order.
/// Callers that need to filter shadow descendants must use a full snapshot.
pub fn query_first(
    doc: &dom::Document,
    root: dom::NodeId,
    selectors: &str,
    target: Option<dom::NodeId>,
) -> Option<QuerySnapshot> {
    Some(scan_groups(
        doc,
        root,
        &query_groups(doc, root, selectors, target)?,
        true,
    ))
}

fn query_groups(
    doc: &dom::Document,
    root: dom::NodeId,
    selectors: &str,
    target: Option<dom::NodeId>,
) -> Option<Vec<ComplexSelector>> {
    let scope = match doc.get(root).data {
        dom::NodeData::Document => doc
            .get(root)
            .children
            .iter()
            .copied()
            .find(|&n| el_of(doc, n).is_some()),
        dom::NodeData::Element(_) => Some(root),
        _ => None,
    };
    let mut groups = Vec::new();
    for group in split_selector_list(selectors) {
        let mut selector = parse_complex(&group)?;
        if !prepare_query(&mut selector, target, scope) {
            return None;
        }
        if selector.pseudo_element.is_none() {
            groups.push(selector);
        }
    }
    Some(groups)
}

fn scan_groups(
    doc: &dom::Document,
    root: dom::NodeId,
    groups: &[ComplexSelector],
    first_only: bool,
) -> QuerySnapshot {
    // Large tables of contents query many IDs at once. Scan in tree order
    // so duplicate IDs and repeated selectors retain querySelectorAll semantics.
    let ids = (groups.len() >= 8
        && !NAMESPACE_BINDINGS.with(|env| env.borrow().default_ns.is_some()))
    .then(|| {
        groups
            .iter()
            .map(|group| {
                let [(_, c)] = group.parts.as_slice() else {
                    return None;
                };
                if c.type_ns == NsConstraint::Unspecified
                    && c.type_part.is_none()
                    && c.ids.len() == 1
                    && c.classes.is_empty()
                    && c.pseudos.is_empty()
                    && c.attrs.is_empty()
                {
                    Some(c.ids[0].as_str())
                } else {
                    None
                }
            })
            .collect::<Option<std::collections::HashSet<_>>>()
    })
    .flatten();
    let cache = HasCache {
        // A single compound is visited once per candidate. Only selectors
        // with a left-hand side can retest an anchor for different subjects.
        single_compounds: groups.iter().all(|g| g.parts.len() == 1),
        ..HasCache::default()
    };
    let mut result = Vec::new();
    let mut work: Vec<_> = doc.get(root).children.iter().rev().copied().collect();
    while let Some(id) = work.pop() {
        let matched = if let Some(ids) = &ids {
            el_of(doc, id)
                .and_then(|el| el.id())
                .is_some_and(|name| ids.contains(name))
        } else {
            groups
                .iter()
                .any(|g| match_selector(doc, id, g, Some(&cache)))
        };
        if matched {
            result.push(id);
            if first_only {
                break;
            }
        }
        work.extend(doc.get(id).children.iter().rev().copied());
    }
    QuerySnapshot {
        nodes: result,
        tree_only: groups.iter().all(tree_only),
    }
}

/// Match Element.matches() against the receiver, even outside the document tree.
/// Validate every group, including those after an earlier match.
pub fn element_matches(doc: &dom::Document, id: dom::NodeId, selectors: &str) -> Option<bool> {
    let mut matched = false;
    for group in split_selector_list(selectors) {
        let mut selector = parse_complex(&group)?;
        if !prepare_query(&mut selector, None, Some(id)) {
            return None;
        }
        if !matched && selector.pseudo_element.is_none() {
            matched = complex_matches(doc, id, &selector);
        }
    }
    Some(matched)
}

fn invalid_relative(selector: &ComplexSelector) -> bool {
    selector.pseudo_element.is_some()
        || selector.parts.iter().any(|(_, c)| {
            c.pseudos.iter().any(|p| match p {
                Pseudo::Has(_) => true,
                Pseudo::Is(list) | Pseudo::Where(list) | Pseudo::Not(list) => {
                    list.iter().any(invalid_relative)
                }
                _ => false,
            })
        })
}

/// Walk forward from the :has() anchor so no step can match outside its scope.
/// Parts are stored in reverse source order, with the anchor last.
fn relative_matches(
    doc: &dom::Document,
    anchor: dom::NodeId,
    parts: &[(Combinator, Compound)],
) -> bool {
    let Some(((comb, _), rest)) = parts.split_last() else {
        return false;
    };
    let Some((_, next)) = rest.last() else {
        return true;
    };
    let matches = |id| compound_matches(doc, id, next, None) && relative_matches(doc, id, rest);
    match comb {
        Combinator::Child => doc.get(anchor).children.iter().copied().any(matches),
        Combinator::Descendant => {
            let mut stack = doc.get(anchor).children.clone();
            while let Some(id) = stack.pop() {
                if matches(id) {
                    return true;
                }
                stack.extend(doc.get(id).children.iter().copied());
            }
            false
        }
        Combinator::NextSibling | Combinator::SubsequentSibling => {
            let Some(parent) = parent_of(doc, anchor) else {
                return false;
            };
            let mut siblings = doc
                .get(parent)
                .children
                .iter()
                .copied()
                .skip_while(|&id| id != anchor)
                .skip(1)
                .filter(|&id| el_of(doc, id).is_some());
            if *comb == Combinator::NextSibling {
                siblings.next().is_some_and(matches)
            } else {
                siblings.any(matches)
            }
        }
        Combinator::Subject => false,
    }
}

/// A short history per :has() expression bounds storage by selector count.
/// The index owns its compiled selectors throughout a single cascade. Their
/// addresses identify expressions without retaining results across DOM edits.
#[derive(Default)]
pub(crate) struct HasCache {
    single_compounds: bool,
    positions: std::cell::RefCell<std::collections::HashMap<dom::NodeId, ElementPositions>>,
    preceding: std::cell::RefCell<std::collections::HashMap<*const Compound, PrefixMatch>>,
    recent: std::cell::RefCell<std::collections::HashMap<*const Pseudo, RecentAnchors>>,
    siblings: std::cell::RefCell<std::collections::HashMap<*const ComplexSelector, SiblingMatches>>,
}

// Descendant matching can backtrack through several nested anchors for
// each subject. Keeping only the last one would rescan each subtree.
#[derive(Default)]
struct RecentAnchors([Option<(dom::NodeId, bool)>; 4]);

#[derive(Clone, Copy)]
struct PrefixMatch {
    parent: dom::NodeId,
    // All siblings strictly before this position have been considered.
    position: usize,
    matched: bool,
}

struct SiblingMatches {
    parent: dom::NodeId,
    position: usize,
    // For ~, the next match or children.len() if the suffix has no match.
    next_match: usize,
}

impl HasCache {
    // In document order, each sibling list needs only two forward cursors:
    // the current anchor and the first matching element after that anchor.
    fn relative(&self, doc: &dom::Document, id: dom::NodeId, sel: &ComplexSelector) -> bool {
        let [prefix @ .., (_, next), (comb @ (Combinator::NextSibling | Combinator::SubsequentSibling), _)] =
            sel.parts.as_slice()
        else {
            return relative_matches(doc, id, &sel.parts);
        };
        // For chains such as :has(+ span + a), reuse the cursor for the
        // first step but require the whole suffix to match at that sibling.
        let matches = |n| {
            compound_matches(doc, n, next, None)
                && (prefix.is_empty()
                    || relative_matches(doc, n, &sel.parts[..sel.parts.len() - 1]))
        };
        let Some(parent) = parent_of(doc, id) else {
            return false;
        };
        let children = &doc.get(parent).children;
        if children.len() < 16 {
            return relative_matches(doc, id, &sel.parts);
        }
        let mut cache = self.siblings.borrow_mut();
        let initial = || SiblingMatches {
            parent,
            position: 0,
            next_match: 0,
        };
        let cursor = cache.entry(std::ptr::from_ref(sel)).or_insert_with(initial);
        if cursor.parent != parent {
            *cursor = initial();
        }
        if let Some(offset) = children[cursor.position..].iter().position(|&n| n == id) {
            cursor.position += offset;
        } else {
            // Backtracking may revisit an earlier anchor. Discard the suffix
            // result because an intervening match could have been skipped.
            let Some(pos) = children[..cursor.position].iter().position(|&n| n == id) else {
                return false;
            };
            cursor.position = pos;
            cursor.next_match = 0;
        }
        let start = cursor.position + 1;
        if *comb == Combinator::NextSibling {
            return children[start..]
                .iter()
                .copied()
                .find(|&n| el_of(doc, n).is_some())
                .is_some_and(matches);
        }
        if cursor.next_match < start {
            cursor.next_match = children[start..]
                .iter()
                .position(|&n| matches(n))
                .map_or(children.len(), |offset| start + offset);
        }
        cursor.next_match < children.len()
    }

    fn matches(&self, pseudo: &Pseudo, id: dom::NodeId, evaluate: impl FnOnce() -> bool) -> bool {
        if self.single_compounds {
            return evaluate();
        }
        let key = std::ptr::from_ref(pseudo);
        if let Some(recent) = self.recent.borrow().get(&key) {
            for &(anchor, result) in recent.0.iter().flatten() {
                if anchor == id {
                    return result;
                }
            }
        }
        let result = evaluate();
        let mut cache = self.recent.borrow_mut();
        let recent = cache.entry(key).or_default();
        recent.0.rotate_right(1);
        recent.0[0] = Some((id, result));
        result
    }
}

#[cfg(test)]
#[test]
fn sibling_prefix_matches_uncached_search_across_parents_and_backtracking() {
    let mut doc = dom::Document::new();
    let mut lists = Vec::new();
    for _ in 0..2 {
        let list = doc.append_element(doc.root(), "ul");
        let mut items = Vec::new();
        for i in 0..25 {
            doc.append_child(list, dom::NodeData::Text(" ".into()));
            items.push(doc.append_element(list, if i == 7 { "b" } else { "li" }));
        }
        lists.push(items);
    }
    for source in [
        "ul > b ~ li",
        "ol > b ~ li",
        "b ~ li ~ li",
        "li:not(b ~ li)",
        "li:has(+ li + b)",
        "li:has(~ li + b)",
        "li:has(+ li + li)",
    ] {
        let compiled = compile_selector(source).unwrap();
        let cache = HasCache::default();
        for list in [&lists[0], &lists[1], &lists[0]] {
            for i in [0, 4, 5, 6, 8, 9, 20, 6, 8, 24, 1] {
                let id = list[i];
                assert_eq!(
                    match_selector(&doc, id, &compiled.selector, Some(&cache)),
                    match_selector(&doc, id, &compiled.selector, None),
                    "{source} {i}"
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn has_cache_checks_expression_and_anchor_before_reuse() {
    let cache = HasCache::default();
    let a = Pseudo::Has(Vec::new());
    let b = Pseudo::Has(Vec::new());
    let one = dom::NodeId(1);
    let two = dom::NodeId(2);
    assert!(cache.matches(&a, one, || true));
    assert!(cache.matches(&a, one, || panic!("repeated positive search")));
    assert!(!cache.matches(&b, one, || false));
    assert!(!cache.matches(&b, one, || panic!("repeated negative search")));
    assert!(!cache.matches(&a, two, || false));
    assert!(cache.matches(&a, one, || panic!("rescanned outer anchor")));
    assert!(!cache.matches(&a, two, || panic!("rescanned inner anchor")));
    assert_eq!(cache.recent.borrow().len(), 2);
}

/// Match a full complex selector against node `id` (right-to-left with backtracking).
pub(crate) fn complex_matches(doc: &dom::Document, id: dom::NodeId, sel: &ComplexSelector) -> bool {
    match_selector(doc, id, sel, None)
}

pub(crate) fn match_selector(
    doc: &dom::Document,
    id: dom::NodeId,
    sel: &ComplexSelector,
    cache: Option<&HasCache>,
) -> bool {
    match_scoped_selector(doc, id, sel, cache, None)
}

/// Only the shadow tree owning the stylesheet can expose its host. DOM
/// selector queries and document styles have no such matching context.
pub(crate) fn match_scoped_selector(
    doc: &dom::Document,
    id: dom::NodeId,
    sel: &ComplexSelector,
    cache: Option<&HasCache>,
    host: Option<dom::NodeId>,
) -> bool {
    // Subject (parts[0]) must match `id`; then recurse leftward.
    if el_of(doc, id).is_none() {
        return false;
    }
    if !scoped_compound_matches(doc, id, &sel.parts[0].1, cache, host) {
        return false;
    }
    match_from(doc, id, &sel.parts, 1, cache, host)
}

/// Match the remaining parts `sel[idx..]` against the tree, given that `sel[idx-1]` matched at
/// `node`. Each part carries the combinator relating it to the part on its right.
fn match_from(
    doc: &dom::Document,
    node: dom::NodeId,
    parts: &[(Combinator, Compound)],
    idx: usize,
    cache: Option<&HasCache>,
    host: Option<dom::NodeId>,
) -> bool {
    if idx >= parts.len() {
        return true;
    }
    let (comb, compound) = &parts[idx];
    // A shadow fragment has no element type. Only a scoped host selector
    // may cross it, and :scope can still explicitly name the fragment.
    let ancestor = |child| {
        let parent = parent_of(doc, child)?;
        if !doc.get(parent).is_shadow_root
            || compound
                .pseudos
                .iter()
                .any(|p| matches!(p, Pseudo::Scope(Some(id)) if *id == parent))
        {
            return Some(parent);
        }
        if idx + 1 == parts.len() && compound.targets_host() {
            return parent_of(doc, parent);
        }
        None
    };
    match comb {
        Combinator::Subject => true, // shouldn't happen past index 0
        Combinator::Child => {
            if let Some(p) = ancestor(node) {
                if el_of(doc, p).is_some() && scoped_compound_matches(doc, p, compound, cache, host)
                {
                    return match_from(doc, p, parts, idx + 1, cache, host);
                }
            }
            false
        }
        Combinator::Descendant => {
            // Try each ancestor; backtrack.
            let mut cur = ancestor(node);
            while let Some(a) = cur {
                if el_of(doc, a).is_some()
                    && scoped_compound_matches(doc, a, compound, cache, host)
                    && match_from(doc, a, parts, idx + 1, cache, host)
                {
                    return true;
                }
                cur = ancestor(a);
            }
            false
        }
        Combinator::NextSibling => {
            if let Some(s) = prev_element_sibling(doc, node) {
                if scoped_compound_matches(doc, s, compound, cache, host) {
                    return match_from(doc, s, parts, idx + 1, cache, host);
                }
            }
            false
        }
        Combinator::SubsequentSibling => {
            let Some(parent) = parent_of(doc, node) else {
                return false;
            };
            let children = &doc.get(parent).children;
            let matches = |&s: &dom::NodeId| {
                scoped_compound_matches(doc, s, compound, cache, host)
                    && match_from(doc, s, parts, idx + 1, cache, host)
            };
            let Some(cache) = cache.filter(|_| children.len() >= 16) else {
                return children
                    .iter()
                    .position(|&id| id == node)
                    .is_some_and(|pos| children[..pos].iter().rev().any(matches));
            };
            // A ~ B tests the same left-hand selector for every B in a list.
            // Reuse the prefix only within this cascade. Copy the cursor out
            // before recursing because A can itself contain sibling selectors.
            let key = std::ptr::from_ref(compound);
            let mut prefix = cache
                .preceding
                .borrow()
                .get(&key)
                .copied()
                .filter(|p| p.parent == parent)
                .unwrap_or(PrefixMatch {
                    parent,
                    position: 0,
                    matched: false,
                });
            let pos = if let Some(offset) = children[prefix.position..]
                .iter()
                .position(|&id| id == node)
            {
                prefix.position + offset
            } else {
                // Backtracking can revisit a node before the first match.
                let Some(pos) = children[..prefix.position]
                    .iter()
                    .position(|&id| id == node)
                else {
                    return false;
                };
                prefix.position = 0;
                prefix.matched = false;
                pos
            };
            prefix.matched =
                prefix.matched || children[prefix.position..pos].iter().rev().any(matches);
            prefix.position = pos;
            cache.preceding.borrow_mut().insert(key, prefix);
            prefix.matched
        }
    }
}

/// Does node `id` (which must be an element) match a single compound selector?
fn compound_matches(
    doc: &dom::Document,
    id: dom::NodeId,
    c: &Compound,
    cache: Option<&HasCache>,
) -> bool {
    scoped_compound_matches(doc, id, c, cache, None)
}

fn scoped_compound_matches(
    doc: &dom::Document,
    id: dom::NodeId,
    c: &Compound,
    cache: Option<&HasCache>,
    host: Option<dom::NodeId>,
) -> bool {
    let Some(el) = el_of(doc, id) else {
        return false;
    };
    if let Some(t) = &c.type_part {
        if el.tag != *t && (doc.is_xml || !el.tag.eq_ignore_ascii_case(t)) {
            return false;
        }
    }
    // Namespace constraint on the (possibly implied universal) type selector. Only enforced when an
    // `@namespace` rule is in scope; otherwise every constraint matches (so non-namespaced pages are
    // unaffected). `el.namespace == None` means the HTML namespace.
    if !namespace_matches(&c.type_ns, el.namespace.as_deref()) {
        return false;
    }
    for want in &c.ids {
        match el.id() {
            Some(eid) if eid == want => {}
            _ => return false,
        }
    }
    for class in &c.classes {
        if !el.classes().any(|cl| cl == class) {
            return false;
        }
    }
    for attr in &c.attrs {
        if !attr_matches(el, attr) {
            return false;
        }
    }
    for p in &c.pseudos {
        if let Pseudo::Host(filter) = p {
            if Some(id) != host
                || filter
                    .as_ref()
                    .is_some_and(|arg| !compound_matches(doc, id, arg, cache))
            {
                return false;
            }
        } else if !pseudo_matches(doc, id, el, p, cache) {
            return false;
        }
    }
    true
}

/// The XHTML namespace URI. An element with `namespace == None` (a normal HTML element) is treated
/// as being in this namespace for `@namespace` matching.
pub(crate) const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";

/// Does a selector's namespace constraint match an element's namespace? `el_ns` is the element's
/// namespace URI (`None` = HTML, treated as the XHTML namespace). Only enforced when an
/// `@namespace` environment is in scope; with no `@namespace` rules every constraint passes, so
/// ordinary (non-namespaced) pages match exactly as they did before this feature.
pub(crate) fn namespace_matches(constraint: &NsConstraint, el_ns: Option<&str>) -> bool {
    // The common case: no namespace component on the selector and no `@namespace` rule in scope.
    // Resolve without touching the bindings (and never constrain) so non-namespaced pages are fast
    // and unaffected.
    if *constraint == NsConstraint::Unspecified {
        return NAMESPACE_BINDINGS.with(|c| {
            let env = c.borrow();
            match &env.default_ns {
                // With a declared default namespace, an unspecified type is constrained to it.
                Some(def) => el_ns.unwrap_or(XHTML_NS) == def,
                None => true, // no default → matches any namespace
            }
        });
    }
    NAMESPACE_BINDINGS.with(|c| {
        let env = c.borrow();
        // The element's effective namespace URI (HTML elements default to XHTML).
        let el_uri = el_ns.unwrap_or(XHTML_NS);
        match constraint {
            NsConstraint::Any => true,
            // `|tag` = the null namespace: matches only elements explicitly in no namespace.
            NsConstraint::None => el_uri.is_empty(),
            NsConstraint::Unspecified => match &env.default_ns {
                // With a default namespace, an unspecified type is constrained to it.
                Some(def) => el_uri == def,
                // No default namespace → matches any namespace.
                None => true,
            },
            NsConstraint::Prefixed(prefix) => match env.lookup(prefix) {
                Some(uri) => el_uri == uri,
                // Unknown prefix → matches nothing (invalid selector, treated as non-matching).
                None => false,
            },
        }
    })
}

/// Match one attribute selector against an element. Attribute *names* are matched
/// case-insensitively (HTML); values per the operator and the `i` flag.
pub(crate) fn attr_matches(el: &dom::ElementData, a: &AttrSel) -> bool {
    // Find the attribute case-insensitively by name.
    let actual = el
        .attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&a.name))
        .map(|(_, v)| v.as_str());
    let html_lang = a.name == "lang" && el.namespace.as_deref().unwrap_or(XHTML_NS) == XHTML_NS;
    attr_value_matches(actual, a, html_lang)
}

fn attr_value_matches(actual: Option<&str>, a: &AttrSel, insensitive: bool) -> bool {
    let Some(val) = actual else {
        return false;
    };
    if a.op == AttrOp::Exists {
        return true;
    }
    let (hay, needle) = if a.case_insensitive.unwrap_or(insensitive) {
        (val.to_ascii_lowercase(), a.value.to_ascii_lowercase())
    } else {
        (val.to_string(), a.value.clone())
    };
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => hay == needle,
        AttrOp::Includes => !needle.is_empty() && hay.split_whitespace().any(|w| w == needle),
        AttrOp::DashMatch => hay == needle || hay.starts_with(&format!("{needle}-")),
        AttrOp::Prefix => !needle.is_empty() && hay.starts_with(&needle),
        AttrOp::Suffix => !needle.is_empty() && hay.ends_with(&needle),
        AttrOp::Substring => !needle.is_empty() && hay.contains(&needle),
    }
}

/// The functional :heading() accepts a non-empty comma-separated integer list.
pub fn heading_levels(input: &str) -> Option<Vec<i32>> {
    input.split(',').map(|s| s.trim().parse().ok()).collect()
}

/// Walk DOM parents (including the shadow host), not assigned slots. A reset
/// stops inheritance after contributing its own offset.
fn heading_level(doc: &dom::Document, id: dom::NodeId, el: &dom::ElementData) -> Option<i32> {
    if el.namespace.as_deref().unwrap_or(XHTML_NS) != XHTML_NS {
        return None;
    }
    let local = el.tag.rsplit(':').next()?;
    let [b'h', digit @ b'1'..=b'6'] = local.as_bytes() else {
        return None;
    };
    let mut level = i32::from(digit - b'0');
    let mut ancestor = Some(id);
    while let Some(n) = ancestor {
        let node = doc.get(n);
        if let dom::NodeData::Element(element) = &node.data {
            if element.namespace.as_deref().unwrap_or(XHTML_NS) == XHTML_NS {
                if let Some(value) = element.attrs.get("headingoffset") {
                    let value = value.trim_start_matches([' ', '\t', '\r', '\n', '\x0c']);
                    let digits = value.strip_prefix('+').unwrap_or(value);
                    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
                    if let Ok(offset) = digits[..end].parse::<i32>() {
                        level = level.saturating_add(offset).min(9);
                    }
                }
                if level == 9 || element.attrs.contains_key("headingreset") {
                    break;
                }
            }
        }
        ancestor = node.parent;
    }
    Some(level)
}

fn control_state(doc: &dom::Document, id: dom::NodeId, el: &dom::ElementData, state: &str) -> bool {
    let input = el.tag == "input";
    let kind = el
        .attrs
        .get("type")
        .map_or("text", String::as_str)
        .to_ascii_lowercase();
    let text = el.tag == "textarea"
        || input
            && matches!(
                kind.as_str(),
                "text" | "email" | "tel" | "search" | "url" | "password" | "number"
            );
    let editable = text && !doc.control_disabled(id) && !has_attr(el, "readonly");
    let value = el.current_value().unwrap_or_default();
    match state {
        "read-only" | "read-write" => {
            let writable = editable
                || el
                    .attrs
                    .get("contenteditable")
                    .is_some_and(|v| matches!(v.as_str(), "" | "true" | "plaintext-only"));
            return writable == (state == "read-write");
        }
        "placeholder-shown" => return text && value.is_empty() && has_attr(el, "placeholder"),
        "default" => {
            return (input
                && matches!(kind.as_str(), "checkbox" | "radio")
                && has_attr(el, "checked"))
                || (el.tag == "option" && has_attr(el, "selected"))
        }
        _ => {}
    }
    if !matches!(el.tag.as_str(), "input" | "select" | "textarea")
        || doc.control_disabled(id)
        || has_attr(el, "readonly")
        || input && matches!(kind.as_str(), "hidden" | "button" | "reset")
    {
        return false;
    }
    let number = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
    let min = el.attrs.get("min").and_then(|v| number(v));
    let max = el.attrs.get("max").and_then(|v| number(v));
    let numeric = input && matches!(kind.as_str(), "number" | "range");
    let out = numeric
        && number(value).is_some_and(|n| min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m));
    if matches!(state, "in-range" | "out-of-range") {
        return numeric
            && (min.is_some() || max.is_some() || kind == "range")
            && out == (state == "out-of-range");
    }
    let missing = has_attr(el, "required")
        && if input && matches!(kind.as_str(), "checkbox" | "radio") {
            !doc.input_checked(id)
        } else {
            value.is_empty()
        };
    let mismatch = input
        && !value.is_empty()
        && match kind.as_str() {
            "email" => !value
                .split_once('@')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@')),
            "url" => !value.contains(':'),
            _ => false,
        };
    (missing || out || mismatch) == (state == "invalid")
}

/// Match a pseudo-class against an element node.
fn pseudo_matches(
    doc: &dom::Document,
    id: dom::NodeId,
    el: &dom::ElementData,
    p: &Pseudo,
    cache: Option<&HasCache>,
) -> bool {
    let position = || sibling_position(doc, id, cache);
    match p {
        Pseudo::Root => doc.get(id).parent.is_some_and(|parent| {
            matches!(doc.get(parent).data, dom::NodeData::Document)
                && doc
                    .get(parent)
                    .children
                    .iter()
                    .copied()
                    .find(|&n| el_of(doc, n).is_some())
                    == Some(id)
        }),
        Pseudo::Scope(node) => *node == Some(id),
        Pseudo::Heading(levels) => heading_level(doc, id, el)
            .is_some_and(|level| levels.as_ref().is_none_or(|list| list.contains(&level))),
        Pseudo::FirstChild => position().map(|(i, _)| i == 0).unwrap_or(false),
        Pseudo::LastChild => position().map(|(i, t)| i + 1 == t).unwrap_or(false),
        Pseudo::OnlyChild => position().map(|(_, t)| t == 1).unwrap_or(false),
        Pseudo::NthChild(n) => position()
            .map(|(i, _)| n.matches(i as i32 + 1))
            .unwrap_or(false),
        Pseudo::NthLastChild(n) => position()
            .map(|(i, t)| n.matches((t - i) as i32))
            .unwrap_or(false),
        Pseudo::FirstOfType => type_index(doc, id, &el.tag)
            .map(|(i, _)| i == 0)
            .unwrap_or(false),
        Pseudo::LastOfType => type_index(doc, id, &el.tag)
            .map(|(i, t)| i + 1 == t)
            .unwrap_or(false),
        Pseudo::OnlyOfType => type_index(doc, id, &el.tag)
            .map(|(_, t)| t == 1)
            .unwrap_or(false),
        Pseudo::NthOfType(n) => type_index(doc, id, &el.tag)
            .map(|(i, _)| n.matches(i as i32 + 1))
            .unwrap_or(false),
        Pseudo::NthLastOfType(n) => type_index(doc, id, &el.tag)
            .map(|(i, t)| n.matches((t - i) as i32))
            .unwrap_or(false),
        Pseudo::Empty => is_empty_element(doc, id),
        Pseudo::FilteredNth(n, last, selectors) => {
            let Some(parent) = doc.get(id).parent else {
                return n.matches(1) && selectors.iter().any(|s| match_selector(doc, id, s, cache));
            };
            let mut count = 0;
            let mut index = None;
            for &sibling in &doc.get(parent).children {
                if el_of(doc, sibling).is_some()
                    && selectors
                        .iter()
                        .any(|s| match_selector(doc, sibling, s, cache))
                {
                    count += 1;
                    if sibling == id {
                        index = Some(count);
                    }
                }
            }
            index.is_some_and(|i| n.matches(if *last { count - i + 1 } else { i }))
        }
        Pseudo::Dir(rtl) => {
            let mut node = Some(id);
            while let Some(n) = node {
                if let Some(dir) = el_of(doc, n).and_then(|e| e.attrs.get("dir")) {
                    if dir.eq_ignore_ascii_case("rtl") {
                        return *rtl;
                    }
                    if dir.eq_ignore_ascii_case("ltr") {
                        return !*rtl;
                    }
                }
                node = doc.get(n).parent;
            }
            !*rtl
        }
        Pseudo::ControlState(state) => control_state(doc, id, el, state),
        Pseudo::Checked => {
            (el.tag.eq_ignore_ascii_case("input")
                && el.attrs.get("type").is_some_and(|ty| {
                    ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio")
                })
                && doc.input_checked(id))
                || (el.tag.eq_ignore_ascii_case("option") && doc.option_selected(id))
        }
        Pseudo::Indeterminate => el.tag == "input" && doc.get(id).indeterminate,
        Pseudo::Disabled => is_form_control(&el.tag) && doc.control_disabled(id),
        Pseudo::Enabled => is_form_control(&el.tag) && !doc.control_disabled(id),
        Pseudo::Required => is_form_control(&el.tag) && has_attr(el, "required"),
        Pseudo::Optional => is_form_control(&el.tag) && !has_attr(el, "required"),
        Pseudo::Link => el.tag.eq_ignore_ascii_case("a") && has_attr(el, "href"),
        // Even same-document links must use the unvisited style for layout
        // and script-visible computed values.
        Pseudo::Visited => crate::cascade::PAINT_VISITED.get() == Some(id),
        Pseudo::Hover => {
            let h = interaction_hovered();
            h == Some(id.0)
                || h.map(|hn| is_ancestor(doc, id, dom::NodeId(hn)))
                    .unwrap_or(false)
        }
        // `:active` ≈ `:hover` (no separate pressed-state tracking in the engine).
        Pseudo::Active => {
            let h = interaction_hovered();
            h == Some(id.0)
                || h.map(|hn| is_ancestor(doc, id, dom::NodeId(hn)))
                    .unwrap_or(false)
        }
        Pseudo::Focus => interaction_focused() == Some(id.0),
        Pseudo::FocusVisible => {
            interaction_focused() == Some(id.0)
                && (!POINTER_FOCUS.get() || dom::is_editable_text_field(doc, id))
        }
        Pseudo::Modal => doc.modal_dialogs.contains(&id),
        Pseudo::Fullscreen => doc.fullscreen_element == Some(id),
        Pseudo::PopoverOpen => doc.open_popovers.contains(&id),
        Pseudo::FocusWithin => {
            let f = interaction_focused();
            f == Some(id.0)
                || f.map(|fn_| is_ancestor(doc, id, dom::NodeId(fn_)))
                    .unwrap_or(false)
        }
        Pseudo::Lang(want) => element_lang(doc, id)
            .map(|l| {
                let l = l.to_ascii_lowercase();
                l == *want || l.starts_with(&format!("{want}-"))
            })
            .unwrap_or(false),
        Pseudo::Has(list) => match cache {
            Some(cache) => cache.matches(p, id, || list.iter().any(|s| cache.relative(doc, id, s))),
            None => list.iter().any(|s| relative_matches(doc, id, &s.parts)),
        },
        Pseudo::Not(list) => !list.iter().any(|s| match_selector(doc, id, s, cache)),
        Pseudo::Is(list) | Pseudo::Where(list) => {
            list.iter().any(|s| match_selector(doc, id, s, cache))
        }
        Pseudo::ScrollTarget(order) => doc.scroll_link_states.get(&id) == Some(order),
        Pseudo::Target(node) => node.or(doc.fragment_target()) == Some(id),
        Pseudo::Host(_) | Pseudo::NeverMatch | Pseudo::Unknown => false,
    }
}

pub(crate) fn has_attr(el: &dom::ElementData, name: &str) -> bool {
    el.attrs.keys().any(|k| k.eq_ignore_ascii_case(name))
}

/// The content language of element `id` per HTML: the `lang` (or `xml:lang`) attribute of the
/// nearest inclusive ancestor that has one. Returns `None` if no ancestor sets a language.
pub fn element_lang(doc: &dom::Document, id: dom::NodeId) -> Option<String> {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if let Some(el) = el_of(doc, n) {
            if let Some(value) = el.attrs.get("xml:lang").or_else(|| el.attrs.get("lang")) {
                // An empty lang explicitly stops inheritance.
                return Some(value.trim().to_owned());
            }
        }
        cur = parent_of(doc, n);
    }
    // A language pragma on the document head takes precedence over the
    // transport fallback. A list of multiple languages gives no default.
    let child = |id, tag| {
        doc.get(id)
            .children
            .iter()
            .copied()
            .find(|&n| el_of(doc, n).is_some_and(|e| e.tag == tag))
    };
    if let Some(head) = child(doc.root(), "html").and_then(|html| child(html, "head")) {
        for &n in doc.get(head).children.iter().rev() {
            let Some(el) = el_of(doc, n) else { continue };
            if el.tag == "meta"
                && el
                    .attrs
                    .get("http-equiv")
                    .is_some_and(|v| v.eq_ignore_ascii_case("content-language"))
            {
                if let Some(value) = el
                    .attrs
                    .get("content")
                    .map(|v| v.trim())
                    .filter(|v| !v.is_empty() && !v.contains(','))
                {
                    return Some(value.to_owned());
                }
            }
        }
    }
    doc.content_language.as_deref().map(str::to_owned)
}

pub(crate) fn is_form_control(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "input" | "button" | "select" | "textarea" | "option" | "optgroup" | "fieldset"
    )
}

/// Is `ancestor` an ancestor of `descendant` (strictly above it)?
pub(crate) fn is_ancestor(
    doc: &dom::Document,
    ancestor: dom::NodeId,
    descendant: dom::NodeId,
) -> bool {
    if descendant.0 >= doc.len() {
        return false;
    }
    let mut cur = doc.get(descendant).parent;
    while let Some(p) = cur {
        if p == ancestor {
            return true;
        }
        cur = doc.get(p).parent;
    }
    false
}

/// (index-among-element-siblings, total-element-siblings) for `id`.
pub(crate) fn element_index(doc: &dom::Document, id: dom::NodeId) -> Option<(usize, usize)> {
    sibling_position(doc, id, None)
}

type ElementPositions = std::collections::HashMap<dom::NodeId, usize>;

fn sibling_position(
    doc: &dom::Document,
    id: dom::NodeId,
    cache: Option<&HasCache>,
) -> Option<(usize, usize)> {
    let parent = parent_of(doc, id)?;
    let kids = &doc.get(parent).children;
    // The internal shadow root is stored alongside light children,
    // but is a document fragment, never an element sibling.
    let elements = kids
        .iter()
        .copied()
        .filter(|&c| el_of(doc, c).is_some() && !doc.get(c).is_shadow_root);
    // Wide tables can test :nth-child for every row. Index the parent once
    // per immutable selector pass. Short lists are cheaper to scan directly.
    if let Some(cache) = cache.filter(|_| kids.len() > 16) {
        let mut parents = cache.positions.borrow_mut();
        let positions = parents
            .entry(parent)
            .or_insert_with(|| elements.enumerate().map(|(i, n)| (n, i)).collect());
        return Some((*positions.get(&id)?, positions.len()));
    }
    let mut elements = elements;
    let pos = elements.position(|n| n == id)?;
    Some((pos, pos + 1 + elements.count()))
}

#[test]
fn child_positions_ignore_text_and_follow_each_parent_in_document_order() {
    let mut doc = dom::Document::new();
    let cache = HasCache::default();
    for count in [3, 40, 25] {
        let list = doc.append_element(doc.root(), "ul");
        let mut items = Vec::new();
        for _ in 0..count {
            doc.append_child(list, dom::NodeData::Text(" ".into()));
            items.push(doc.append_element(list, "li"));
        }
        for (index, &id) in items.iter().enumerate().rev() {
            assert_eq!(
                sibling_position(&doc, id, Some(&cache)),
                Some((index, count))
            );
            assert_eq!(element_index(&doc, id), Some((index, count)));
        }
    }
}

/// (index-among-same-type-siblings, total-same-type-siblings) for `id`.
pub(crate) fn type_index(
    doc: &dom::Document,
    id: dom::NodeId,
    tag: &str,
) -> Option<(usize, usize)> {
    let parent = parent_of(doc, id)?;
    let kids = &doc.get(parent).children;
    let same: Vec<dom::NodeId> = kids
        .iter()
        .copied()
        .filter(|&c| {
            el_of(doc, c)
                .map(|e| e.tag.eq_ignore_ascii_case(tag))
                .unwrap_or(false)
        })
        .collect();
    let pos = same.iter().position(|&c| c == id)?;
    Some((pos, same.len()))
}

/// `:empty` — no element children and no nonempty text.
pub(crate) fn is_empty_element(doc: &dom::Document, id: dom::NodeId) -> bool {
    for &c in &doc.get(id).children {
        if c.0 >= doc.len() || doc.get(c).is_shadow_root {
            continue;
        }
        match &doc.get(c).data {
            dom::NodeData::Element(_) => return false,
            dom::NodeData::Text(t) | dom::NodeData::Cdata(t) if !t.is_empty() => return false,
            _ => {}
        }
    }
    true
}

/// The built-in user-agent stylesheet: sane defaults on a white page canvas.
pub(crate) fn user_agent_stylesheet() -> css::Stylesheet {
    // The default root text color is themed by the root's used `color-scheme` (resolved by the
    // cascade pre-pass before this runs): black on a light page, light grey (`#e8e8e8`) on a dark
    // one. Form-control text/background (`input`/`button`/…) is intentionally left light — control
    // & scrollbar theming is out of scope.
    let (tr, tg, tb) = ua_default_text_color();
    let text = format!("#{tr:02x}{tg:02x}{tb:02x}");
    let sheet =
        // Body inherits the root color and font size unless the page supplies its own.
        "html { color: {TEXT}; font-size: medium }
         body { margin: 8px }
         slot { display: contents }
         head, link, meta, script, style, title { display: none }
         address, article, aside, blockquote, center, div, figure, figcaption, footer, form,
         h1, h2, h3, h4, h5, h6, header, hgroup, hr, legend, listing, main, nav, p, plaintext,
         pre, search, section, summary, xmp, table, caption, colgroup, col, thead, tbody, tfoot,
         tr, td, th, dir, dd, dl, dt, menu, ol, ul, li, bdi, output,
         [dir=ltr i], [dir=rtl i], [dir=auto i] { unicode-bidi: isolate }
         [dir=ltr i] { direction: ltr }
         [dir=rtl i] { direction: rtl }
         bdo, bdo[dir] { unicode-bidi: isolate-override }
         pre[dir=auto i], textarea[dir=auto i],
         input[type=search i][dir=auto i], input[type=tel i][dir=auto i],
         input[type=url i][dir=auto i], input[type=email i][dir=auto i] { unicode-bidi: plaintext }
         h1 { font-size: 2em; font-weight: bold; display: block; margin: 0.67em 0 }
         h2 { font-size: 1.5em; font-weight: bold; display: block; margin: 0.83em 0 }
         h3 { font-size: 1.17em; font-weight: bold; display: block; margin: 1em 0 }
         h4 { font-size: 1em; font-weight: bold; display: block; margin: 1.33em 0 }
         h5 { font-size: 0.83em; font-weight: bold; display: block; margin: 1.67em 0 }
         h6 { font-size: 0.67em; font-weight: bold; display: block; margin: 2.33em 0 }
         p { display: block; margin-block: 1em }
         img, canvas, video, iframe, embed, object, audio { overflow: clip; overflow-clip-margin: content-box }
         svg { forced-color-adjust: none }
         div { display: block }
         section { display: block }
         article { display: block }
         header { display: block }
         footer { display: block }
         nav { display: block }
         main { display: block }
         aside { display: block }
         menu, ul { display: block; margin-block: 1em; padding-inline-start: 40px; list-style-type: disc }
         ol { display: block; margin-block: 1em; padding-inline-start: 40px; list-style-type: decimal }
         ul ul, ul ol, ol ul, ol ol, menu ul, menu ol { margin-block: 0 }
         li { display: list-item }
         blockquote { display: block; margin: 1em 40px }
         pre { display: block; margin: 1em 0; white-space: pre }
         nobr { white-space: nowrap }
         textarea { overflow: auto }
         pre, code, kbd, samp, tt, textarea { font-family: monospace }
         noframes { display: none }
         frameset, frame { display: block }
         center { display: block; text-align: -webkit-center }
         table { display: table; border-spacing: 2px; box-sizing: border-box }
         thead, tbody, tfoot, tr { vertical-align: middle }
         thead > tr, tbody > tr, tfoot > tr { vertical-align: inherit }
         tr { display: table-row }
         td, th { display: table-cell; padding: 1px; vertical-align: inherit }
         th { font-weight: bold; text-align: center }
         thead { display: table-header-group }
         tbody { display: table-row-group }
         tfoot { display: table-footer-group }
         colgroup { display: table-column-group }
         col { display: table-column }
         details { display: block }
         summary { display: block }
         figure { display: block; margin: 1em 40px }
         figcaption { display: block }
         fieldset { display: block }
         legend { display: block }
         form { display: block }
         dl { display: block; margin: 1em 0 }
         dl dl, ol dl, ul dl, menu dl, dl ul, dl ol, dl menu, ul menu, ol menu, menu menu { margin-block: 0 }
         dt { display: block }
         dd { display: block; margin-left: 40px }
         address { display: block }
         dialog { display: none; margin: auto; padding: 1em; border: 2px solid #767676; background-color: #ffffff; color: #000000 }
         dialog[open] { display: block }
         :fullscreen { position: fixed !important; inset: 0 !important; margin: 0 !important; box-sizing: border-box !important; width:100vw !important; height:100vh !important }
         :fullscreen::backdrop { background-color:black; position:fixed }
         dialog:modal { position: fixed; left: 0; right: 0; top: 0; bottom: 0 }
         dialog:modal::backdrop { background-color: rgba(0,0,0,0.1) }
         [popover] { position: fixed; padding: 0.25em; border: 2px solid; margin: auto }
         [popover]:not(:popover-open) { display: none }
         [popover]:popover-open { display: block }
         hr { display: block; overflow: hidden; margin: 0.5em 0; height: 1px; background-color: #888888; border-top: 1px solid #888888 }
         caption { display: table-caption }
         details:not([open]) > :not(summary) { display: none }
         details > summary:first-of-type { display: list-item; list-style-type: disclosure-closed }
         details[open] > summary:first-of-type { list-style-type: disclosure-open }
         b { font-weight: bold }
         strong { font-weight: bold }
         i { font-style: italic }
         em { font-style: italic }
         a[href] { text-decoration: underline; color: #0000ee }
         u, ins { text-decoration: underline }
         s, del, strike { text-decoration: line-through }
         abbr[title] { text-decoration: underline }
         mark { background-color: Mark; color: MarkText }
         cite, var, dfn, address { font-style: italic }
         small { font-size: smaller }
         sub, sup { font-size: smaller }
         sub { vertical-align: sub }
         sup { vertical-align: super }
         q::before { content: open-quote }
         q::after { content: close-quote }
         marquee { display: inline-block; overflow: hidden; width: 100% }
         input, textarea, select, button { display: inline-block; border: 1px solid #767676; color: #000000; background-color: #ffffff; padding-block: 1px; padding-inline: 2px }
         input, textarea, select { text-align: start }
         button { box-sizing: border-box }
         button, select { font-size: 13.3333px; font-family: Arial; line-height: normal }
         select[multiple] option, select[size]:not([size='1']):not([size='0']) option { display: block }
         select[multiple], select[size]:not([size='1']):not([size='0']) { font-size: 13.3333px; overflow-x: hidden; overflow-y: auto; padding: 1px 2px }
         input[type=submit i], input[type=reset i], input[type=button i], button { text-align: center }
         input::placeholder, textarea::placeholder { color: #757575 }
         input[type=submit], input[type=reset], input[type=button], button { background-color: #efefef; padding-block: 2px; padding-inline: 8px }
         input[type=file] { background-color: #efefef; padding: 1px 2px }
         input[type=checkbox], input[type=radio], input[type=range], input[type=color], progress, meter { border: 0; padding: 0; background-color: transparent }";
    css::parse(&sheet.replace("{TEXT}", &text))
}
