//! Mutation facts within a single DOM operation. Observer options, delivery
//! and the lifetime of exposed nodes are handled outside the tree.
use super::{NodeId, Tree};

#[derive(Clone, Debug)]
pub struct Mutation {
    pub target: NodeId,
    /// Parent first. Reading this from the final tree would lose the path
    /// when a variadic edit detaches both the target and its ancestor.
    pub ancestors: Vec<NodeId>,
    pub kind: MutationKind,
}

#[derive(Clone, Debug)]
pub enum MutationKind {
    ChildList {
        added: Vec<NodeId>,
        removed: Vec<NodeId>,
        previous: Option<NodeId>,
        next: Option<NodeId>,
    },
    Attributes {
        name: String,
        old_value: Option<String>,
    },
    CharacterData {
        old_value: String,
    },
}

impl Tree {
    pub fn set_collecting(&mut self, enabled: bool) {
        self.collecting = enabled;
        if !enabled {
            self.mutations.clear();
        }
    }

    /// Drain before processing detached roots in take_changes(). Only nodes
    /// referenced by matching records need to be retained after the call.
    pub fn take_mutations(&mut self) -> Vec<Mutation> {
        std::mem::take(&mut self.mutations)
    }

    pub(super) fn record(&mut self, target: NodeId, kind: MutationKind) {
        let ancestors = std::iter::successors(self.parent(target), |&id| self.parent(id)).collect();
        self.mutations.push(Mutation {
            target,
            ancestors,
            kind,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::service::Argument;

    #[test]
    fn variadic_move_captures_the_original_ancestors() {
        let mut tree = Tree::default();
        let src = tree.create_html_document(None);
        let dst = tree.create_html_document(None);
        let body = tree.section(src, false).unwrap();
        let destination = tree.section(dst, false).unwrap();
        let html = tree.parent(body).unwrap();
        tree.replace_text(body, "a");
        let text = tree[body].children[0];
        assert!(tree.take_mutations().is_empty());

        // One operation removes a text child, then its parent, then inserts
        // both into a different document in one splice.
        tree.set_collecting(true);
        tree.mutate(
            destination,
            "append",
            &[Argument::Node(text), Argument::Node(body)],
        )
        .unwrap();
        let records = tree.take_mutations();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].target, body);
        assert_eq!(records[0].ancestors, [html, src]);
        assert_eq!(records[1].target, html);
        assert_eq!(records[2].target, destination);
        assert!(matches!(
            &records[2].kind, MutationKind::ChildList {added, removed, ..}
            if added == &[text, body] && removed.is_empty()
        ));
    }
}
