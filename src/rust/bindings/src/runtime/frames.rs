//! The timeline owns a frame cursor. All JS calls happen between steps.
use super::{dom::DomState, session::Session};
use crate::{
    api::observers::{intersection_entries, resize_entries},
    bridge::result::DataReply,
    reply,
};
use pyv8c_web::{
    dom::tree::{NodeId, style::Viewport},
    runtime::layout_observers::{Dependencies, ResizeBatch},
};
use std::{
    collections::{HashMap, VecDeque},
    time::Instant,
};
const LOOP_ERROR: &str = "ResizeObserver loop completed with undelivered notifications.";

pub(super) fn deadline(session: &Session, realm: u32, now: Instant) -> Option<Instant> {
    let frames = &session.timelines.get(&realm)?.frames;
    let group = session.observers.groups.get(&realm);
    frames.deadline(
        now,
        group.is_some_and(|g| g.dirty(&session.dom.tree)),
        group.and_then(|g| g.next_check),
    )
}

// Watch the target's document and every embedding box that sizes its viewport.
fn viewports(
    dom: &mut DomState,
    deps: &mut Dependencies,
    docs: impl Iterator<Item = NodeId>,
) -> HashMap<NodeId, Option<Viewport>> {
    deps.clear();
    let mut result = HashMap::new();
    for doc in docs {
        result.entry(doc).or_insert_with(|| {
            deps.watch(&dom.tree, doc);
            let path = dom.loading.frame_path(doc)?;
            for &frame in &path {
                deps.watch(&dom.tree, dom.tree.document(frame));
            }
            dom.viewport_for_path(path)
        });
    }
    result
}
fn sizes(session: &mut Session, realm: u32, limit: Option<usize>) -> ResizeBatch {
    let Some(group) = session.observers.groups.get_mut(&realm) else {
        return ResizeBatch::default();
    };
    let dom = &mut session.dom;
    if !group.sizes.changed(&dom.tree) {
        return ResizeBatch::default();
    }
    let docs = group
        .resize
        .values()
        .flat_map(|obs| obs.documents(&dom.tree))
        .collect::<std::collections::HashSet<_>>();
    let vp = viewports(dom, &mut group.sizes, docs.into_iter());
    let dpr = dom
        .env
        .value("Window", "devicePixelRatio")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);
    group.gather_sizes(&mut dom.tree, &vp, dpr, limit)
}
fn intersections(session: &mut Session, realm: u32) -> VecDeque<u64> {
    let Some(group) = session.observers.groups.get_mut(&realm) else {
        return VecDeque::new();
    };
    let dom = &mut session.dom;
    let now = Instant::now();
    let dirty = group.intersections.changed(&dom.tree);
    if !dirty && group.next_check.is_none_or(|t| t > now) {
        return VecDeque::new();
    }
    let Some(doc) = dom.loading.document_node(realm) else {
        return VecDeque::new();
    };
    let docs = group
        .intersection
        .values()
        .filter(|obs| !obs.observations.is_empty())
        .flat_map(|obs| obs.documents(&dom.tree))
        .collect::<std::collections::HashSet<_>>();
    if docs.is_empty() {
        group.intersections.clear();
        group.next_check = None;
        return VecDeque::new();
    }
    let vp = viewports(dom, &mut group.intersections, docs.into_iter().chain([doc]));
    let time = session.timelines[&realm]
        .clock
        .read("now")
        .unwrap_or_default();
    group.gather_intersections(&mut dom.tree, &vp, doc, now, time, dirty)
}
#[derive(Default)]
enum Phase {
    #[default]
    Callbacks,
    Resize,
    Intersection,
    Deliver,
}
#[derive(Default)]
pub(super) struct Cursor {
    phase: Phase,
    depth: Option<usize>,
    queue: VecDeque<u64>,
}
#[derive(Default)]
#[repr(u32)]
enum Kind {
    #[default]
    Done,
    InvokeCallback,
    InvokeObserver,
    ReportError,
}
#[repr(C)]
#[derive(Default)]
struct FrameStep {
    kind: Kind,
    checkpoint: bool,
    target: u64,
    timestamp: f64,
    message: *const u8,
    message_len: usize,
}
const _: () = assert!(size_of::<FrameStep>() == 40 && std::mem::offset_of!(FrameStep, target) == 8);
impl Cursor {
    fn step(&mut self, session: &mut Session, realm: u32, payload: &mut DataReply) -> FrameStep {
        loop {
            if let Some(id) = self.queue.pop_front() {
                let entries = match self.phase {
                    Phase::Resize => resize_entries(session, id),
                    Phase::Deliver => intersection_entries(session, id),
                    _ => unreachable!(),
                };
                if entries.is_empty() {
                    continue;
                }
                *payload = DataReply::observer_entries(entries);
                return FrameStep {
                    kind: Kind::InvokeObserver,
                    target: id,
                    checkpoint: true,
                    ..Default::default()
                };
            }
            match self.phase {
                Phase::Callbacks => {
                    if let Some((id, timestamp)) = session
                        .timelines
                        .get_mut(&realm)
                        .and_then(|t| t.frames.next_callback())
                    {
                        return FrameStep {
                            kind: Kind::InvokeCallback,
                            target: id.into(),
                            timestamp,
                            checkpoint: true,
                            ..Default::default()
                        };
                    }
                    self.phase = Phase::Resize;
                }
                Phase::Resize => {
                    let batch = sizes(session, realm, self.depth);
                    if batch.shallowest.is_some() {
                        self.depth = batch.shallowest;
                        self.queue = batch.ids;
                        continue;
                    }
                    self.phase = Phase::Intersection;
                    if batch.skipped {
                        if let Some(g) = session.observers.groups.get_mut(&realm) {
                            g.sizes.invalidate();
                        }
                        return FrameStep {
                            kind: Kind::ReportError,
                            message: LOOP_ERROR.as_ptr(),
                            message_len: LOOP_ERROR.len(),
                            checkpoint: true,
                            ..Default::default()
                        };
                    }
                }
                Phase::Intersection => {
                    self.queue = intersections(session, realm);
                    self.phase = Phase::Deliver;
                }
                Phase::Deliver => return FrameStep::default(),
            }
        }
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_frame_step(
    session: &mut Session,
    realm: u32,
    out: *mut FrameStep,
    payload: &mut DataReply,
) -> bool {
    reply(out, || {
        let Some(t) = session.timelines.get_mut(&realm) else {
            return Some(FrameStep::default());
        };
        let mut cursor = std::mem::take(&mut t.cursor);
        let result = cursor.step(session, realm, payload);
        session.timelines.get_mut(&realm)?.cursor = cursor;
        Some(result)
    })
}
#[unsafe(no_mangle)]
extern "C" fn bindings_frame_end(session: &mut Session, realm: u32, completed: bool) {
    if let Some(t) = session.timelines.get_mut(&realm) {
        t.cursor = Cursor::default();
        if !completed && let Some(g) = session.observers.groups.get_mut(&realm) {
            g.interrupt();
        }
        t.frames.finish_frame(Instant::now());
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_discard_frame_callback(session: &mut Session, realm: u32, id: u32) {
    if let Some(timeline) = session.timelines.get_mut(&realm) {
        timeline.frames.cancel(id as i32);
    }
}
