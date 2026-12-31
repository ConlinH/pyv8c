//! Node identity is local to a bindings session, not a document or a JS wrapper.
//! Adoption changes document membership without renumbering an existing subtree.
use super::{HTML, MutationKind, Tree};
use std::ops::{Index, IndexMut};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId {
    slot: u32,
    generation: u32,
}
impl NodeId {
    const UNASSIGNED: Self = Self {
        slot: u32::MAX,
        generation: 0,
    };
    pub fn key(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.slot)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShadowMode {
    #[default]
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotAssignment {
    #[default]
    Named,
    Manual,
}

#[derive(Clone)]
pub struct ShadowMeta {
    pub mode: ShadowMode,
    pub delegates_focus: bool,
    pub slot_assignment: SlotAssignment,
    pub clonable: bool,
    pub serializable: bool,
    pub adopted_sheets: Vec<super::style::Sheet>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CustomElementState {
    #[default]
    Uncustomized,
    Undefined,
    Custom,
    Failed,
}

#[derive(Clone, Default)]
pub struct FormState {
    pub checked: Option<bool>,
    pub checked_dirty: bool,
    pub selected_dirty: bool,
    pub selected: Option<bool>,
    pub indeterminate: bool,
    pub value: Option<String>,
    pub custom_validity: String,
    pub file_list_gen: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NsAttr {
    pub namespace: String,
    pub prefix: Option<String>,
    pub local: String,
    pub value: String,
}

impl NsAttr {
    pub fn qualified(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.local),
            None => self.local.clone(),
        }
    }
}

#[derive(Clone)]
pub struct LiveNode {
    pub document: NodeId,
    pub kind: u16,
    pub name: String,
    pub namespace: String,
    pub prefix: Option<String>,
    pub text: String,
    pub attrs: Vec<(String, String)>,
    pub ns_attrs: Vec<NsAttr>,
    pub parent: Option<NodeId>,
    pub owner_element: Option<NodeId>,
    pub shadow_root: Option<NodeId>,
    pub shadow_host: Option<NodeId>,
    pub shadow: Option<Box<ShadowMeta>>,
    pub manual_slot_nodes: Vec<NodeId>,
    pub ce_state: CustomElementState,
    pub ce_def: Option<u64>,
    pub failed_unknown: bool,
    pub position: usize,
    pub children: Vec<NodeId>,
    pub form: Option<Box<FormState>>,
    pub(super) inline: super::style::InlineStyle,
    pub(super) force_async: bool,
    pub(super) started: bool,
}

impl LiveNode {
    pub fn new(document: NodeId, kind: u16, name: &str, text: &str) -> Self {
        let ce_state = if kind == 1 && super::create::is_valid_custom_element_name(name) {
            CustomElementState::Undefined
        } else {
            CustomElementState::Uncustomized
        };
        Self {
            document,
            kind,
            name: name.into(),
            text: text.into(),
            namespace: if kind == 1 {
                HTML.into()
            } else {
                String::new()
            },
            parent: None,
            owner_element: None,
            shadow_root: None,
            shadow_host: None,
            shadow: None,
            manual_slot_nodes: vec![],
            ce_state,
            ce_def: None,
            failed_unknown: false,
            position: 0,
            children: vec![],
            attrs: vec![],
            ns_attrs: vec![],
            prefix: None,
            form: None,
            inline: Default::default(),
            force_async: true,
            started: false,
        }
    }
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.as_str())
    }
    pub fn qualified(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.name),
            None => self.name.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Document {
    pub window_names: Option<super::collection::WindowNames>,
    pub style: super::style::State,
    pub adopted_sheets: Vec<super::style::Sheet>,
    pub base_uri: std::cell::RefCell<Option<(u64, String)>>,
    pub base_version: u64,
    pub current_script: Option<NodeId>,
    pub fallback_base: Option<String>,
    pub ready: usize,
    pub url: String,
    pub content_type: String,
    pub is_xml: bool,
    pub inherited_domain: String,
    pub focused_node: Option<NodeId>,
    pub hover_nodes: Vec<NodeId>,
    pub active_nodes: Vec<NodeId>,
}

struct Slot {
    generation: u32,
    node: Option<LiveNode>,
}
#[derive(Default)]
pub(super) struct Arena {
    slots: Vec<Slot>,
    free: Vec<u32>,
}
impl Arena {
    pub(super) fn allocate(&mut self, node: LiveNode) -> NodeId {
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            NodeId {
                slot: index,
                generation: slot.generation,
            }
        } else {
            let id = NodeId {
                slot: self.slots.len().try_into().expect("node storage exhausted"),
                generation: 1,
            };
            self.slots.push(Slot {
                node: Some(node),
                generation: 1,
            });
            id
        }
    }
    fn free(&mut self, id: NodeId) {
        let slot = &mut self.slots[id.slot as usize];
        debug_assert_eq!(id.generation, slot.generation);
        slot.node = None;
        if let Some(next) = slot.generation.checked_add(1) {
            slot.generation = next;
            self.free.push(id.slot);
        }
    }
}

