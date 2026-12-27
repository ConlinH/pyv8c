//! Selectors borrow the live tree for one call. Neither selector caches nor node
//! pointers are retained across a mutation or a return to JavaScript.
mod state;
mod syntax;

use super::{HTML, NodeId, Tree};
use crate::primitives::exception::DomException;
use selectors::{
    Element, OpaqueElement, SelectorList,
    attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint},
    bloom::BloomFilter,
    matching::{
        ElementSelectorFlags, MatchingContext, MatchingForInvalidation, MatchingMode,
        NeedsSelectorFlags, QuirksMode, SelectorCaches, matches_selector, matches_selector_list,
    },
};
use std::fmt;
use syntax::{Attr, Name, Pseudo, State, Syntax};

#[derive(Default)]
pub(super) struct Matcher(SelectorCaches);

impl Matcher {
    fn context(&mut self) -> MatchingContext<'_, Syntax> {
        MatchingContext::new(
            MatchingMode::Normal,
            None,
            &mut self.0,
            QuirksMode::NoQuirks,
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        )
    }
}

pub(super) struct StyleSelector(SelectorList<Syntax>);

impl StyleSelector {
    pub(super) fn parse(source: &str) -> Option<Self> {
        syntax::stylesheet(source).map(Self)
    }

    pub(super) fn specificity_scoped(
        &self,
        tree: &Tree,
        id: NodeId,
        cache: &mut Matcher,
        current_host: Option<NodeId>,
        featureless: bool,
        slotted_only: bool,
    ) -> Option<u32> {
        let element = ElementRef { tree, id };
        let mut context = cache.context();
        context.current_host = current_host.map(|h| ElementRef { tree, id: h }.opaque());
        context.featureless = featureless;
        self.0
            .slice()
            .iter()
            .filter(|s| {
                if slotted_only {
                    s.is_slotted()
                } else {
                    !s.is_slotted()
                }
            })
            .filter(|s| matches_selector(s, 0, None, &element, &mut context))
            .map(|s| s.specificity())
            .max()
    }
}

pub(super) fn query(
    tree: &Tree,
    root: NodeId,
    key: &str,
    source: &str,
) -> Result<Vec<NodeId>, DomException> {
    let owner = match tree[root].kind {
        9 => "Document",
        11 => "DocumentFragment",
        _ => "Element",
    };
    let list = syntax::parse(source, owner, key)?;
    let mut cache = Matcher::default();
    let mut context = cache.context();
    // None matches the document element. A fragment has no element scope.
    // In closest(), keep this same anchor even as we move to an ancestor.
    let anchor = ElementRef { tree, id: root };
    if tree[root].kind == 1 {
        context.scope_element = Some(anchor.opaque());
    }
    let mut matches = |node: &ElementRef<'_>| matches_selector_list(&list, node, &mut context);
    if matches!(key, "matches" | "closest") {
        let mut ancestors = std::iter::successors(Some(anchor), Element::parent_element)
            .take(if key == "closest" { usize::MAX } else { 1 });
        return Ok(ancestors
            .find(&mut matches)
            .map(|e| e.id)
            .into_iter()
            .collect());
    }
    let mut results = Vec::new();
    for id in tree.subtree(root).skip(1) {
        if tree[id].kind == 1 && matches(&ElementRef { tree, id }) {
            results.push(id);
            if key == "querySelector" {
                break;
            }
        }
    }
    Ok(results)
}

#[derive(Copy, Clone)]
struct ElementRef<'a> {
    tree: &'a Tree,
    id: NodeId,
}

impl fmt::Debug for ElementRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.id.fmt(f)
    }
}

impl ElementRef<'_> {
    fn element(&self, id: NodeId) -> Option<Self> {
        (self.tree[id].kind == 1).then_some(Self { id, ..*self })
    }
}

