use super::*;
use crate::runtime::layout_observers::{
    IntersectionInput, IntersectionSnapshot, IntersectionState, MarginBox, RectBox,
    compute_intersection, should_notify_intersection,
};
use std::time::Duration;

pub struct Observation {
    pub target: NodeId,
    pub handle: u64,
    last: Option<IntersectionState>,
    last_run: Option<Instant>,
    pending: Option<IntersectionSnapshot>,
    deferred: bool,
}
pub struct Intersection {
    pub root_handle: Option<u64>,
    pub root_node: Option<NodeId>,
    pub root_margin: MarginBox,
    pub scroll_margin: MarginBox,
    pub thresholds: Vec<f32>,
    pub delay_ms: f64,
    pub track_visibility: bool,
    pub observations: Vec<Observation>,
}
impl Intersection {
    pub(super) fn interrupt(&mut self) {
        for t in &mut self.observations {
            if t.pending.take().is_some() {
                t.last = None;
                t.last_run = None;
            }
        }
    }

    pub fn observe(&mut self, target: NodeId, handle: u64) -> bool {
        if self.observations.iter().any(|t| t.target == target) {
            return false;
        }
        self.observations.push(Observation {
            target,
            handle,
            last: None,
            last_run: None,
            pending: None,
            deferred: false,
        });
        true
    }
    pub fn remove(&mut self, node: NodeId) -> bool {
        let n = self.observations.len();
        self.observations.retain(|t| t.target != node);
        n != self.observations.len()
    }
    pub fn documents<'a>(&'a self, tree: &'a Tree) -> impl Iterator<Item = NodeId> + 'a {
        self.observations
            .iter()
            .map(|t| tree.document(t.target))
            .chain(self.root_node.map(|n| tree.document(n)))
    }
    pub fn deliver(&mut self) -> impl Iterator<Item = (u64, IntersectionSnapshot)> + '_ {
        self.observations
            .iter_mut()
            .filter_map(|t| t.pending.take().map(|s| (t.handle, s)))
    }
}

impl Group {
    pub fn gather_intersections(
        &mut self,
        tree: &mut Tree,
        viewports: &HashMap<NodeId, Option<Viewport>>,
        doc: NodeId,
        now: Instant,
        time: f64,
        dirty: bool,
    ) -> VecDeque<u64> {
        let mut queue = VecDeque::new();
        self.next_check = None;
        let mut clips = Vec::new();
        for (&id, io) in &mut self.intersection {
            if io.observations.is_empty() {
                continue;
            }
            let root = io.root_node.unwrap_or(doc);
            let viewport = viewports[&tree.document(root)];
            let root_is_doc = tree[root].kind == 9;
            let scroll = root_is_doc || tree.is_scroll_container_any(root, viewport);
            let bounds = if root_is_doc {
                viewport.map(|vp| RectBox::from_xywh(0., 0., vp.width.into(), vp.height.into()))
            } else {
                tree.geometry(root, viewport)
                    .map(|g| if scroll { client(g) } else { border(g) })
            };
            // Bound conversion and clock arithmetic for any finite Web IDL double.
            let delay = Duration::from_secs_f64((io.delay_ms / 1000.).clamp(0., u32::MAX as f64));
            let mut queued = false;
            for t in &mut io.observations {
                if !dirty && !t.deferred {
                    continue;
                }
                if let Some(due) = t
                    .last_run
                    .and_then(|last| last.checked_add(delay))
                    .filter(|due| *due > now)
                {
                    self.next_check = Some(self.next_check.map_or(due, |old| old.min(due)));
                    t.deferred = true;
                    continue;
                }
                t.last_run = Some(now);
                t.deferred = false;
                let target = t.target;
                let vp = viewports[&tree.document(target)];
                let rect = tree.geometry(target, vp).map(border);
                let ancestors = tree.shadow_including_ancestors(target);
                let connected = tree.connected(target)
                    && bounds.is_some()
                    && if root_is_doc {
                        tree.document(target) == root
                    } else {
                        root != target && tree.connected(root) && ancestors.contains(&root)
                    };
                clips.clear();
                if connected {
                    for &anc in ancestors.iter().skip(1).take_while(|&&a| a != root) {
                        if tree.is_scroll_container_any(anc, vp)
                            && let Some(g) = tree.geometry(anc, vp)
                        {
                            clips.push(client(g));
                        }
                    }
                }
                let visible = io.track_visibility
                    && connected
                    && tree.is_node_visible_for_io(target, vp, &ancestors);
                let snap = compute_intersection(IntersectionInput {
                    time,
                    root_bounds_base: bounds,
                    root_is_scroll_or_viewport: scroll,
                    root_margin: &io.root_margin,
                    scroll_margin: &io.scroll_margin,
                    thresholds: &io.thresholds,
                    track_visibility: io.track_visibility,
                    target_connected_in_root: connected,
                    target_rect: rect,
                    scroll_clips: &clips,
                    target_visible: visible,
                });
                if should_notify_intersection(t.last, &snap) {
                    t.last = Some(IntersectionState {
                        threshold_index: snap.threshold_index,
                        is_visible: snap.is_visible,
                    });
                    t.pending = Some(snap);
                    queued = true;
                }
            }
            if queued {
                queue.push_back(id);
            }
        }
        queue
    }
}
use crate::dom::tree::style::Geometry;
fn client(g: Geometry) -> RectBox {
    RectBox::from_xywh(
        (g.x + g.client_left).into(),
        (g.y + g.client_top).into(),
        g.client_width.into(),
        g.client_height.into(),
    )
}
fn border(g: Geometry) -> RectBox {
    RectBox::from_xywh(g.x.into(), g.y.into(), g.width.into(), g.height.into())
}
