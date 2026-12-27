//! Observer registration and notification order. No callbacks or JS handles.
use crate::dom::tree::{Mutation, MutationKind, NodeId};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub struct Options {
    pub attributes: bool,
    pub attribute_old_value: bool,
    pub filter: Option<Vec<String>>,
    pub character_data: bool,
    pub character_data_old_value: bool,
    pub child_list: bool,
    pub subtree: bool,
}

impl Options {
    pub fn valid(&self) -> bool {
        (self.child_list || self.attributes || self.character_data)
            && (self.attributes || !self.attribute_old_value && self.filter.is_none())
            && (self.character_data || !self.character_data_old_value)
    }

    fn matches(&self, kind: &MutationKind) -> Option<bool> {
        match kind {
            MutationKind::Attributes { name, .. }
                if self.attributes
                    && self
                        .filter
                        .as_ref()
                        .is_none_or(|names| names.contains(name)) =>
            {
                Some(self.attribute_old_value)
            }
            MutationKind::CharacterData { .. } if self.character_data => {
                Some(self.character_data_old_value)
            }
            MutationKind::ChildList { .. } if self.child_list => Some(false),
            _ => None,
        }
    }
}

// The same registration can match through its original target and through
// detached descendants. The index stores identities, not copies of Options.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Watch {
    observer: u64,
    target: NodeId,
}

#[derive(Default)]
struct Index(HashMap<NodeId, HashSet<Watch>>);

impl Index {
    fn remove(&mut self, root: NodeId, watch: Watch) {
        if let Some(watches) = self.0.get_mut(&root) {
            watches.remove(&watch);
            if watches.is_empty() {
                self.0.remove(&root);
            }
        }
    }
}

struct Observer {
    realm: u32,
    agent: u32,
    targets: HashMap<NodeId, Options>,
    transient: HashSet<(NodeId, NodeId)>, // (registered target, removed subtree root)
    records: Vec<u64>,
}

impl Observer {
    // observe() replaces transients belonging to just that registration.
    fn clear_transient(&mut self, id: u64, index: &mut Index, only: Option<NodeId>) {
        self.transient.retain(|&(target, root)| {
            if only.is_some_and(|n| n != target) {
                return true;
            }
            index.remove(
                root,
                Watch {
                    observer: id,
                    target,
                },
            );
            false
        });
    }
    fn finish_batch(&mut self, id: u64, index: &mut Index) -> Vec<u64> {
        self.clear_transient(id, index, None);
        std::mem::take(&mut self.records)
    }
    fn disconnect(&mut self, id: u64, index: &mut Index) -> Vec<NodeId> {
        self.finish_batch(id, index);
        let targets = std::mem::take(&mut self.targets);
        for &target in targets.keys() {
            index.remove(
                target,
                Watch {
                    observer: id,
                    target,
                },
            );
        }
        targets.into_keys().collect()
    }
}

#[derive(Default)]
pub struct Observers {
    entries: HashMap<u64, Observer>,
    index: Index,
    // The entry itself is the outstanding notification. Even if its last
    // observer retires before the checkpoint, that task keeps its queue slot.
    // Monotonic wrapper IDs give Blink's creation order within each batch.
    pending: HashMap<u32, BTreeSet<u64>>,
}

pub struct Delivery {
    pub observer: u64,
    pub agent: u32,
    /// None schedules cleanup of transient registrations without a record.
    pub record: Option<bool>,
    pub enqueue: bool,
}

pub struct Cleanup {
    pub observer: u64,
    pub targets: Vec<NodeId>,
    pub release_callback: bool,
}

