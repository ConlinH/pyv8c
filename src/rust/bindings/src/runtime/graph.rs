//! Mirrors DOM reachability into the JS heap. The owner keeps weak handle IDs,
//! never persistent JS roots. A detached component is collected as a unit.
use crate::bridge::service::{Kind, Output, Session, Tree};
use crate::runtime::objects::Cleanup;
use pyv8c_web::{
    Object,
    dom::tree::{Collection, Filter, NodeId},
};
use std::collections::{HashMap, HashSet};

#[repr(u32)]
pub(crate) enum Edge {
    Member,
    Retain,
    Release,
    SameObject,
    Create,
    Notify,
    Enqueue,
}
#[repr(C)]
pub(crate) struct Link {
    handle: u64,
    anchor: u64,
    document: u64,
    brand: u32,
    kind: Edge,
}
const _: () = assert!(size_of::<Link>() == 32);

#[derive(Default)]
pub(crate) struct Graph {
    pub nodes: HashMap<u64, NodeId>,
    pub pins: HashMap<NodeId, u64>,
    groups: HashMap<u64, (u64, u64)>,
    pub collections: HashMap<u64, Collection>,
    live: HashMap<(NodeId, Filter), u64>,
    snapshots: HashMap<NodeId, Membership>,
    // (static list, component root) -> number of distinct members in the component.
    roots: HashMap<(u64, u64), usize>,
    pub implementations: HashMap<u64, NodeId>,
    pub class_lists: HashMap<u64, NodeId>,
    class_list_by_node: HashMap<NodeId, u64>,
    pub named_maps: HashMap<u64, NodeId>,
    named_map_by_node: HashMap<NodeId, u64>,
    pub file_lists: HashMap<u64, Vec<pyv8c_web::primitives::binary::Blob>>,
    pub input_files: HashMap<NodeId, (u64, u64)>,
    pub datasets: HashMap<u64, NodeId>,
    dataset_by_node: HashMap<NodeId, u64>,
    pub histories: HashMap<u64, NodeId>,
    history_by_doc: HashMap<NodeId, u64>,
    pub svg_view_boxes: HashMap<u64, NodeId>,
    pub svg_view_box_by_node: HashMap<NodeId, u64>,
    pub svg_rects: HashMap<(u64, bool), u64>,
    pub svg_rect_owners: HashMap<u64, (u64, bool)>,
    pub validity_states: HashMap<u64, NodeId>,
    validity_by_node: HashMap<NodeId, u64>,
    pub selections: HashMap<NodeId, u64>,
    pub selection_scopes: HashMap<u64, NodeId>,
    pub links: Vec<Link>,
}

struct Membership {
    anchor: u64,
    lists: HashSet<u64>,
}

impl Graph {
    fn add_root(&mut self, list: u64, anchor: u64) {
        let count = self.roots.entry((list, anchor)).or_default();
        *count += 1;
        if *count == 1 {
            self.retain(list, anchor, Edge::Retain);
        }
    }

    fn remove_root(&mut self, list: u64, anchor: u64) {
        let key = (list, anchor);
        let count = self.roots.get_mut(&key).expect("missing snapshot root");
        *count -= 1;
        if *count == 0 {
            self.roots.remove(&key);
            self.retain(list, anchor, Edge::Release);
        }
    }

