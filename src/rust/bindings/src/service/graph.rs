//! Mirrors DOM reachability into the JS heap. The owner keeps weak handle IDs,
//! never persistent JS roots. A detached component is collected as a unit.
use super::{Kind, Output, Session, Tree};
use pyv8c_web::{
    Object, events,
    tree::{Collection, Filter, NodeId},
};
use std::collections::{HashMap, HashSet};

#[repr(u32)]
pub(super) enum Edge {
    Member,
    Retain,
    Release,
    SameObject,
    Create,
    Notify,
    Enqueue,
}
#[repr(C)]
pub(super) struct Link {
    handle: u64,
    anchor: u64,
    document: u64,
    brand: u32,
    kind: Edge,
}
const _: () = assert!(size_of::<Link>() == 32);

#[derive(Default)]
pub(super) struct Graph {
    pub nodes: HashMap<u64, NodeId>,
    pub pins: HashMap<NodeId, u64>,
    groups: HashMap<u64, (u64, u64)>,
    pub collections: HashMap<u64, Collection>,
    live: HashMap<(NodeId, Filter), u64>,
    snapshots: HashMap<NodeId, Membership>,
    // (static list, component root) -> number of distinct members in the component.
    roots: HashMap<(u64, u64), usize>,
    pub implementations: HashMap<u64, NodeId>,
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
        if let Some(handle) = self.services.graph.pins.get(&id) {
            return *handle;
        }
        let handle = self.insert(events::target_for(self.services.tree.brand(id)));
        let graph = &mut self.services.graph;
        graph.pins.insert(id, handle);
        graph.nodes.insert(handle, id);
        handle
    }
    fn member(&mut self, id: NodeId, root: u64, doc: u64) -> Option<u64> {
        let handle = self.pin(id);
        let brand = self.class_id(self.services.tree.brand(id))?;
        let graph = &mut self.services.graph;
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
        let owner = self.services.tree.document(root);
        let doc = self.pin(owner);
        self.member(owner, doc, doc)?;
        let anchor = self.pin(root);
        if root != owner {
            self.member(root, anchor, doc)?;
        }
        Some((anchor, doc))
    }
    pub(super) fn expose(&mut self, id: NodeId) -> Option<Output> {
        let tree = &self.services.tree;
        if !tree.contains_id(id) {
            return None;
        }
        let brand = self.class_id(tree.brand(id))?;
        let handle = if let Some(&handle) = self.services.graph.pins.get(&id) {
            handle
        } else {
            let (root, doc) = self.anchor(tree.root(id))?;
            self.member(id, root, doc)?
        };
        Some(Output {
            kind: Kind::Object,
            handle,
            brand,
            ..Default::default()
        })
    }
    pub(super) fn implementation(&mut self, doc: NodeId) -> Option<Output> {
        let brand = self.class_id("DOMImplementation")?;
        let handle = if let Some((&id, _)) = self
            .services
            .graph
            .implementations
            .iter()
            .find(|(_, v)| **v == doc)
        {
            id
        } else {
            let id = self.insert(Object::dom_implementation());
            let g = &mut self.services.graph;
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
    pub(super) fn expose_collection(&mut self, c: Collection) -> Option<Output> {
        let brand = self.class_id(c.brand())?;
        let make = |handle| Output {
            kind: Kind::Object,
            brand,
            handle,
            ..Default::default()
        };
        if let Some(ids) = c.static_members() {
            let handle = self.insert(c.object());
            for &id in ids {
                let root = self.services.tree.root(id);
                let anchor = match self.services.graph.pins.get(&root) {
                    Some(&handle) => handle,
                    None => self.anchor(root)?.0,
                };
                let graph = &mut self.services.graph;
                let member = graph.snapshots.entry(id).or_insert_with(|| Membership {
                    anchor,
                    lists: HashSet::new(),
                });
                if member.lists.insert(handle) {
                    graph.add_root(handle, anchor);
                }
            }
            self.services.graph.collections.insert(handle, c);
            return Some(make(handle));
        }
        let key = (c.root, c.filter.clone());
        if let Some(&id) = self.services.graph.live.get(&key) {
            return Some(make(id));
        }
        let handle = self.insert(c.object());
        let graph = &mut self.services.graph;
        let kind = if matches!(
            c.filter,
            Filter::All | Filter::Children | Filter::ChildNodes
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
    pub(super) fn finish_links(&mut self, out: &mut Output) -> Option<()> {
        let (pending, moved) = self.services.tree.take_changes();
        if !moved.is_empty() {
            let mut stale = Vec::new();
            let unique: HashSet<_> = moved.iter().copied().collect();
            for &id in &unique {
                let s = &self.services;
                let root = s.tree.root(id);
                let mut pins = Vec::new();
                let mut tracked = Vec::new();
                for node in s.tree.subtree(id) {
                    if s.graph.pins.contains_key(&node) {
                        pins.push(node);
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
                    let graph = &mut self.services.graph;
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
                self.services.graph.remove_root(list, anchor);
            }
        }
        if self.services.mutations.observers.collecting() {
            self.collect_records()?;
        }
        // Unreturned text, failed conversions and never-exposed removed nodes
        // have no JS finalizer. Reclaim them at the end of the mutation.
        for id in pending.into_iter().chain(moved) {
            let s = &mut self.services;
            if s.tree.is_root(id) && !s.graph.pins.contains_key(&id) {
                s.tree.release_root(id);
            }
        }
        self.export_links(out);
        Some(())
    }
}