impl Observers {
    pub fn register(&mut self, id: u64, realm: u32, agent: u32) {
        self.entries.insert(
            id,
            Observer {
                realm,
                agent,
                targets: HashMap::new(),
                transient: HashSet::new(),
                records: Vec::new(),
            },
        );
    }
    pub fn observe(&mut self, id: u64, target: NodeId, options: Options) -> Option<()> {
        if !options.valid() {
            return None;
        }
        let entry = self.entries.get_mut(&id)?;
        if entry.targets.insert(target, options).is_none() {
            self.index.0.entry(target).or_default().insert(Watch {
                observer: id,
                target,
            });
        } else {
            entry.clear_transient(id, &mut self.index, Some(target));
        }
        Some(())
    }
    pub fn disconnect(&mut self, id: u64) -> Cleanup {
        let targets = self
            .entries
            .get_mut(&id)
            .map(|o| o.disconnect(id, &mut self.index))
            .unwrap_or_default();
        Cleanup {
            observer: id,
            targets,
            release_callback: false,
        }
    }
    pub fn release(&mut self, id: u64) {
        if let Some(mut observer) = self.entries.remove(&id) {
            observer.disconnect(id, &mut self.index);
            if let Some(batch) = self.pending.get_mut(&observer.agent) {
                batch.remove(&id);
            }
        }
    }
    pub fn collecting(&self) -> bool {
        !self.index.0.is_empty()
    }
    pub fn forget_target(&mut self, node: NodeId) {
        let Some(watches) = self.index.0.remove(&node) else {
            return;
        };
        for Watch {
            observer: id,
            target,
        } in watches
        {
            if let Some(o) = self.entries.get_mut(&id) {
                if target == node {
                    o.targets.remove(&node);
                    o.clear_transient(id, &mut self.index, Some(target));
                } else {
                    o.transient.remove(&(target, node));
                }
            }
        }
    }
    pub fn push_record(&mut self, id: u64, record: u64) -> Option<()> {
        self.entries.get_mut(&id)?.records.push(record);
        Some(())
    }
    // takeRecords does not end transient subtree observation. Only the
    // notification checkpoint (or cancellation of it) ends that interval.
    pub fn take_records(&mut self, id: u64) -> Vec<u64> {
        self.entries
            .get_mut(&id)
            .map(|observer| std::mem::take(&mut observer.records))
            .unwrap_or_default()
    }
    pub fn enqueue(&mut self, mutation: &Mutation) -> Vec<Delivery> {
        let mut interested = BTreeMap::<u64, Option<bool>>::new();
        let mut detached = Vec::new();
        // Use the path captured before the edit, not the current parent chain.
        for root in std::iter::once(&mutation.target).chain(&mutation.ancestors) {
            let Some(watches) = self.index.0.get(root) else {
                continue;
            };
            for &watch in watches {
                let id = watch.observer;
                let observer = self.entries.get_mut(&id).unwrap();
                let options = &observer.targets[&watch.target];
                if watch.target != mutation.target && !options.subtree {
                    continue;
                }
                if let Some(old) = options.matches(&mutation.kind) {
                    let record = interested.entry(id).or_default();
                    *record = Some(old || record.unwrap_or(false));
                }
                if options.subtree
                    && let MutationKind::ChildList { removed, .. } = &mutation.kind
                {
                    for &node in removed {
                        if node != watch.target && observer.transient.insert((watch.target, node)) {
                            detached.push((node, watch));
                            interested.entry(id).or_default();
                        }
                    }
                }
            }
        }
        for (node, watch) in detached {
            self.index.0.entry(node).or_default().insert(watch);
        }
        interested
            .into_iter()
            .map(|(observer, record)| {
                let agent = self.entries[&observer].agent;
                let entry = self.pending.entry(agent);
                let enqueue = matches!(entry, std::collections::hash_map::Entry::Vacant(_));
                entry.or_default().insert(observer);
                Delivery {
                    observer,
                    agent,
                    record,
                    enqueue,
                }
            })
            .collect()
    }
    // Clone the notification set once but drain each observer only as its
    // turn arrives. Earlier callbacks can mutate or disconnect later ones.
    pub fn begin(&mut self, agent: u32) -> Vec<u64> {
        self.pending
            .remove(&agent)
            .unwrap_or_default()
            .into_iter()
            .collect()
    }
    pub fn deliver(&mut self, id: u64) -> Vec<u64> {
        self.entries
            .get_mut(&id)
            .map(|o| o.finish_batch(id, &mut self.index))
            .unwrap_or_default()
    }

    // An interruption invalidates the whole notification batch, including
    // observers not yet reached when a callback terminated. Retiring a frame
    // must instead remove just its own observers, preserving peers' queue order.
    pub fn reset(&mut self, realm: u32, agent: u32, retiring: bool) -> Vec<Cleanup> {
        if !retiring || realm == agent {
            self.pending.remove(&agent);
        }
        let mut cleanup = Vec::new();
        self.entries.retain(|&id, o| {
            if o.agent != agent || (retiring && o.realm != realm) {
                return true;
            }
            let targets = if retiring {
                if let Some(batch) = self.pending.get_mut(&agent) {
                    batch.remove(&id);
                }
                o.disconnect(id, &mut self.index)
            } else {
                o.finish_batch(id, &mut self.index);
                Vec::new()
            };
            cleanup.push(Cleanup {
                observer: id,
                targets,
                release_callback: retiring,
            });
            !retiring
        });
        cleanup
    }
}