impl Index<NodeId> for Tree {
    type Output = LiveNode;
    fn index(&self, id: NodeId) -> &LiveNode {
        let slot = &self.arena.slots[id.slot as usize];
        assert_eq!(id.generation, slot.generation);
        slot.node.as_ref().expect("released node")
    }
}
impl IndexMut<NodeId> for Tree {
    fn index_mut(&mut self, id: NodeId) -> &mut LiveNode {
        let slot = &mut self.arena.slots[id.slot as usize];
        assert_eq!(id.generation, slot.generation);
        slot.node.as_mut().expect("released node")
    }
}

impl Tree {
    pub fn contains_id(&self, id: NodeId) -> bool {
        self.arena
            .slots
            .get(id.slot as usize)
            .is_some_and(|s| s.generation == id.generation && s.node.is_some())
    }
    pub fn node_token(&self, id: NodeId) -> u64 {
        (u64::from(id.generation) << 32) | u64::from(id.slot)
    }
    pub fn node_from_token(&self, doc: NodeId, token: u64) -> Option<NodeId> {
        let id = NodeId {
            slot: token as u32,
            generation: (token >> 32) as u32,
        };
        if !self.contains_id(id) || self[id].document != doc || !self.connected(id) {
            return None;
        }
        Some(id)
    }
    pub fn is_shadow_including_inclusive_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = self[c].parent.or(self[c].shadow_host);
        }
        false
    }
    pub fn shadow_including_ancestors(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            if self[c].kind == 1 {
                out.push(c);
            }
            cur = self[c].parent.or(self[c].shadow_host);
        }
        out
    }
    pub(super) fn compare_disconnected(&self, a: NodeId, b: NodeId) -> bool {
        a.slot < b.slot || (a.slot == b.slot && a.generation < b.generation)
    }
    pub fn document_url(&self, id: NodeId) -> Option<&str> {
        Some(&self.documents.get(&id)?.url)
    }
    pub fn set_document_url(&mut self, id: NodeId, url: String) -> Option<()> {
        self.documents.get_mut(&id)?.url = url;
        self.invalidate_base_uri(id);
        self.invalidate_style(id);
        Some(())
    }
    pub fn document_inherited_domain(&self, id: NodeId) -> &str {
        self.documents
            .get(&id)
            .map_or("", |d| d.inherited_domain.as_str())
    }
    pub fn set_document_inherited_domain(&mut self, id: NodeId, domain: String) -> Option<()> {
        self.documents.get_mut(&id)?.inherited_domain = domain;
        Some(())
    }
    pub fn set_document_type(
        &mut self,
        id: NodeId,
        content_type: String,
        is_xml: bool,
    ) -> Option<()> {
        let doc = self.documents.get_mut(&id)?;
        doc.content_type = content_type;
        doc.is_xml = is_xml;
        Some(())
    }
    pub fn is_xml_document(&self, id: NodeId) -> bool {
        self.documents
            .get(&self[id].document)
            .is_some_and(|d| d.is_xml)
    }
    pub fn ready(&mut self, document: NodeId, value: usize) -> Option<()> {
        let state = self.documents.get_mut(&document)?;
        if value > 2 || value < state.ready {
            return None;
        }
        state.ready = value;
        Some(())
    }
    pub(super) fn new_document(&mut self, state: Document) -> NodeId {
        let id = self.allocate(LiveNode::new(NodeId::UNASSIGNED, 9, "#document", ""));
        self[id].document = id;
        self.documents.insert(id, state);
        id
    }
    pub(super) fn allocate(&mut self, node: LiveNode) -> NodeId {
        let id = self.arena.allocate(node);
        self.pending.push(id);
        id
    }
    pub(super) fn clone_shallow(&mut self, id: NodeId, document: NodeId) -> NodeId {
        let n = &self[id];
        if n.kind == 9 {
            // A cloned document has no browsing context or cookie access.
            let old = &self.documents[&id];
            return self.new_document(Document {
                url: old.url.clone(),
                content_type: old.content_type.clone(),
                is_xml: old.is_xml,
                ready: 2,
                ..Default::default()
            });
        }
        let ce_state = if n.kind == 1
            && n.namespace == HTML
            && super::create::is_valid_custom_element_name(&n.name)
        {
            CustomElementState::Undefined
        } else {
            CustomElementState::Uncustomized
        };
        self.allocate(LiveNode {
            kind: n.kind,
            document,
            name: n.name.clone(),
            namespace: n.namespace.clone(),
            prefix: n.prefix.clone(),
            attrs: n.attrs.clone(),
            ns_attrs: n.ns_attrs.clone(),
            text: n.text.clone(),
            form: n.form.clone(),
            inline: n.inline.clone(),
            // A clone is not parser-inserted, but inherits already-started.
            force_async: n.attr("async").is_none(),
            started: n.started,
            parent: None,
            owner_element: None,
            shadow_root: None,
            shadow_host: None,
            shadow: None,
            manual_slot_nodes: Vec::new(),
            ce_state,
            ce_def: None,
            failed_unknown: false,
            position: 0,
            children: Vec::new(),
        })
    }
    pub fn document(&self, id: NodeId) -> NodeId {
        self[id].document
    }
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self[id].parent
    }
    pub fn root(&self, mut id: NodeId) -> NodeId {
        while let Some(parent) = self[id].parent {
            id = parent;
        }
        id
    }
    pub fn shadow_including_root(&self, mut id: NodeId) -> NodeId {
        while let Some(next) = self[id].parent.or(self[id].shadow_host) {
            id = next;
        }
        id
    }
    pub fn component_root(&self, mut id: NodeId) -> NodeId {
        while let Some(next) = self[id]
            .parent
            .or(self[id].owner_element)
            .or(self[id].shadow_host)
        {
            id = next;
        }
        id
    }
    pub fn subtree(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut pending = vec![root];
        std::iter::from_fn(move || {
            let id = pending.pop()?;
            pending.extend(self[id].children.iter().rev());
            Some(id)
        })
    }
    pub fn shadow_including_subtree(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut pending = vec![root];
        std::iter::from_fn(move || {
            let id = pending.pop()?;
            pending.extend(self[id].children.iter().rev());
            if let Some(sr) = self[id].shadow_root {
                pending.push(sr);
            }
            Some(id)
        })
    }
    pub fn is_root(&self, id: NodeId) -> bool {
        self.contains_id(id)
            && self[id].parent.is_none()
            && self[id].owner_element.is_none()
            && self[id].shadow_host.is_none()
    }
    pub fn release_root(&mut self, id: NodeId) {
        if !self.is_root(id) {
            return;
        }
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            pending.append(&mut self[id].children);
            if let Some(sr) = self[id].shadow_root.take() {
                pending.push(sr);
            }
            if let Some(attrs) = self.attr_nodes.remove(&id) {
                for attr in attrs {
                    if self.contains_id(attr) && self[attr].owner_element == Some(id) {
                        self.arena.free(attr);
                    }
                }
            }
            self.documents.remove(&id);
            self.selections.remove(&id);
            self.past_form_names.remove(&id);
            self.scroll_offsets.remove(&id);
            if let Some(surface) = self.canvases.remove(&id) {
                self.canvas_bytes -= surface.capacity();
            }
            self.arena.free(id);
        }
    }
    pub fn take_changes(&mut self) -> (Vec<NodeId>, Vec<NodeId>) {
        (
            std::mem::take(&mut self.pending),
            std::mem::take(&mut self.moved),
        )
    }
    pub(super) fn changed(
        &mut self,
        parent: NodeId,
        removed: &[NodeId],
        added: &[NodeId],
        previous: Option<NodeId>,
        next: Option<NodeId>,
    ) {
        let base_changed = removed.iter().chain(added).any(|&root| {
            self.subtree(root)
                .any(|id| self[id].name == "base" && self[id].namespace == HTML)
        });
        if base_changed {
            self.invalidate_base_uri(self[parent].document);
        }
        self.structure = self.structure.wrapping_add(1);
        if !removed.is_empty() {
            self.prune_form_names();
        }
        self.invalidate_sheet(parent);
        self.detach_sheets(parent, removed);
        if !removed.is_empty() {
            self.form_removed(parent);
            let doc_id = self[parent].document;
            let (clear_focus, hover_keep, active_keep) =
                if let Some(doc) = self.documents.get(&doc_id) {
                    let is_removed = |n: NodeId| {
                        removed
                            .iter()
                            .any(|&r| self.is_shadow_including_inclusive_ancestor(r, n))
                    };
                    let cf = doc.focused_node.is_some_and(is_removed);
                    let hk: Vec<_> = doc
                        .hover_nodes
                        .iter()
                        .copied()
                        .filter(|&h| !is_removed(h))
                        .collect();
                    let ak: Vec<_> = doc
                        .active_nodes
                        .iter()
                        .copied()
                        .filter(|&a| !is_removed(a))
                        .collect();
                    (cf, Some(hk), Some(ak))
                } else {
                    (false, None, None)
                };
            let mut blurred_node = None;
            if let Some(doc) = self.documents.get_mut(&doc_id) {
                if clear_focus {
                    blurred_node = doc.focused_node.take();
                }
                if let Some(hk) = hover_keep {
                    doc.hover_nodes = hk;
                }
                if let Some(ak) = active_keep {
                    doc.active_nodes = ak;
                }
            }
            if let Some(node) = blurred_node {
                self.blurred.push((doc_id, node));
            }
        }
        self.moved.extend_from_slice(removed);
        self.moved.extend_from_slice(added);
        self.form_inserted(added);
        self.resource_children_changed(parent, removed, added);
        self.shadow_children_changed(parent, removed, added);
        if !removed.is_empty() && self.was_connected_parent(parent) {
            self.record_ce_disconnected(removed);
        }
        if !added.is_empty() && self.connected(parent) {
            self.record_ce_connected(added);
        }
        if self.collecting {
            self.record(
                parent,
                MutationKind::ChildList {
                    added: added.to_vec(),
                    removed: removed.to_vec(),
                    previous,
                    next,
                },
            );
        }
    }
    pub(super) fn adopted(&mut self, id: NodeId, old_doc: NodeId, new_doc: NodeId) {
        self.clear_layout(old_doc);
        self.clear_layout(new_doc);
        self.moved.push(id);
        self.structure = self.structure.wrapping_add(1);
        self.record_ce_adopted(id, old_doc, new_doc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reused_slot_cannot_be_released_by_an_obsolete_id() {
        let mut tree = Tree::default();
        let new = || LiveNode::new(NodeId::UNASSIGNED, 3, "#text", "x");
        let old = tree.allocate(new());
        tree.release_root(old);
        let live = tree.allocate(new());
        assert_eq!(live.slot, old.slot);
        assert_ne!(live, old);
        tree.release_root(old);
        assert!(!tree.contains_id(old) && tree.contains_id(live));
    }
}
