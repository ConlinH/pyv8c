use crate::runtime::session::Session;
impl Session {
    pub(crate) fn build_event_path(
        &mut self,
        target: u64,
        composed: bool,
    ) -> Option<(Vec<pyv8c_web::runtime::events::PathEntry>, bool)> {
        use pyv8c_web::dom::tree::ShadowMode;
        self.dom.graph.links.clear();
        let Some(&start_id) = self.dom.graph.nodes.get(&target) else {
            return Some((
                vec![pyv8c_web::runtime::events::PathEntry {
                    invocation_target: target,
                    shadow_adjusted_target: target,
                    invocation_target_in_shadow_tree: false,
                    root_of_closed_tree: false,
                    slot_in_closed_tree: false,
                }],
                false,
            ));
        };
        let target_root = self.dom.tree.root(start_id);
        let mut raw: Vec<(Option<pyv8c_web::dom::tree::NodeId>, u64, bool, bool, bool)> =
            Vec::new();
        let mut current = start_id;
        let mut slot_closed = false;
        loop {
            let is_sr = self.dom.tree.is_shadow_root(current);
            let cur_root = self.dom.tree.root(current);
            let in_shadow = self.dom.tree.is_shadow_root(cur_root);
            let handle = self.expose(current)?.handle;
            let root_of_closed =
                is_sr && self.dom.tree.shadow_mode(current) == Some(ShadowMode::Closed);
            // Recompute shadow-adjusted target per WHATWG DOM §4.2.5 retarget(a, b).
            let retargeted = self.dom.tree.retarget_node(start_id, current);
            raw.push((
                Some(retargeted),
                handle,
                in_shadow,
                root_of_closed,
                slot_closed,
            ));
            slot_closed = false;
            if is_sr {
                if !composed && current == target_root {
                    break;
                }
                let Some(host) = self.dom.tree.shadow_host(current) else {
                    break;
                };
                current = host;
                continue;
            }
            if let Some(slot) = self.dom.tree.assigned_slot_internal(current) {
                let sr = self.dom.tree.root(slot);
                slot_closed = self.dom.tree.shadow_mode(sr) == Some(ShadowMode::Closed);
                current = slot;
                continue;
            }
            if let Some(parent) = self.dom.tree.parent(current) {
                current = parent;
                continue;
            }
            // Reached a tree root (Document or detached root).
            if self.dom.tree[current].kind == 9
                && let Some((window, _)) = self
                    .timelines
                    .values()
                    .filter_map(|t| t.window)
                    .find(|&(_, doc)| doc == handle)
            {
                raw.push((Some(retargeted), window, false, false, false));
            }
            break;
        }
        let mut entries = Vec::with_capacity(raw.len());
        let mut last_adjusted = start_id;
        for (adj_opt, inv_handle, in_shadow, root_closed, slot_is_closed) in raw {
            let adj_handle = if let Some(adj_node) = adj_opt {
                last_adjusted = adj_node;
                self.expose(adj_node)?.handle
            } else {
                inv_handle
            };
            entries.push(pyv8c_web::runtime::events::PathEntry {
                invocation_target: inv_handle,
                shadow_adjusted_target: adj_handle,
                invocation_target_in_shadow_tree: in_shadow,
                root_of_closed_tree: root_closed,
                slot_in_closed_tree: slot_is_closed,
            });
        }
        let clear_targets = self
            .dom
            .tree
            .is_shadow_root(self.dom.tree.root(last_adjusted));
        Some((entries, clear_targets))
    }
}
