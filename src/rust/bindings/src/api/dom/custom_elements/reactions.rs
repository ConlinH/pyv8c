//! Queue, deliver and complete custom element reactions on the owner.
use super::*;
impl Session {
    pub(crate) fn drain_tree_ce_events(&mut self) {
        let events = self.dom.tree.take_ce_events();
        if events.is_empty() || !self.custom_elements.has_any() {
            return;
        }
        // The definition stays with an upgraded element even after document adoption.
        // Use one FIFO, retaining the callback Realm on each entry.
        let state = &mut self.custom_elements;
        for ev in events {
            let (node, index) = match &ev {
                CeReaction::Upgrade(node) => {
                    if let Some(realm) = self.dom.loading.owner(self.dom.tree.document(*node))
                        && let Some(registry) = state.lookup_default(realm)
                        && let Some(entry_id) =
                            state.lookup_by_name(registry, &self.dom.tree[*node].name)
                    {
                        state.reactions.push_back((
                            realm,
                            Reaction::Upgrade {
                                registry,
                                entry_id,
                                node: *node,
                            },
                        ));
                    }
                    continue;
                }
                CeReaction::Connected(node) => (*node, 0),
                CeReaction::Disconnected(node) => (*node, 1),
                CeReaction::Adopted { node, .. } => (*node, 3),
                CeReaction::AttributeChanged { node, .. } => (*node, 4),
            };
            let Some(entry_id) = self.dom.tree[node].ce_def else {
                continue;
            };
            let Some((&registry, realm, def)) = state
                .registries
                .iter()
                .find_map(|(id, reg)| reg.by_entry.get(&entry_id).map(|d| (id, reg.realm, d)))
            else {
                continue;
            };
            if def.cb_mask & (1 << index) == 0 {
                continue;
            }
            let mut old_doc = None;
            let mut new_doc = None;
            let mut attr_name = String::new();
            let mut old_val = None;
            let mut new_val = None;
            match ev {
                CeReaction::Adopted {
                    old_doc: old,
                    new_doc: new,
                    ..
                } => {
                    old_doc = Some(old);
                    new_doc = Some(new);
                }
                CeReaction::AttributeChanged {
                    name,
                    old_value,
                    new_value,
                    ..
                } => {
                    if !def.observed_attrs.contains(&name) {
                        continue;
                    }
                    attr_name = name;
                    old_val = old_value;
                    new_val = new_value;
                }
                _ => {}
            }
            state.reactions.push_back((
                realm,
                Reaction::Callback {
                    registry,
                    entry_id,
                    node,
                    callback_index: index,
                    old_doc,
                    new_doc,
                    attr_name,
                    old_val,
                    new_val,
                },
            ));
        }
    }