    pub fn release(&mut self, tree: &mut Tree, handle: u64) {
        if let Some(node) = self.nodes.remove(&handle) {
            self.groups.remove(&handle);
            self.pins.remove(&node);
            self.input_files.remove(&node);
            // All exposed descendants and static lists reference this root.
            // A GC callback for a member alone never reclaims its relatives.
            if tree.is_root(node) {
                tree.release_root(node);
            }
        } else if let Some(collection) = self.collections.remove(&handle) {
            if let Some(ids) = collection.static_members() {
                for id in ids {
                    if let Some(member) = self.snapshots.get_mut(id) {
                        // A weak callback can run while V8 consumes links. Never
                        // append to that borrowed buffer on list destruction.
                        self.roots.remove(&(handle, member.anchor));
                        member.lists.remove(&handle);
                        if member.lists.is_empty() {
                            self.snapshots.remove(id);
                        }
                    }
                }
            } else {
                self.live.remove(&(collection.root, collection.filter));
            }
        } else if let Some(node) = self.class_lists.remove(&handle) {
            self.class_list_by_node.remove(&node);
        } else if let Some(node) = self.named_maps.remove(&handle) {
            self.named_map_by_node.remove(&node);
        } else if self.file_lists.remove(&handle).is_some() {
            self.input_files.retain(|_, (h, _)| *h != handle);
        } else if let Some(node) = self.datasets.remove(&handle) {
            self.dataset_by_node.remove(&node);
        } else if let Some(doc) = self.histories.remove(&handle) {
            self.history_by_doc.remove(&doc);
        } else if let Some(node) = self.svg_view_boxes.remove(&handle) {
            self.svg_view_box_by_node.remove(&node);
            self.svg_rects.remove(&(handle, false));
            self.svg_rects.remove(&(handle, true));
        } else if let Some(key) = self.svg_rect_owners.remove(&handle) {
            self.svg_rects.remove(&key);
        } else if let Some(node) = self.validity_states.remove(&handle) {
            self.validity_by_node.remove(&node);
        } else {
            self.implementations.remove(&handle);
        }
    }

    pub fn create(&mut self, index: usize, reply: &Output, observer: u64) {
        self.links.insert(
            index,
            Link {
                handle: reply.handle,
                brand: reply.brand,
                anchor: observer,
                document: 0,
                kind: Edge::Create,
            },
        );
    }
    // The task is rooted in the document that owns the shared microtask
    // queue. The observer itself can be a wrapper from a different Realm.
    pub fn notify(&mut self, handle: u64, anchor: u64, document: u64, enqueue: bool) {
        self.links.push(Link {
            handle,
            anchor,
            document,
            brand: 0,
            kind: if enqueue { Edge::Enqueue } else { Edge::Notify },
        });
    }
    pub fn retain(&mut self, handle: u64, anchor: u64, kind: Edge) {
        self.links.push(Link {
            handle,
            anchor,
            document: 0,
            brand: 0,
            kind,
        });
    }
}

