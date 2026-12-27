//! Keep unparsed nodes outside the live tree. A page script sees the DOM at
//! its own insertion point, including its text but excluding later siblings.
use super::{Document, HTML, LiveNode, MutationKind, NodeId, Tree};
use crate::dom::document::{Node, Snapshot};

pub struct Parser {
    remaining: std::vec::IntoIter<Node>,
    // Snapshot indices never become DOM ids. A script may remove or adopt
    // an open element while the parser is paused; generations guard reuse.
    mounted: Vec<Option<NodeId>>,
}

impl Tree {
    pub fn begin_mount(&mut self, snapshot: Snapshot) -> (NodeId, Parser) {
        let document = self.new_document(Document {
            url: snapshot.url,
            ..Default::default()
        });
        let mut mounted = Vec::with_capacity(snapshot.nodes.len());
        mounted.push(Some(document));
        let mut remaining = snapshot.nodes.into_iter();
        remaining.next(); // The document itself has already been allocated.
        (document, Parser { remaining, mounted })
    }

    /// Advance the validated snapshot up to the next resource boundary. New
    /// parser nodes have no JS wrappers yet, so avoid tracking graph moves
    /// for them. Observed insertions still use normal childList records.
    pub fn parse_step(&mut self, parser: &mut Parser) -> Option<NodeId> {
        let document = parser.mounted[0]?;
        self.invalidate_style(document);
        let mut boundary = None;
        let mut form_roots = vec![];
        while let Some(next) = parser.remaining.as_slice().first() {
            if let Some((_, index)) = boundary
                && next.parent != Some(index)
            {
                break;
            }
            let n = parser.remaining.next()?;
            let index = parser.mounted.len() as u32;
            let Some(parent) = parser.mounted[n.parent.expect("validated parent") as usize]
                .filter(|&p| self.contains_id(p) && self.document(p) == document)
            else {
                parser.mounted.push(None);
                continue;
            };
            let namespace = if n.kind == 1 && n.namespace.is_empty() {
                HTML.into()
            } else {
                n.namespace
            };
            let ce_state = if n.kind == 1
                && namespace == HTML
                && super::create::is_valid_custom_element_name(&n.name)
            {
                super::arena::CustomElementState::Undefined
            } else {
                super::arena::CustomElementState::Uncustomized
            };
            let id = self.arena.allocate(LiveNode {
                document,
                kind: n.kind,
                name: n.name,
                text: n.text,
                attrs: n.attrs,
                ns_attrs: Vec::new(),
                namespace,
                prefix: None,
                parent: Some(parent),
                owner_element: None,
                shadow_root: None,
                shadow_host: None,
                shadow: None,
                manual_slot_nodes: Vec::new(),
                ce_state,
                ce_def: None,
                failed_unknown: false,
                position: self[parent].children.len(),
                children: Vec::with_capacity(n.children.len()),
                form: None,
                inline: Default::default(),
                force_async: false,
                started: false,
            });
            parser.mounted.push(Some(id));
            self[parent].children.push(id);
            if self.ce_collecting && ce_state == super::arena::CustomElementState::Undefined {
                self.ce_events.push(super::CeReaction::Upgrade(id));
            }
            self.structure = self.structure.wrapping_add(1);
            if self.collecting {
                let previous = self[id]
                    .position
                    .checked_sub(1)
                    .map(|pos| self[parent].children[pos]);
                self.record(
                    parent,
                    MutationKind::ChildList {
                        added: vec![id],
                        removed: vec![],
                        previous,
                        next: None,
                    },
                );
            }
            if self[id].namespace == HTML {
                match self[id].name.as_str() {
                    "input" | "option" => form_roots.push(id),
                    "iframe" | "script" | "link" if self.connected(id) => {
                        boundary = Some((id, index))
                    }
                    _ => (),
                }
            }
        }
        self.form_inserted(&form_roots);
        boundary.map(|(id, _)| id)
    }

    /// Initial blank / inert mounts have no page script to interleave.
    pub fn mount(&mut self, snapshot: Snapshot) -> NodeId {
        let (doc, mut parser) = self.begin_mount(snapshot);
        while self.parse_step(&mut parser).is_some() {}
        doc
    }
}
