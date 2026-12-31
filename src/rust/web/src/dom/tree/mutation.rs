//! All tree edits happen after V8 conversion. No JS or observer delivery can
//! intervene between validating a reference and updating both ends of an edge.
use super::{LiveNode, MutationKind, NodeId, Tree};
use crate::{
    primitives::exception::DomException,
    protocol::service::{Argument, ResultValue},
};
use std::collections::HashSet;

#[derive(Clone, Copy)]
enum Place {
    Before(Option<NodeId>),
    Replace(NodeId),
    All,
}

enum Failure {
    Hierarchy(&'static str),
    InvalidChild(NodeId, NodeId),
    NotFound(&'static str),
    Unsupported(&'static str),
}
use Failure::*;

const CYCLE: Failure = Hierarchy("The new child element contains the parent.");
const LEAF: &str = "This node type does not support this method.";

impl Tree {
    pub(super) fn mutate(
        &mut self,
        receiver: NodeId,
        key: &str,
        args: &[Argument],
    ) -> Result<ResultValue, DomException> {
        self.edit(receiver, key, args).map_err(|failure| {
            let interface = match key {
                "appendChild" | "insertBefore" | "removeChild" | "replaceChild" | "cloneNode" => {
                    "Node"
                }
                _ => match self[receiver].kind {
                    9 => "Document",
                    10 => "DocumentType",
                    11 => "DocumentFragment",
                    1 => "Element",
                    _ => "CharacterData",
                },
            };
            let message;
            let (name, reason) = match failure {
                Hierarchy(reason) => ("HierarchyRequestError", reason),
                NotFound(reason) => ("NotFoundError", reason),
                Unsupported(reason) => ("NotSupportedError", reason),
                InvalidChild(child, parent) => {
                    let display = |id: NodeId| {
                        let node = &self[id];
                        if node.kind == 1 && node.namespace == "http://www.w3.org/1999/xhtml" {
                            node.name.to_ascii_uppercase()
                        } else {
                            node.name.clone()
                        }
                    };
                    message = format!(
                        "Nodes of type '{}' may not be inserted inside nodes of type '{}'.",
                        display(child),
                        display(parent)
                    );
                    ("HierarchyRequestError", message.as_str())
                }
            };
            DomException::new(
                format!("Failed to execute '{key}' on '{interface}': {reason}"),
                name.into(),
            )
        })
    }

    fn edit(&mut self, id: NodeId, key: &str, args: &[Argument]) -> Result<ResultValue, Failure> {
        use ResultValue::{Node, Undefined};
        let node = |i| match args.get(i) {
            Some(Argument::Node(n)) => Some(*n),
            _ => None,
        };
        let document = self[id].document;
        match key {
            "appendChild" | "insertBefore" | "replaceChild" => {
                let child = node(0).expect("required node");
                let place = if key == "replaceChild" {
                    Place::Replace(node(1).expect("required old child"))
                } else {
                    Place::Before(node(1))
                };
                // A fragment passed directly to a Node operation must remain
                // intact on failure. Only its children enter the new document.
                self.validate(id, place, &[child])?;
                if self[child].kind == 11 && !self.is_shadow_root(child) {
                    let nodes = self.take_children(child);
                    self.insert(id, place, &nodes);
                } else {
                    self.insert(id, place, &[child]);
                }
                Ok(Node(if let Place::Replace(old) = place {
                    old
                } else {
                    child
                }))
            }
            "removeChild" => {
                let child = node(0).expect("required node");
                if !matches!(self[id].kind, 1 | 9 | 11) {
                    return Err(NotFound(LEAF));
                }
                if self[child].parent != Some(id) {
                    return Err(NotFound(
                        "The node to be removed is not a child of this node.",
                    ));
                }
                self.detach(child);
                Ok(Node(child))
            }
            "remove" => {
                self.detach(id);
                Ok(Undefined)
            }
            "append" | "prepend" | "replaceChildren" => {
                let nodes = self.convert_nodes(document, args);
                let place = match key {
                    "prepend" => Place::Before(self[id].children.first().copied()),
                    "replaceChildren" => Place::All,
                    _ => Place::Before(None),
                };
                self.validate(id, place, &nodes)?;
                self.insert(id, place, &nodes);
                Ok(Undefined)
            }
            "before" | "after" | "replaceWith" => {
                let Some(parent) = self[id].parent else {
                    return Ok(Undefined);
                };
                let siblings = &self[parent].children;
                let i = self[id].position;
                let viable = |n: &NodeId| {
                    !args
                        .iter()
                        .any(|a| matches!(a, Argument::Node(m) if m == n))
                };
                // Conversion can remove this node and any number of siblings.
                let anchor = if key == "before" {
                    siblings[..i].iter().rev().copied().find(viable)
                } else {
                    siblings[i + 1..].iter().copied().find(viable)
                };
                let nodes = self.convert_nodes(document, args);
                let place = match key {
                    "before" => Place::Before(match anchor {
                        Some(prev) => self.following(prev),
                        None => self[parent].children.first().copied(),
                    }),
                    "replaceWith" if self[id].parent == Some(parent) => Place::Replace(id),
                    _ => Place::Before(anchor),
                };
                self.validate(parent, place, &nodes)?;
                self.insert(parent, place, &nodes);
                Ok(Undefined)
            }
            "adoptNode" => {
                let source = node(0).expect("required source");
                if self[source].kind == 9 {
                    return Err(Unsupported(
                        "The node provided is of type '#document', which may not be adopted.",
                    ));
                }
                if self.is_shadow_root(source) {
                    return Err(Hierarchy("ShadowRoot nodes cannot be adopted."));
                }
                self.detach(source);
                self.adopt_into(source, document);
                Ok(Node(source))
            }
            "importNode" | "cloneNode" => {
                let source = node(0).unwrap_or(id);
                if self.is_shadow_root(source) {
                    return Err(Unsupported("ShadowRoot nodes are not clonable."));
                }
                if key == "importNode" && self[source].kind == 9 {
                    return Err(Unsupported(
                        "The node provided is a document, which may not be imported.",
                    ));
                }
                Ok(Node(self.duplicate(
                    source,
                    document,
                    // importNode's boolean is deep, but its dictionary field is selfOnly.
                    matches!(
                        args.last(),
                        Some(Argument::Bool(true) | Argument::BoolField(false))
                    ),
                )))
            }
            _ => unreachable!("unregistered tree mutation"),
        }
    }

    fn following(&self, id: NodeId) -> Option<NodeId> {
        self[self[id].parent?]
            .children
            .get(self[id].position + 1)
            .copied()
    }

    // The variadic ParentNode/ChildNode APIs convert their arguments to a
    // sequence *before* validation. In particular Blink empties fragments and
    // unparents a multi-node list even if the eventual insertion is rejected.
    fn convert_nodes(&mut self, doc: NodeId, args: &[Argument]) -> Vec<NodeId> {
        let mut nodes = Vec::with_capacity(args.len());
        for arg in args {
            match arg {
                Argument::Node(n) if self[*n].kind == 11 && !self.is_shadow_root(*n) => {
                    nodes.extend(self.take_children(*n))
                }
                Argument::Node(n) => nodes.push(*n),
                Argument::Text(text) => {
                    nodes.push(self.allocate(LiveNode::new(doc, 3, "#text", text)))
                }
                _ => unreachable!("expected node or text"),
            }
        }
        if nodes.len() > 1 {
            let mut seen = HashSet::with_capacity(nodes.len());
            for &node in &nodes {
                self.detach(node);
            }
            // A repeated argument occupies its last position.
            nodes.reverse();
            nodes.retain(|n| seen.insert(*n));
            nodes.reverse();
        }
        nodes
    }

    fn validate(&self, parent: NodeId, place: Place, nodes: &[NodeId]) -> Result<(), Failure> {
        let kind = self[parent].kind;
        if !matches!(kind, 1 | 9 | 11) {
            return Err(Hierarchy(LEAF));
        }
        if kind != 9 {
            for &node in nodes {
                if self.is_shadow_root(node) {
                    return Err(InvalidChild(node, parent));
                }
                if node == parent {
                    return Err(CYCLE);
                }
                if !self[node].children.is_empty() || self[node].shadow_root.is_some() {
                    let mut ancestor = Some(parent);
                    while let Some(current) = ancestor {
                        if current == node {
                            return Err(CYCLE);
                        }
                        ancestor = self[current].parent.or(self[current].shadow_host);
                    }
                }
            }
        }
        match place {
            Place::Replace(old) if self[old].parent != Some(parent) => {
                return Err(NotFound(
                    "The node to be replaced is not a child of this node.",
                ));
            }
            Place::Before(Some(next)) if self[next].parent != Some(parent) => {
                return Err(NotFound(
                    "The node before which the new node is to be inserted is not a child of this node.",
                ));
            }
            _ => (),
        }
        if kind == 9 {
            let additions = match nodes {
                [n] if self[*n].kind == 11 && !self.is_shadow_root(*n) => &self[*n].children[..],
                _ => nodes,
            };
            self.validate_document(parent, place, additions)
        } else if let Some(&bad) = nodes
            .iter()
            .find(|&&n| !matches!(self[n].kind, 1 | 3 | 7 | 8 | 11) || self.is_shadow_root(n))
        {
            Err(InvalidChild(bad, parent))
        } else {
            Ok(())
        }
    }

    fn validate_document(
        &self,
        parent: NodeId,
        place: Place,
        additions: &[NodeId],
    ) -> Result<(), Failure> {
        // Track the side of the insertion point, including for a first
        // child at position zero. An insertion earlier in this list is
        // always to the left of the next node.
        let mut doctype_after = None;
        let mut element_before = None;
        let position = match place {
            Place::Before(Some(n)) | Place::Replace(n) => self[n].position,
            _ => self[parent].children.len(),
        };
        for &n in &self[parent].children {
            if matches!(place, Place::Replace(old) if old == n) {
                continue;
            }
            match self[n].kind {
                1 => element_before = Some(self[n].position < position),
                10 => doctype_after = Some(self[n].position >= position),
                _ => (),
            }
        }
        for &n in additions {
            match self[n].kind {
                1 if doctype_after == Some(true) => {
                    return Err(Hierarchy("Can't insert an element before a doctype."));
                }
                1 if element_before.is_some() => {
                    return Err(Hierarchy("Only one element on document allowed."));
                }
                1 => element_before = Some(true),
                10 if element_before == Some(true) => {
                    return Err(Hierarchy("Can't insert a doctype after the root element."));
                }
                10 if doctype_after.is_some() => {
                    return Err(Hierarchy("Only one doctype on document allowed."));
                }
                10 => doctype_after = Some(false),
                7 | 8 => (),
                _ => return Err(InvalidChild(n, parent)),
            }
        }
        Ok(())
    }

    fn detach(&mut self, id: NodeId) {
        if let Some(parent) = self[id].parent {
            self.splice_children(parent, self[id].position, 1, &[]);
        }
    }

    fn take_children(&mut self, parent: NodeId) -> Vec<NodeId> {
        let removed = std::mem::take(&mut self[parent].children);
        if !removed.is_empty() {
            for &n in &removed {
                self[n].parent = None;
                self[n].position = 0;
            }
            self.changed(parent, &removed, &[], None, None);
        }
        removed
    }

    fn insert(&mut self, parent: NodeId, place: Place, nodes: &[NodeId]) {
        let mut reference = match place {
            Place::Before(next) => next,
            Place::Replace(old) => self.following(old),
            Place::All => None,
        };
        // Every multi-node list is already detached. A single node might
        // still be the reference itself, or earlier in the same sibling list.
        if let [node] = nodes {
            if reference == Some(*node) {
                reference = self.following(*node);
            }
            if !(matches!(place, Place::All) && self[*node].parent == Some(parent)) {
                self.detach(*node);
            }
        }
        let document = self[parent].document;
        for &node in nodes {
            self.adopt_into(node, document);
        }
        let (start, count) = match place {
            Place::All => (0, self[parent].children.len()),
            Place::Replace(old) if self[old].parent == Some(parent) => (self[old].position, 1),
            _ => (
                reference.map_or(self[parent].children.len(), |n| self[n].position),
                0,
            ),
        };
        self.splice_children(parent, start, count, nodes);
    }

    pub(super) fn splice_children(
        &mut self,
        parent: NodeId,
        start: usize,
        count: usize,
        nodes: &[NodeId],
    ) {
        if count == 0 && nodes.is_empty() {
            return;
        }
        let removed: Vec<_> = self[parent].children[start..start + count].to_vec();
        self.ranges_and_iterators_pre_remove(parent, start, &removed);
        let children = &mut self[parent].children;
        let previous = start.checked_sub(1).map(|i| children[i]);
        let next = children.get(start + count).copied();
        let removed: Vec<_> = children
            .splice(start..start + count, nodes.iter().copied())
            .collect();
        for &child in &removed {
            self[child].parent = None;
            self[child].position = 0;
        }
        let end = if nodes.len() == count {
            start + count
        } else {
            self[parent].children.len()
        };
        for position in start..end {
            let id = self[parent].children[position];
            let child = &mut self[id];
            child.parent = Some(parent);
            child.position = position;
        }
        if !nodes.is_empty() {
            self.ranges_on_insert(parent, start, nodes.len());
        }
        self.changed(parent, &removed, nodes, previous, next);
    }

    fn adopt_into(&mut self, id: NodeId, document: NodeId) {
        let old_doc = self[id].document;
        if old_doc == document {
            return;
        }
        let nodes: Vec<_> = self.shadow_including_subtree(id).collect();
        for node in nodes {
            self[node].document = document;
        }
        self.adopted(id, old_doc, document);
    }

    fn duplicate(&mut self, id: NodeId, document: NodeId, deep: bool) -> NodeId {
        let root = self.clone_shallow(id, document);
        let owner = self[root].document;
        let mut pending = Vec::new();
        if let Some(sr) = self[id].shadow_root
            && let Some(meta) = self[sr].shadow.clone()
            && meta.clonable
        {
            let mut copy_sr = LiveNode::new(owner, 11, "#document-fragment", "");
            copy_sr.shadow_host = Some(root);
            copy_sr.shadow = Some(Box::new(super::arena::ShadowMeta {
                adopted_sheets: Vec::new(),
                ..*meta
            }));
            let sr_id = self.allocate(copy_sr);
            self[root].shadow_root = Some(sr_id);
            if !self[sr].children.is_empty() {
                pending.push((sr, sr_id));
            }
        }
        if deep {
            // Walk iteratively; document depth does not consume the Rust stack.
            pending.push((id, root));
        }
        while let Some((source, dest)) = pending.pop() {
            for position in 0..self[source].children.len() {
                let child = self[source].children[position];
                let copy = self.clone_shallow(child, owner);
                self[copy].parent = Some(dest);
                self[copy].position = position;
                self[dest].children.push(copy);
                if let Some(child_sr) = self[child].shadow_root
                    && let Some(meta) = self[child_sr].shadow.clone()
                    && meta.clonable
                {
                    let mut copy_sr = LiveNode::new(owner, 11, "#document-fragment", "");
                    copy_sr.shadow_host = Some(copy);
                    copy_sr.shadow = Some(Box::new(super::arena::ShadowMeta {
                        adopted_sheets: Vec::new(),
                        ..*meta
                    }));
                    let sr_id = self.allocate(copy_sr);
                    self[copy].shadow_root = Some(sr_id);
                    if !self[child_sr].children.is_empty() {
                        pending.push((child_sr, sr_id));
                    }
                }
                if !self[child].children.is_empty() {
                    pending.push((child, copy));
                }
            }
        }
        root
    }

    pub(super) fn replace_text(&mut self, id: NodeId, text: &str) {
        self.invalidate_sheet(id);
        match self[id].kind {
            3 | 8 => {
                let old_utf16_len = self[id].text.encode_utf16().count() as u32;
                let new_utf16_len = text.encode_utf16().count() as u32;
                let old_value = std::mem::replace(&mut self[id].text, text.to_owned());
                if self.collecting {
                    self.record(id, MutationKind::CharacterData { old_value });
                }
                self.ranges_on_replace_data(id, 0, old_utf16_len, new_utf16_len);
            }
            1 | 11 => {
                let child = (!text.is_empty())
                    .then(|| self.allocate(LiveNode::new(self[id].document, 3, "#text", text)));
                self.splice_children(id, 0, self[id].children.len(), child.as_slice());
            }
            _ => (),
        }
    }
}