impl Element for ElementRef<'_> {
    type Impl = Syntax;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(&self.tree[self.id])
    }

    fn parent_element(&self) -> Option<Self> {
        self.element(self.tree[self.id].parent?)
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        let node = &self.tree[self.id];
        self.tree[node.parent?].children[..node.position]
            .iter()
            .rev()
            .find_map(|&id| self.element(id))
    }

    fn next_sibling_element(&self) -> Option<Self> {
        let node = &self.tree[self.id];
        self.tree[node.parent?].children[node.position + 1..]
            .iter()
            .find_map(|&id| self.element(id))
    }

    fn first_element_child(&self) -> Option<Self> {
        self.tree[self.id]
            .children
            .iter()
            .find_map(|&id| self.element(id))
    }

    fn is_html_element_in_html_document(&self) -> bool {
        self.tree[self.id].namespace == HTML
    }

    fn has_local_name(&self, name: &Name) -> bool {
        self.tree[self.id].name == name.as_ref()
    }

    fn has_namespace(&self, ns: &Name) -> bool {
        self.tree[self.id].namespace == ns.as_ref()
    }

    fn is_same_type(&self, other: &Self) -> bool {
        let a = &self.tree[self.id];
        let b = &other.tree[other.id];
        a.name == b.name && a.namespace == b.namespace
    }

    fn attr_matches(
        &self,
        namespace: &NamespaceConstraint<&Name>,
        name: &Name,
        op: &AttrSelectorOperation<&Attr>,
    ) -> bool {
        if matches!(namespace, NamespaceConstraint::Specific(ns) if !ns.as_ref().is_empty()) {
            return false;
        }
        self.tree[self.id]
            .attrs
            .iter()
            .any(|(key, value)| key == name.as_ref() && op.eval_str(value))
    }

    fn has_id(&self, name: &Name, case: CaseSensitivity) -> bool {
        self.tree[self.id]
            .attr("id")
            .is_some_and(|v| case.eq(v.as_bytes(), name.as_ref().as_bytes()))
    }

    fn has_class(&self, name: &Name, case: CaseSensitivity) -> bool {
        self.tree[self.id].attr("class").is_some_and(|v| {
            v.split_ascii_whitespace()
                .any(|class| case.eq(class.as_bytes(), name.as_ref().as_bytes()))
        })
    }

    fn is_empty(&self) -> bool {
        self.tree[self.id].children.iter().all(|&id| {
            let child = &self.tree[id];
            child.kind != 1 && (child.kind != 3 || child.text.is_empty())
        })
    }

    fn is_root(&self) -> bool {
        self.tree[self.id]
            .parent
            .is_some_and(|id| self.tree[id].kind == 9)
    }

    fn is_link(&self) -> bool {
        let node = &self.tree[self.id];
        (node.name == "a" || (node.name == "area" && node.namespace == HTML))
            && node.attr("href").is_some()
    }

    fn match_non_ts_pseudo_class(&self, pc: &State, _: &mut MatchingContext<Syntax>) -> bool {
        self.matches_state(pc)
    }

    // DOM queries only return actual elements. No pseudo-element or shadow
    // host is synthesized at a document/fragment boundary.
    fn match_pseudo_element(&self, _: &Pseudo, _: &mut MatchingContext<Syntax>) -> bool {
        false
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        self.tree[self.id]
            .parent
            .is_some_and(|p| self.tree.is_shadow_root(p))
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        let root = self.tree.root(self.id);
        let host = self.tree.shadow_host(root)?;
        self.element(host)
    }
    fn assigned_slot(&self) -> Option<Self> {
        self.element(self.tree.assigned_slot_internal(self.id)?)
    }
    fn imported_part(&self, _: &Name) -> Option<Name> {
        None
    }
    fn is_part(&self, _: &Name) -> bool {
        false
    }
    fn has_custom_state(&self, _: &Name) -> bool {
        false
    }
    fn is_html_slot_element(&self) -> bool {
        let node = &self.tree[self.id];
        node.namespace == HTML && node.name == "slot"
    }
    fn apply_selector_flags(&self, _: ElementSelectorFlags) {}
    fn add_element_unique_hashes(&self, _: &mut BloomFilter) -> bool {
        false
    }
}