    pub(crate) fn queue_upgrade_subtree(&mut self, reg_handle: u64, root: NodeId) {
        let Some(reg) = self.custom_elements.registries.get(&reg_handle) else {
            return;
        };
        let realm = reg.realm;
        let candidates: Vec<(NodeId, u64)> = self
            .dom
            .tree
            .shadow_including_subtree(root)
            .filter_map(|id| {
                let n = &self.dom.tree[id];
                if n.kind == 1
                    && n.namespace == "http://www.w3.org/1999/xhtml"
                    && n.ce_state == CustomElementState::Undefined
                {
                    reg.by_name.get(&n.name).map(|&entry| (id, entry))
                } else {
                    None
                }
            })
            .collect();
        let queue = &mut self.custom_elements.reactions;
        for (node, entry_id) in candidates {
            queue.push_back((
                realm,
                Reaction::Upgrade {
                    registry: reg_handle,
                    entry_id,
                    node,
                },
            ));
        }
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_begin_reactions(session: &mut Session) -> bool {
    let state = &mut session.custom_elements;
    if state.reactions.is_empty() {
        return false;
    }
    state.batches.push(std::mem::take(&mut state.reactions));
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_end_reactions(session: &mut Session) {
    if let Some(mut batch) = session.custom_elements.batches.pop() {
        for (_, reaction) in batch.drain(..) {
            if let Reaction::DispatchEvent { event, .. } = reaction {
                session.objects.take_value(&event);
            }
        }
        if session.custom_elements.reactions.is_empty() {
            session.custom_elements.reactions = batch;
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_drain_reaction(
    session: *mut Session,
    step_out: *mut ReactionStep,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    while let Some((realm, reaction)) = session
        .custom_elements
        .batches
        .last_mut()
        .and_then(VecDeque::pop_front)
    {
        session.dom.clear_links();
        let mut step = ReactionStep {
            realm,
            ..Default::default()
        };
        match reaction {
            Reaction::ResolvePromise {
                registry,
                entry_id,
                ticket,
            } => {
                step.kind = ReactionKind::ResolvePromise;
                step.registry = registry;
                step.entry_id = entry_id;
                step.ticket = ticket;
            }
            Reaction::DispatchEvent { node, event, brand } => {
                if !session.dom.tree.contains_id(node) {
                    session.objects.take_value(&event);
                    continue;
                }
                let Some(handle) = session.expose_node_handle(node) else {
                    session.objects.take_value(&event);
                    continue;
                };
                step.kind = ReactionKind::DispatchEvent;
                step.target = handle;
                step.fallback_brand = brand;
                step.args[0] = event;
            }
            Reaction::Upgrade {
                registry,
                entry_id,
                node,
            } => {
                if !session.dom.tree.contains_id(node)
                    || session.dom.tree[node].ce_state != CustomElementState::Undefined
                {
                    continue;
                }
                let Some(handle) = session.expose_node_handle(node) else {
                    continue;
                };
                session
                    .dom
                    .tree
                    .set_ce_state(node, CustomElementState::Failed, None);
                step.kind = ReactionKind::Upgrade;
                step.registry = registry;
                step.entry_id = entry_id;
                step.target = handle;
            }
            Reaction::Callback {
                registry,
                entry_id,
                node,
                callback_index,
                old_doc,
                new_doc,
                attr_name,
                old_val,
                new_val,
            } => {
                if !session.dom.tree.contains_id(node) {
                    continue;
                }
                let Some(handle) = session.expose_node_handle(node) else {
                    continue;
                };
                step.kind = ReactionKind::Callback;
                step.registry = registry;
                step.entry_id = entry_id;
                step.target = handle;
                step.callback_index = callback_index;
                if old_doc.is_some() {
                    step.arguments = 1;
                }
                if let Some(od) = old_doc
                    && let Some(oh) = session.expose_node_handle(od)
                {
                    step.args[0] = oh;
                }
                if let Some(nd) = new_doc
                    && let Some(nh) = session.expose_node_handle(nd)
                {
                    step.args[1] = nh;
                }
                if callback_index == 4 {
                    step.arguments = 2;
                    session.custom_elements.attr_buf = attr_name;
                    step.attr_name = session.custom_elements.attr_buf.as_ptr();
                    step.attr_len = session.custom_elements.attr_buf.len();
                    if let Some(ov) = old_val {
                        session.custom_elements.old_buf = ov;
                        step.old_val = session.custom_elements.old_buf.as_ptr();
                        step.old_len = session.custom_elements.old_buf.len();
                        step.has_old = true;
                    }
                    if let Some(nv) = new_val {
                        session.custom_elements.new_buf = nv;
                        step.new_val = session.custom_elements.new_buf.as_ptr();
                        step.new_len = session.custom_elements.new_buf.len();
                        step.has_new = true;
                    }
                }
            }
        }
        session.export_links(&mut step.links);
        unsafe { step_out.write(step) };
        return true;
    }
    unsafe { step_out.write(ReactionStep::default()) };
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_reaction_result(
    session: &mut Session,
    realm: u32,
    target: u64,
    entry_id: u64,
    ok: bool,
) {
    let Some(node) = session.dom.node_id(target) else {
        return;
    };
    if !ok {
        session
            .dom
            .tree
            .set_ce_state(node, CustomElementState::Failed, None);
        return;
    }
    session
        .dom
        .tree
        .set_ce_state(node, CustomElementState::Custom, Some(entry_id));
    let Some((&reg, def)) = session
        .custom_elements
        .registries
        .iter()
        .find_map(|(r, reg)| reg.by_entry.get(&entry_id).map(|d| (r, d.clone())))
    else {
        return;
    };
    // Push post-upgrade callbacks to FRONT in reverse order so they run:
    //   1. attributeChangedCallback for each observed existing attribute
    //   2. connectedCallback (if connected)
    let mut front = Vec::new();
    if (def.cb_mask & 16) != 0 {
        for (name, val) in &session.dom.tree[node].attrs {
            if def.observed_attrs.iter().any(|a| a == name) {
                front.push(Reaction::Callback {
                    registry: reg,
                    entry_id,
                    node,
                    callback_index: 4,
                    old_doc: None,
                    new_doc: None,
                    attr_name: name.clone(),
                    old_val: None,
                    new_val: Some(val.clone()),
                });
            }
        }
    }
    if (def.cb_mask & 1) != 0 && session.dom.tree.connected(node) {
        front.push(Reaction::Callback {
            registry: reg,
            entry_id,
            node,
            callback_index: 0,
            old_doc: None,
            new_doc: None,
            attr_name: String::new(),
            old_val: None,
            new_val: None,
        });
    }
    let Some(queue) = session.custom_elements.batches.last_mut() else {
        return;
    };
    for item in front.into_iter().rev() {
        queue.push_front((realm, item));
    }
}
