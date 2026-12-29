//! Owner-local registrations. Pending samples are plain data, never JS wrapper IDs for entries.
mod geometry;
pub use geometry::*;
mod intersection;
mod resize;
use crate::dom::tree::{NodeId, Tree, style::Viewport};
pub use intersection::*;
pub use resize::*;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::Instant,
};

#[derive(Default)]
pub struct Dependencies {
    documents: HashMap<NodeId, u64>,
    dirty: bool,
}
impl Dependencies {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }
    pub fn changed(&self, tree: &Tree) -> bool {
        self.dirty
            || self
                .documents
                .iter()
                .any(|(&doc, &v)| tree.layout_version(doc) != v)
    }
    pub fn clear(&mut self) {
        self.documents.clear();
        self.dirty = false;
    }
    pub fn watch(&mut self, tree: &Tree, doc: NodeId) {
        self.documents.insert(doc, tree.layout_version(doc));
    }
}

/// Ordered by creation ticket within each Realm, never sorted in the frame loop.
#[derive(Default)]
pub struct Group {
    pub resize: BTreeMap<u64, Resize>,
    pub intersection: BTreeMap<u64, Intersection>,
    pub sizes: Dependencies,
    pub intersections: Dependencies,
    pub next_check: Option<Instant>,
}
impl Group {
    pub fn dirty(&self, tree: &Tree) -> bool {
        self.sizes.changed(tree) || self.intersections.changed(tree)
    }
    pub fn forget_target(&mut self, node: NodeId) {
        for observer in self.resize.values_mut() {
            if observer.remove(node) {
                self.sizes.invalidate();
            }
        }
        for observer in self.intersection.values_mut() {
            if observer.remove(node) {
                self.intersections.invalidate();
            }
        }
    }
    pub fn interrupt(&mut self) {
        for obs in self.resize.values_mut() {
            obs.interrupt();
        }
        for obs in self.intersection.values_mut() {
            obs.interrupt();
        }
        self.sizes.invalidate();
        self.intersections.invalidate();
    }
    pub fn discard(&mut self, id: u64) {
        if self.resize.remove(&id).is_some() {
            self.sizes.invalidate();
        }
        if self.intersection.remove(&id).is_some() {
            self.intersections.invalidate();
        }
    }
}
