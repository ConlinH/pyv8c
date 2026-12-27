//! Shadow DOM trees, slot assignment, and signal-slot change tracking.
//! All state stays on `Tree` nodes; wrappers only hold weak handle IDs.
use super::{
    HTML, LiveNode, NodeId, Tree,
    arena::{ShadowMeta, ShadowMode, SlotAssignment},
    create::is_valid_custom_element_name,
    html,
};
use crate::{
    primitives::exception::DomException,
    protocol::service::{Argument, ResultValue},
};

fn valid_shadow_host(tag: &str) -> bool {
    is_valid_custom_element_name(tag)
        || matches!(
            tag,
            "article"
                | "aside"
                | "blockquote"
                | "body"
                | "div"
                | "footer"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "main"
                | "nav"
                | "p"
                | "section"
                | "span"
        )
}

impl Tree {
    pub fn retarget_node(&self, mut a: NodeId, b: NodeId) -> NodeId {
        loop {
            let a_root = self.root(a);
            if !self.is_shadow_root(a_root) {
                return a;
            }
            if self.is_shadow_including_inclusive_ancestor(a_root, b) {
                return a;
            }
            let Some(host) = self.shadow_host(a_root) else {
                return a;
            };
            a = host;
        }
    }

    pub fn is_shadow_root(&self, id: NodeId) -> bool {
        self.contains_id(id) && self[id].kind == 11 && self[id].shadow_host.is_some()
    }

    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self[host].shadow_root.filter(|&sr| self.contains_id(sr))
    }

    pub fn shadow_host(&self, sr: NodeId) -> Option<NodeId> {
        self[sr].shadow_host.filter(|&h| self.contains_id(h))
    }

    pub fn shadow_mode(&self, sr: NodeId) -> Option<ShadowMode> {
        self[sr].shadow.as_ref().map(|m| m.mode)
    }

    pub fn slot_assignment_mode(&self, sr: NodeId) -> Option<SlotAssignment> {
        self[sr].shadow.as_ref().map(|m| m.slot_assignment)
    }

    pub fn is_slot(&self, id: NodeId) -> bool {
        let n = &self[id];
        n.kind == 1 && n.namespace == HTML && n.name == "slot"
    }

    pub fn is_slottable(&self, id: NodeId) -> bool {
        matches!(self[id].kind, 1 | 3)
    }

    fn slot_name(&self, slot: NodeId) -> &str {
        self[slot].attr("name").unwrap_or("")
    }

    fn slottable_name(&self, node: NodeId) -> &str {
        if self[node].kind == 1 {
            self[node].attr("slot").unwrap_or("")
        } else {
            ""
        }
    }

    pub fn attach_shadow(
        &mut self,
        host: NodeId,
        mode: ShadowMode,
        delegates_focus: bool,
        slot_assignment: SlotAssignment,
        clonable: bool,
        serializable: bool,
    ) -> Result<NodeId, DomException> {
        let (kind, ns, tag, already_has) = {
            let n = &self[host];
            (
                n.kind,
                n.namespace.clone(),
                n.name.clone(),
                n.shadow_root.is_some(),
            )
        };
        if kind != 1 || ns != HTML || !valid_shadow_host(&tag) {
            return Err(DomException::new(
                "Failed to execute 'attachShadow' on 'Element': This element does not support attachShadow.".into(),
                "NotSupportedError".into(),
            ));
        }
        if already_has {
            return Err(DomException::new(
                "Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.".into(),
                "NotSupportedError".into(),
            ));
        }
        let doc = self[host].document;
        let mut sr_node = LiveNode::new(doc, 11, "#document-fragment", "");
        sr_node.shadow_host = Some(host);
        sr_node.shadow = Some(Box::new(ShadowMeta {
            mode,
            delegates_focus,
            slot_assignment,
            clonable,
            serializable,
            adopted_sheets: Vec::new(),
        }));
        let sr = self.allocate(sr_node);
        self[host].shadow_root = Some(sr);
        self.moved.push(sr);
        self.structure = self.structure.wrapping_add(1);
        self.invalidate_style(host);
        self.refresh_slot_snapshots(sr);
        Ok(sr)
    }

    pub fn assigned_slot_internal(&self, node: NodeId) -> Option<NodeId> {
        if !self.is_slottable(node) {
            return None;
        }
        let parent = self[node].parent?;
        let sr = self.shadow_root(parent)?;
        let mode = self.slot_assignment_mode(sr)?;
        match mode {
            SlotAssignment::Manual => self
                .subtree(sr)
                .skip(1)
                .find(|&id| self.is_slot(id) && self[id].manual_slot_nodes.contains(&node)),
            SlotAssignment::Named => {
                let wanted = self.slottable_name(node);
                self.subtree(sr)
                    .skip(1)
                    .find(|&id| self.is_slot(id) && self.slot_name(id) == wanted)
            }
        }
    }

    pub fn assigned_slot_for_binding(&self, node: NodeId) -> Option<NodeId> {
        let slot = self.assigned_slot_internal(node)?;
        let sr = self.root(slot);
        (self.shadow_mode(sr) == Some(ShadowMode::Open)).then_some(slot)
    }

    pub fn slot_assigned_nodes(&self, slot: NodeId, flatten: bool) -> Vec<NodeId> {
        if !self.is_slot(slot) {
            return Vec::new();
        }
        let root = self.root(slot);
        if !self.is_shadow_root(root) {
            return Vec::new();
        }
        let Some(host) = self.shadow_host(root) else {
            return Vec::new();
        };
        let Some(mode) = self.slot_assignment_mode(root) else {
            return Vec::new();
        };
        let direct: Vec<NodeId> = match mode {
            SlotAssignment::Manual => self[slot]
                .manual_slot_nodes
                .iter()
                .copied()
                .filter(|&n| self.contains_id(n) && self[n].parent == Some(host))
                .collect(),
            SlotAssignment::Named => self[host]
                .children
                .iter()
                .copied()
                .filter(|&c| self.is_slottable(c) && self.assigned_slot_internal(c) == Some(slot))
                .collect(),
        };
        if !flatten {
            return direct;
        }
        let mut out = Vec::new();
        self.flatten_slot(slot, direct, 0, &mut out);
        out
    }

    fn flatten_slot(&self, slot: NodeId, direct: Vec<NodeId>, depth: u32, out: &mut Vec<NodeId>) {
        if depth > 32 {
            return;
        }
        let candidates = if direct.is_empty() {
            self[slot].children.clone()
        } else {
            direct
        };
        for node in candidates {
            if self.is_slot(node) && self.is_shadow_root(self.root(node)) {
                let nested = self.slot_assigned_nodes(node, false);
                self.flatten_slot(node, nested, depth + 1, out);
            } else {
                out.push(node);
            }
        }
    }

    pub fn slot_assigned_elements(&self, slot: NodeId, flatten: bool) -> Vec<NodeId> {
        self.slot_assigned_nodes(slot, flatten)
            .into_iter()
            .filter(|&n| self[n].kind == 1)
            .collect()
    }

    pub fn slot_assign(&mut self, slot: NodeId, nodes: &[NodeId]) -> Result<(), DomException> {
        if !self.is_slot(slot) {
            return Err(DomException::new(
                "Receiver is not a slot element.".into(),
                "InvalidStateError".into(),
            ));
        }
        let root = self.root(slot);
        let mut unique = Vec::with_capacity(nodes.len());
        for &node in nodes {
            if !self.is_slottable(node) {
                continue;
            }
            if !unique.contains(&node) {
                unique.push(node);
            }
        }
        let old_manual = self[slot].manual_slot_nodes.clone();
        let old_self = self.slot_assigned_nodes(slot, false);
        // Remove assigned nodes from any other slot's manual list in the same root.
        let sibling_slots: Vec<NodeId> = self
            .subtree(root)
            .skip(1)
            .filter(|&id| self.is_slot(id) && id != slot)
            .collect();
        let mut affected = Vec::new();
        for other in sibling_slots {
            let other_old_manual = self[other].manual_slot_nodes.clone();
            let before = self.slot_assigned_nodes(other, false);
            self[other]
                .manual_slot_nodes
                .retain(|n| !unique.contains(n));
            let after = self.slot_assigned_nodes(other, false);
            if before != after || other_old_manual != self[other].manual_slot_nodes {
                affected.push(other);
            }
        }
        self[slot].manual_slot_nodes = unique;
        let new_self = self.slot_assigned_nodes(slot, false);
        if old_self != new_self || old_manual != self[slot].manual_slot_nodes {
            affected.push(slot);
        }
        if !affected.is_empty() {
            for s in affected {
                self.push_signal_slot(s);
            }
            self.invalidate_style(slot);
        }
        Ok(())
    }

    pub(super) fn push_signal_slot(&mut self, slot: NodeId) {
        if self.is_shadow_root(self.root(slot)) && !self.signal_slots.contains(&slot) {
            self.signal_slots.push(slot);
        }
    }

    pub fn take_signal_slots(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.signal_slots)
    }

    pub(super) fn refresh_slot_snapshots(&mut self, sr: NodeId) {
        if !self.is_shadow_root(sr) {
            return;
        }
        let slots: Vec<NodeId> = self
            .subtree(sr)
            .skip(1)
            .filter(|&id| self.is_slot(id))
            .collect();
        for slot in slots {
            let now = self.slot_assigned_nodes(slot, false);
            let prev = self.slot_snapshots.insert(slot, now.clone());
            match prev {
                Some(prev) if prev != now => self.push_signal_slot(slot),
                None if !now.is_empty() => self.push_signal_slot(slot),
                _ => {}
            }
        }
    }

    pub(super) fn shadow_children_changed(
        &mut self,
        parent: NodeId,
        removed: &[NodeId],
        added: &[NodeId],
    ) {
        // If parent hosts a shadow root, child list changes affect slot assignment.
        if let Some(sr) = self.shadow_root(parent) {
            self.refresh_slot_snapshots(sr);
            self.invalidate_style(parent);
        }
        // If parent is inside a shadow root and a <slot> was added/removed, refresh it.
        let root = self.root(parent);
        if self.is_shadow_root(root) {
            let touches_slot = removed
                .iter()
                .chain(added)
                .any(|&r| self.subtree(r).any(|id| self.is_slot(id)));
            if touches_slot {
                self.refresh_slot_snapshots(root);
            }
        }
        // Clean snapshots for removed slots.
        for &r in removed {
            let slots: Vec<NodeId> = self
                .subtree(r)
                .filter(|&id| self.slot_snapshots.contains_key(&id))
                .collect();
            for s in slots {
                self.slot_snapshots.remove(&s);
            }
        }
    }

    pub(super) fn shadow_attr_changed(&mut self, id: NodeId, name: &str) {
        if name == "slot"
            && let Some(parent) = self[id].parent
            && let Some(sr) = self.shadow_root(parent)
        {
            self.refresh_slot_snapshots(sr);
        }
        if name == "name" && self.is_slot(id) {
            let root = self.root(id);
            if self.is_shadow_root(root) {
                self.refresh_slot_snapshots(root);
            }
        }
    }

    pub(super) fn shadow_property(
        &mut self,
        id: NodeId,
        key: &str,
        write: bool,
        args: &[Argument],
    ) -> Option<ResultValue> {
        use ResultValue::*;
        let text = |i: usize| args.get(i)?.text();
        if self.is_shadow_root(id) {
            let meta = self[id].shadow.as_ref()?;
            return Some(match key {
                "host" => self.shadow_host(id).map_or(Null, Node),
                "mode" => Text(
                    match meta.mode {
                        ShadowMode::Open => "open",
                        ShadowMode::Closed => "closed",
                    }
                    .into(),
                ),
                "delegatesFocus" => Bool(meta.delegates_focus),
                "slotAssignment" => Text(
                    match meta.slot_assignment {
                        SlotAssignment::Named => "named",
                        SlotAssignment::Manual => "manual",
                    }
                    .into(),
                ),
                "clonable" => Bool(meta.clonable),
                "serializable" => Bool(meta.serializable),
                "activeElement" => self.active_element(id).map_or(Null, Node),
                "innerHTML" if !write => Text(html::serialize_inner_html(self, id)),
                "innerHTML" if write => {
                    let doc = self[id].document;
                    let host = self.shadow_host(id);
                    let source = text(0)?;
                    let nodes = html::parse_html_fragment(self, doc, host, source);
                    self.splice_children(id, 0, self[id].children.len(), &nodes);
                    self.refresh_slot_snapshots(id);
                    Undefined
                }
                _ => return None,
            });
        }
        match key {
            "shadowRoot" if self[id].kind == 1 => {
                let open = self[id]
                    .shadow_root
                    .filter(|&sr| self.shadow_mode(sr) == Some(ShadowMode::Open));
                Some(open.map_or(Null, Node))
            }
            "slot" if self[id].kind == 1 && !write => {
                Some(Text(self[id].attr("slot").unwrap_or_default().into()))
            }
            "slot" if self[id].kind == 1 && write => {
                self.set_attr(id, "slot", Some(text(0)?));
                Some(Undefined)
            }
            "assignedSlot" if matches!(self[id].kind, 1 | 3) => {
                Some(self.assigned_slot_for_binding(id).map_or(Null, Node))
            }
            "name" if self.is_slot(id) && !write => {
                Some(Text(self[id].attr("name").unwrap_or_default().into()))
            }
            "name" if self.is_slot(id) && write => {
                self.set_attr(id, "name", Some(text(0)?));
                Some(Undefined)
            }
            _ => None,
        }
    }
}