impl Session {
    fn pin(&mut self, id: NodeId) -> u64 {
        if let Some(handle) = self.dom.graph.pins.get(&id) {
            return *handle;
        }
        let handle = self.insert_owned(
            Cleanup::Graph,
            pyv8c_web::runtime::events::target_for(self.dom.tree.brand(id)),
        );
        let graph = &mut self.dom.graph;
        graph.pins.insert(id, handle);
        graph.nodes.insert(handle, id);
        handle
    }
    fn member(&mut self, id: NodeId, root: u64, doc: u64) -> Option<u64> {
        let handle = self.pin(id);
        let brand = self.class_id(self.dom.tree.brand(id))?;
        let graph = &mut self.dom.graph;
        if graph.groups.insert(handle, (root, doc)) != Some((root, doc)) {
            graph.links.push(Link {
                handle,
                anchor: root,
                document: doc,
                brand,
                kind: Edge::Member,
            });
        }
        Some(handle)
    }
    fn anchor(&mut self, root: NodeId) -> Option<(u64, u64)> {
        let owner = self.dom.tree.document(root);
        let doc = self.pin(owner);
        self.member(owner, doc, doc)?;
        let anchor = self.pin(root);
        if root != owner {
            self.member(root, anchor, doc)?;
        }
        Some((anchor, doc))
    }
    pub(crate) fn expose(&mut self, id: NodeId) -> Option<Output> {
        let tree = &self.dom.tree;
        if !tree.contains_id(id) {
            return None;
        }
        let brand = self.class_id(tree.brand(id))?;
        let handle = if let Some(&handle) = self.dom.graph.pins.get(&id) {
            handle
        } else {
            let (root, doc) = self.anchor(tree.component_root(id))?;
            self.member(id, root, doc)?
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn implementation(&mut self, doc: NodeId) -> Option<Output> {
        let brand = self.class_id("DOMImplementation")?;
        let handle = if let Some((&id, _)) = self
            .dom
            .graph
            .implementations
            .iter()
            .find(|(_, v)| **v == doc)
        {
            id
        } else {
            let id = self.insert_owned(Cleanup::Graph, Object::dom_implementation());
            let g = &mut self.dom.graph;
            g.implementations.insert(id, doc);
            g.retain(id, g.pins[&doc], Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn expose_class_list(&mut self, elem: NodeId, anchor: u64) -> Option<Output> {
        let brand = self.class_id("DOMTokenList")?;
        let handle = if let Some(&id) = self.dom.graph.class_list_by_node.get(&elem) {
            id
        } else {
            let id = self.insert_owned(Cleanup::Graph, Object::host_object("DOMTokenList"));
            let g = &mut self.dom.graph;
            g.class_lists.insert(id, elem);
            g.class_list_by_node.insert(elem, id);
            g.retain(id, anchor, Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn expose_named_map(&mut self, elem: NodeId, anchor: u64) -> Option<Output> {
        let brand = self.class_id("NamedNodeMap")?;
        let handle = if let Some(&id) = self.dom.graph.named_map_by_node.get(&elem) {
            id
        } else {
            let id = self.insert_owned(Cleanup::Graph, Object::host_object("NamedNodeMap"));
            let g = &mut self.dom.graph;
            g.named_maps.insert(id, elem);
            g.named_map_by_node.insert(elem, id);
            g.retain(id, anchor, Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn expose_dataset(&mut self, elem: NodeId, anchor: u64) -> Option<Output> {
        let brand = self.class_id("DOMStringMap")?;
        let handle = if let Some(&id) = self.dom.graph.dataset_by_node.get(&elem) {
            id
        } else {
            let id = self.insert_owned(Cleanup::Graph, Object::host_object("DOMStringMap"));
            let g = &mut self.dom.graph;
            g.datasets.insert(id, elem);
            g.dataset_by_node.insert(elem, id);
            g.retain(id, anchor, Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn expose_validity(&mut self, elem: NodeId, anchor: u64) -> Option<Output> {
        let brand = self.class_id("ValidityState")?;
        let handle = if let Some(&id) = self.dom.graph.validity_by_node.get(&elem) {
            id
        } else {
            let id = self.insert_owned(Cleanup::Graph, Object::host_object("ValidityState"));
            let g = &mut self.dom.graph;
            g.validity_states.insert(id, elem);
            g.validity_by_node.insert(elem, id);
            g.retain(id, anchor, Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn expose_history(&mut self, doc: NodeId, anchor: u64) -> Option<Output> {
        let brand = self.class_id("History")?;
        let handle = if let Some(&id) = self.dom.graph.history_by_doc.get(&doc) {
            id
        } else {
            let id = self.insert_owned(Cleanup::Graph, Object::host_object("History"));
            let g = &mut self.dom.graph;
            g.histories.insert(id, doc);
            g.history_by_doc.insert(doc, id);
            g.retain(id, anchor, Edge::SameObject);
            id
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(crate) fn expose_collection(&mut self, c: Collection) -> Option<Output> {
        let brand = self.class_id(c.brand())?;
        let make = |handle| Output {
            kind: Kind::Object,
            brand,
            handle,
            ..Default::default()
        };
        if let Some(ids) = c.static_members() {
            let handle = self.insert_owned(Cleanup::Graph, c.object());
            for &id in ids {
                let root = self.dom.tree.root(id);
                let anchor = match self.dom.graph.pins.get(&root) {
                    Some(&handle) => handle,
                    None => self.anchor(root)?.0,
                };
                let graph = &mut self.dom.graph;
                let member = graph.snapshots.entry(id).or_insert_with(|| Membership {
                    anchor,
                    lists: HashSet::new(),
                });
                if member.lists.insert(handle) {
                    graph.add_root(handle, anchor);
                }
            }
            self.dom.graph.collections.insert(handle, c);
            return Some(make(handle));
        }
        let key = (c.root, c.filter.clone());
        if let Some(&id) = self.dom.graph.live.get(&key) {
            return Some(make(id));
        }
        let handle = self.insert_owned(Cleanup::Graph, c.object());
        let graph = &mut self.dom.graph;
        let kind = if matches!(
            c.filter,
            Filter::All
                | Filter::Children
                | Filter::ChildNodes
                | Filter::Scripts
                | Filter::Forms
                | Filter::Images
                | Filter::Links
                | Filter::FormElements
                | Filter::FieldSetElements
                | Filter::SelectOptions
                | Filter::SelectedOptions
                | Filter::Labels
        ) {
            Edge::SameObject
        } else {
            Edge::Retain
        };
        graph.retain(handle, graph.pins[&c.root], kind);
        graph.live.insert(key, handle);
        graph.collections.insert(handle, c);
        Some(make(handle))
    }
    pub(crate) fn finish_links(&mut self, out: &mut Output) -> Option<()> {
        let (pending, moved) = self.dom.tree.take_changes();
        if !moved.is_empty() {
            let mut stale = Vec::new();
            let unique: HashSet<_> = moved.iter().copied().collect();
            for &id in &unique {
                let s = &self.dom;
                let root = s.tree.component_root(id);
                let mut pins = Vec::new();
                let mut tracked = Vec::new();
                for node in s.tree.shadow_including_subtree(id) {
                    if s.graph.pins.contains_key(&node) {
                        pins.push(node);
                    }
                    for &attr in s.tree.attr_nodes_of(node) {
                        if s.graph.pins.contains_key(&attr) {
                            pins.push(attr);
                        }
                    }
                    if s.graph.snapshots.contains_key(&node) {
                        tracked.push(node);
                    }
                }
                if !pins.is_empty() || !tracked.is_empty() {
                    let (anchor, doc) = self.anchor(root)?;
                    for pin in pins {
                        self.member(pin, anchor, doc)?;
                    }
                    let graph = &mut self.dom.graph;
                    let start = stale.len();
                    for node in tracked {
                        let member = graph.snapshots.get_mut(&node)?;
                        if member.anchor != anchor {
                            stale.extend(member.lists.iter().map(|&list| (list, member.anchor)));
                            member.anchor = anchor;
                        }
                    }
                    for &(list, _) in &stale[start..] {
                        graph.add_root(list, anchor);
                    }
                }
            }
            // All new anchors are strong before any old one is removed. A
            // component that loses and gains members keeps its original edge.
            for (list, anchor) in stale {
                self.dom.graph.remove_root(list, anchor);
            }
        }
        if self.dom.mutations.observers.collecting() {
            self.collect_records()?;
        }
        let signal_slots = self.dom.tree.take_signal_slots();
        if !signal_slots.is_empty() {
            for slot in signal_slots {
                let doc = self.dom.tree.document(slot);
                let Some(owner) = self.dom.loading.owner(doc) else {
                    continue;
                };
                let agent = self.dom.loading.root(owner);
                let Some(doc_handle) = self
                    .timelines
                    .get(&agent)
                    .and_then(|t| t.window)
                    .map(|(_, d)| d)
                else {
                    continue;
                };
                let slot_handle = self.expose(slot)?.handle;
                let was_empty = self
                    .dom
                    .microtask_events
                    .get(&agent)
                    .is_none_or(std::collections::VecDeque::is_empty);
                self.dom
                    .microtask_events
                    .entry(agent)
                    .or_default()
                    .push_back((slot_handle, c"slotchange", true));
                if was_empty {
                    self.dom.graph.notify(0, 0, doc_handle, true);
                }
            }
        }
        self.drain_tree_ce_events();
        // Unreturned text, failed conversions and never-exposed removed nodes
        // have no JS finalizer. Reclaim them at the end of the mutation.
        for id in pending.into_iter().chain(moved) {
            let s = &mut self.dom;
            if s.tree.is_root(id) && !s.graph.pins.contains_key(&id) {
                s.tree.release_root(id);
            }
        }
        self.export_links(out);
        Some(())
    }
}
