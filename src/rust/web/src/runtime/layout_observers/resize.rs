use super::*;
use crate::runtime::layout_observers::{ResizeBox, ResizeObservation, ResizeSnapshot};

pub struct Target {
    pub handle: u64,
    obs: ResizeObservation,
    pending: Option<ResizeSnapshot>,
}
#[derive(Default)]
pub struct Resize {
    pub targets: Vec<Target>,
}
impl Resize {
    pub(super) fn interrupt(&mut self) {
        for t in &mut self.targets {
            t.pending = None;
        }
    }

    pub fn observe(&mut self, target: NodeId, handle: u64, observed_box: ResizeBox) -> bool {
        let registration = Target {
            handle,
            obs: ResizeObservation {
                target,
                observed_box,
                last_reported: None,
            },
            pending: None,
        };
        if let Some(old) = self.targets.iter_mut().find(|t| t.obs.target == target) {
            if old.obs.observed_box != observed_box {
                *old = registration;
            }
            return false;
        }
        self.targets.push(registration);
        true
    }
    pub fn remove(&mut self, node: NodeId) -> bool {
        let n = self.targets.len();
        self.targets.retain(|t| t.obs.target != node);
        n != self.targets.len()
    }
    pub fn documents<'a>(&'a self, tree: &'a Tree) -> impl Iterator<Item = NodeId> + 'a {
        self.targets.iter().map(|t| tree.document(t.obs.target))
    }
    // A callback may unobserve, disconnect or change box type before this point.
    pub fn deliver(&mut self) -> impl Iterator<Item = (u64, ResizeSnapshot)> + '_ {
        self.targets.iter_mut().filter_map(|t| {
            let snap = t.pending.take()?;
            t.obs.last_reported = Some(snap.size_for(t.obs.observed_box));
            Some((t.handle, snap))
        })
    }
}
#[derive(Default)]
pub struct ResizeBatch {
    pub ids: VecDeque<u64>,
    pub shallowest: Option<usize>,
    pub skipped: bool,
}
impl Group {
    pub fn gather_sizes(
        &mut self,
        tree: &mut Tree,
        viewports: &HashMap<NodeId, Option<Viewport>>,
        dpr: f64,
        limit: Option<usize>,
    ) -> ResizeBatch {
        let mut batch = ResizeBatch::default();
        for (&id, observer) in &mut self.resize {
            let mut deliver = false;
            for t in &mut observer.targets {
                let node = t.obs.target;
                let snap = ResizeSnapshot::compute(
                    tree.geometry(node, viewports[&tree.document(node)]),
                    dpr,
                );
                t.pending = None;
                if !t.obs.is_active(snap) {
                    continue;
                }
                let depth = tree.tree_depth(node);
                if limit.is_some_and(|min| depth <= min) {
                    batch.skipped = true;
                    continue;
                }
                batch.shallowest = Some(batch.shallowest.map_or(depth, |d| d.min(depth)));
                t.pending = Some(snap);
                deliver = true;
            }
            if deliver {
                batch.ids.push_back(id);
            }
        }
        if batch.skipped && batch.shallowest.is_some() {
            self.sizes.invalidate();
        }
        batch
    }
}
