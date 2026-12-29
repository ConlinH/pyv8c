//! Animation frame scheduling plus ResizeObserver and IntersectionObserver state.
use crate::bridge::arguments::{Action, Arg, DataObject, Input, Inputs, Return, Session};
use crate::bridge::commands::{Command, Op};
use crate::reply;
use crate::runtime::objects::Cleanup;
use pyv8c_web::dom::tree::NodeId;
use pyv8c_web::graphics::geometry::rect;
use pyv8c_web::runtime::layout_observers::{
    BoxSize, IntersectionInput, IntersectionSnapshot, IntersectionState, MarginBox, RectBox,
    ResizeBox, ResizeObservation, ResizeSnapshot, compute_intersection, parse_margin,
    parse_thresholds, should_notify_intersection,
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::{Duration, Instant};

const RESIZE_BOX_OPTIONS: &[&str] = &["border-box", "content-box", "device-pixel-content-box"];
const RESIZE_OPTIONS: Input = Input::RequiredSubsetDictionary(
    "ResizeObserverOptions",
    &[(
        "box",
        Input::Optional(
            &Input::Enum("ResizeObserverBoxOptions", RESIZE_BOX_OPTIONS),
            Some("\"content-box\""),
        ),
    )],
);
const IO_INIT: Input = Input::Dictionary(
    "IntersectionObserverInit",
    &[
        ("delay", Input::Optional(&Input::Double, Some("0"))),
        (
            "root",
            Input::Optional(
                &Input::Nullable(&Input::Union(&[
                    Input::Native("Element"),
                    Input::Native("Document"),
                ])),
                Some("null"),
            ),
        ),
        ("rootMargin", Input::Optional(&Input::Text, Some("\"0px\""))),
        (
            "scrollMargin",
            Input::Optional(&Input::Text, Some("\"0px\"")),
        ),
        (
            "threshold",
            Input::Optional(
                &Input::Union(&[Input::Double, Input::Sequence(&Input::Double)]),
                Some("0"),
            ),
        ),
        (
            "trackVisibility",
            Input::Optional(&Input::Boolean, Some("false")),
        ),
    ],
);

const RESIZE_LOOP_ERROR: &str = "ResizeObserver loop completed with undelivered notifications.";

struct RoTarget {
    obs: ResizeObservation,
    handle: u64,
}

struct ResizeObserverData {
    realm: u32,
    targets: Vec<RoTarget>,
    dirty: bool,
    last_layout_version: u64,
}

struct ResizeEntryData {
    target_handle: u64,
    snapshot: ResizeSnapshot,
    content_rect: Option<u64>,
    content_box: Option<u64>,
    border_box: Option<u64>,
    device_pixel_box: Option<u64>,
}

struct IoTarget {
    target: NodeId,
    handle: u64,
    last_state: Option<IntersectionState>,
    pending_since: Option<Instant>,
}

struct IntersectionObserverData {
    realm: u32,
    root_handle: Option<u64>,
    root_node: Option<NodeId>,
    root_margin: MarginBox,
    scroll_margin: MarginBox,
    thresholds: Vec<f32>,
    delay_ms: f64,
    track_visibility: bool,
    observations: Vec<IoTarget>,
    queued_entries: Vec<u64>,
    dirty: bool,
    last_layout_version: u64,
}

#[derive(Clone, Copy)]
enum FramePhase {
    Callbacks,
    ResizeLoop,
    Intersection,
    Done,
}

struct FrameRun {
    phase: FramePhase,
    timestamp_ms: f64,
    now: Instant,
    ro_depth_limit: Option<usize>,
    ro_queue: VecDeque<(u64, Vec<DataObject>)>,
    io_queue: VecDeque<u64>,
    io_gathered: bool,
}

#[derive(Default)]
pub(crate) struct State {
    resize: HashMap<u64, ResizeObserverData>,
    resize_entries: HashMap<u64, ResizeEntryData>,
    intersection: HashMap<u64, IntersectionObserverData>,
    io_entries: HashMap<u64, (u64, IntersectionSnapshot)>,
    frame_runs: HashMap<u32, FrameRun>,
    // Borrowed synchronously by C++ FrameStep until the next Rust call.
    entries_buf: Vec<DataObject>,
}

impl State {
    pub(crate) fn release_object(&mut self, handle: u64) {
        self.resize.remove(&handle);
        self.resize_entries.remove(&handle);
        self.intersection.remove(&handle);
        self.io_entries.remove(&handle);
    }

    pub(crate) fn release_node(&mut self, node_id: NodeId) {
        for ro in self.resize.values_mut() {
            ro.targets.retain(|t| t.obs.target != node_id);
        }
        for io in self.intersection.values_mut() {
            io.observations.retain(|t| t.target != node_id);
        }
    }

    pub(crate) fn retire(&mut self, realm: u32) {
        self.resize.retain(|_, ro| ro.realm != realm);
        self.intersection.retain(|_, io| io.realm != realm);
        self.frame_runs.remove(&realm);
    }
}

#[repr(u32)]
#[derive(Default)]
enum FrameStepKind {
    #[default]
    Done,
    InvokeCallback,
    InvokeObserver,
    ReportError,
}

#[repr(C)]
#[derive(Default)]
struct FrameStep {
    kind: FrameStepKind,
    realm: u32,
    target: u64,
    timestamp: f64,
    entries: *const DataObject,
    count: usize,
    message: *const u8,
    message_len: usize,
}
const _: () = assert!(size_of::<FrameStep>() == 56);

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("Window", "requestAnimationFrame" | "webkitRequestAnimationFrame", Method) => {
            &[Callback("FrameRequestCallback")]
        }
        ("Window", "cancelAnimationFrame" | "webkitCancelAnimationFrame", Method) => &[Long],
        ("DedicatedWorkerGlobalScope", "requestAnimationFrame", Method) => {
            &[Callback("FrameRequestCallback")]
        }
        ("DedicatedWorkerGlobalScope", "cancelAnimationFrame", Method) => &[Long],
        ("ResizeObserver", "constructor", Construct) => &[Callback("ResizeObserverCallback")],
        ("ResizeObserver", "observe", Method) => &[Native("Element"), Overload(&RESIZE_OPTIONS)],
        ("ResizeObserver", "unobserve", Method) => &[Native("Element")],
        ("ResizeObserver", "disconnect", Method) => &[],
        (
            "ResizeObserverEntry",
            "target"
            | "contentRect"
            | "borderBoxSize"
            | "contentBoxSize"
            | "devicePixelContentBoxSize",
            Get,
        ) => &[],
        ("ResizeObserverSize", "inlineSize" | "blockSize", Get) => &[],
        ("IntersectionObserver", "constructor", Construct) => {
            &[Callback("IntersectionObserverCallback"), IO_INIT]
        }
        (
            "IntersectionObserver",
            "root" | "rootMargin" | "scrollMargin" | "thresholds" | "delay" | "trackVisibility",
            Get,
        ) => &[],
        ("IntersectionObserver", "observe" | "unobserve", Method) => &[Native("Element")],
        ("IntersectionObserver", "disconnect" | "takeRecords", Method) => &[],
        (
            "IntersectionObserverEntry",
            "time" | "rootBounds" | "boundingClientRect" | "intersectionRect" | "isIntersecting"
            | "isVisible" | "intersectionRatio" | "target",
            Get,
        ) => &[],
        _ => return None,
    })
}

fn to_i32(value: f64) -> i32 {
    if !value.is_finite() || value == 0.0 {
        0
    } else {
        value.trunc().rem_euclid(4_294_967_296.0) as u32 as i32
    }
}

fn realm_doc_node(session: &Session, realm: u32) -> Option<NodeId> {
    let (_, doc_handle) = session.timelines.get(&realm)?.window?;
    session.dom.node_id(doc_handle)
}

fn layout_version_for(session: &Session, realm: u32) -> u64 {
    realm_doc_node(session, realm).map_or(0, |doc| session.dom.tree.layout_version(doc))
}

fn observers_dirty(session: &Session, realm: u32) -> (bool, Option<Instant>) {
    let doc_ver = layout_version_for(session, realm);
    let ro_dirty = session.observers.resize.values().any(|ro| {
        ro.realm == realm
            && (ro.dirty || (!ro.targets.is_empty() && ro.last_layout_version != doc_ver))
    });
    let mut io_dirty = false;
    let mut delay_due: Option<Instant> = None;
    for io in session.observers.intersection.values() {
        if io.realm != realm {
            continue;
        }
        if !io.queued_entries.is_empty() {
            io_dirty = true;
            continue;
        }
        let needs_check =
            io.dirty || (!io.observations.is_empty() && io.last_layout_version != doc_ver);
        if needs_check {
            io_dirty = true;
        }
        if io.delay_ms > 0.0 {
            let delay = Duration::from_secs_f64(io.delay_ms / 1000.0);
            for obs in &io.observations {
                if let Some(since) = obs.pending_since {
                    let due = since + delay;
                    delay_due = Some(delay_due.map_or(due, |cur| cur.min(due)));
                }
            }
        }
    }
    (ro_dirty || io_dirty, delay_due)
}

pub(crate) fn frame_deadline(session: &Session, realm: u32, now: Instant) -> Option<Instant> {
    let timeline = session.timelines.get(&realm)?;
    let (dirty, delay_due) = observers_dirty(session, realm);
    timeline.frames.deadline(now, dirty, delay_due)
}

fn size_object(session: &mut Session, size: BoxSize) -> Option<DataObject> {
    let handle = session.insert(pyv8c_web::Object::host_object_with_base(
        "ResizeObserverSize",
        "ResizeObserverSize",
        size,
    ));
    let brand = *session.plan.classes.get("ResizeObserverSize")?;
    Some(DataObject { handle, brand })
}

fn parse_io_thresholds(args: &[Arg<'_>]) -> Result<Vec<f32>, Return> {
    match args {
        [Arg::Missing | Arg::ExplicitUndefined] => Ok(vec![0.0]),
        [Arg::Number(v)] => parse_thresholds(&[*v]).map_err(Return::RangeError),
        [Arg::Group(n), rest @ ..] if rest.len() == *n => {
            let mut vals = Vec::with_capacity(*n);
            for item in rest {
                let Arg::Number(v) = item else {
                    return Err(Return::TypeError("Invalid threshold value"));
                };
                vals.push(*v);
            }
            parse_thresholds(&vals).map_err(Return::RangeError)
        }
        _ => Err(Return::TypeError("Invalid threshold argument")),
    }
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    use Action::*;
    match (owner, key, action) {
        ("Window", "requestAnimationFrame" | "webkitRequestAnimationFrame", Method)
        | ("DedicatedWorkerGlobalScope", "requestAnimationFrame", Method) => {
            let now = Instant::now();
            let id = session.timelines.get_mut(&realm)?.frames.schedule(now)?;
            Some(Return::ScheduleCallback(id))
        }
        ("Window", "cancelAnimationFrame" | "webkitCancelAnimationFrame", Method)
        | ("DedicatedWorkerGlobalScope", "cancelAnimationFrame", Method) => {
            let [Arg::Number(value)] = args else {
                return None;
            };
            let id = to_i32(*value);
            let cancelled = session
                .timelines
                .get_mut(&realm)
                .is_some_and(|t| t.frames.cancel(id));
            Some(Return::CancelCallback(if cancelled {
                id as u32
            } else {
                0
            }))
        }
        ("ResizeObserver", "constructor", Construct) => {
            session.timelines.get(&realm)?;
            let doc_ver = layout_version_for(session, realm);
            let id = session.insert_owned(
                Cleanup::LayoutObserver,
                pyv8c_web::Object::host_object("ResizeObserver"),
            );
            session.observers.resize.insert(
                id,
                ResizeObserverData {
                    realm,
                    targets: Vec::new(),
                    dirty: false,
                    last_layout_version: doc_ver,
                },
            );
            Some(Return::Bound(id))
        }
        ("ResizeObserver", "observe", Method) => {
            let [Arg::Handle(target_handle), opt_box] = args else {
                return None;
            };
            let observed_box = match opt_box {
                Arg::Missing | Arg::ExplicitUndefined => ResizeBox::ContentBox,
                Arg::Enum(idx) => ResizeBox::from_enum_index(*idx)?,
                _ => return None,
            };
            let node = session.dom.node_id(*target_handle)?;
            let ro = session.observers.resize.get_mut(&receiver)?;
            let mut subscribe = false;
            if let Some(existing) = ro.targets.iter_mut().find(|t| t.obs.target == node) {
                if existing.obs.observed_box != observed_box {
                    existing.obs.observed_box = observed_box;
                    existing.obs.last_reported = None;
                }
                existing.handle = *target_handle;
            } else {
                ro.targets.push(RoTarget {
                    obs: ResizeObservation {
                        target: node,
                        observed_box,
                        last_reported: None,
                    },
                    handle: *target_handle,
                });
                subscribe = true;
            }
            ro.dirty = true;
            if subscribe {
                session.objects.track_effects(receiver);
                session.effects.queue_related_commands(
                    receiver,
                    vec![Command::new(Op::Subscribe, *target_handle, receiver)],
                );
                Some(Return::UndefinedAndRetain(receiver))
            } else {
                Some(Return::Undefined)
            }
        }
        ("ResizeObserver", "unobserve", Method) => {
            let [Arg::Handle(target_handle)] = args else {
                return None;
            };
            let node = session.dom.node_id(*target_handle)?;
            let ro = session.observers.resize.get_mut(&receiver)?;
            let before = ro.targets.len();
            ro.targets.retain(|t| t.obs.target != node);
            if ro.targets.len() != before {
                session.objects.track_effects(receiver);
                session.effects.queue_related_commands(
                    receiver,
                    vec![Command::new(Op::Unsubscribe, *target_handle, receiver)],
                );
                Some(Return::UndefinedAndRetain(receiver))
            } else {
                Some(Return::Undefined)
            }
        }
        ("ResizeObserver", "disconnect", Method) => {
            let ro = session.observers.resize.get_mut(&receiver)?;
            let cmds: Vec<Command> = ro
                .targets
                .drain(..)
                .map(|t| Command::new(Op::Unsubscribe, t.handle, receiver))
                .collect();
            ro.dirty = false;
            if !cmds.is_empty() {
                session.objects.track_effects(receiver);
                session.effects.queue_related_commands(receiver, cmds);
                Some(Return::UndefinedAndRetain(receiver))
            } else {
                Some(Return::Undefined)
            }
        }
        ("ResizeObserverEntry", prop, Get) => {
            let entry = session.observers.resize_entries.get(&receiver)?;
            match prop {
                "target" => Some(Return::Object(entry.target_handle)),
                "contentRect" => {
                    if let Some(id) = entry.content_rect {
                        return Some(Return::SameObject(id));
                    }
                    let [x, y, w, h] = entry.snapshot.content_rect;
                    let id = session.insert(rect::read_only(x, y, w, h));
                    if let Some(entry) = session.observers.resize_entries.get_mut(&receiver) {
                        entry.content_rect = Some(id);
                    }
                    Some(Return::SameObject(id))
                }
                "contentBoxSize" | "borderBoxSize" | "devicePixelContentBoxSize" => {
                    let (existing, size) = match prop {
                        "contentBoxSize" => (entry.content_box, entry.snapshot.content_box),
                        "borderBoxSize" => (entry.border_box, entry.snapshot.border_box),
                        _ => (
                            entry.device_pixel_box,
                            entry.snapshot.device_pixel_content_box,
                        ),
                    };
                    let brand = *session.plan.classes.get("ResizeObserverSize")?;
                    let item = if let Some(id) = existing {
                        DataObject { handle: id, brand }
                    } else {
                        let created = size_object(session, size)?;
                        if let Some(entry) = session.observers.resize_entries.get_mut(&receiver) {
                            match prop {
                                "contentBoxSize" => entry.content_box = Some(created.handle),
                                "borderBoxSize" => entry.border_box = Some(created.handle),
                                _ => entry.device_pixel_box = Some(created.handle),
                            }
                        }
                        created
                    };
                    Some(Return::FrozenObjects(vec![item]))
                }
                _ => None,
            }
        }
        ("ResizeObserverSize", prop, Get) => {
            let size = session.objects.get(&receiver)?.downcast_ref::<BoxSize>()?;
            match prop {
                "inlineSize" => Some(Return::Number(size.inline_size)),
                "blockSize" => Some(Return::Number(size.block_size)),
                _ => None,
            }
        }
        ("IntersectionObserver", "constructor", Construct) => {
            session.timelines.get(&realm)?;
            // Dictionary fields in alphabetical order: delay, root, rootMargin, scrollMargin, threshold, trackVisibility
            let [
                Arg::Number(delay_ms),
                root_arg,
                Arg::Text(root_margin_u16),
                Arg::Text(scroll_margin_u16),
                rest @ ..,
            ] = args
            else {
                return None;
            };
            let (Arg::Boolean(track_visibility), threshold_args) = rest.split_last()? else {
                return None;
            };
            if *track_visibility && *delay_ms < 100.0 {
                return Some(Return::Exception(
                    "NotSupportedError",
                    "Failed to construct 'IntersectionObserver': To enable the 'trackVisibility' option, you must also use a 'delay' option with a value of at least 100.",
                ));
            }
            let (root_handle, root_node) = match root_arg {
                Arg::Handle(0) | Arg::Missing | Arg::ExplicitUndefined => (None, None),
                Arg::Handle(h) => (Some(*h), Some(session.dom.node_id(*h)?)),
                _ => return None,
            };
            let root_margin = match parse_margin(&String::from_utf16_lossy(root_margin_u16)) {
                Ok(m) => m,
                Err(msg) => return Some(Return::Exception("SyntaxError", msg)),
            };
            let scroll_margin = match parse_margin(&String::from_utf16_lossy(scroll_margin_u16)) {
                Ok(m) => m,
                Err(msg) => return Some(Return::Exception("SyntaxError", msg)),
            };
            let thresholds = match parse_io_thresholds(threshold_args) {
                Ok(t) => t,
                Err(err) => return Some(err),
            };
            let doc_ver = layout_version_for(session, realm);
            let id = session.insert_owned(
                Cleanup::LayoutObserver,
                pyv8c_web::Object::host_object("IntersectionObserver"),
            );
            session.observers.intersection.insert(
                id,
                IntersectionObserverData {
                    realm,
                    root_handle,
                    root_node,
                    root_margin,
                    scroll_margin,
                    thresholds,
                    delay_ms: *delay_ms,
                    track_visibility: *track_visibility,
                    observations: Vec::new(),
                    queued_entries: Vec::new(),
                    dirty: false,
                    last_layout_version: doc_ver,
                },
            );
            if let Some(root_h) = root_handle {
                session.objects.track_effects(id);
                session
                    .effects
                    .queue_related_commands(id, vec![Command::new(Op::Link, id, root_h)]);
            }
            Some(Return::Bound(id))
        }
        ("IntersectionObserver", prop, Get) => {
            let io = session.observers.intersection.get(&receiver)?;
            match prop {
                "root" => Some(io.root_handle.map_or(Return::Null, Return::Object)),
                "rootMargin" => Some(Return::Text(
                    io.root_margin.serialize().encode_utf16().collect(),
                )),
                "scrollMargin" => Some(Return::Text(
                    io.scroll_margin.serialize().encode_utf16().collect(),
                )),
                "thresholds" => Some(Return::FrozenNumbers(
                    io.thresholds.iter().map(|&t| f64::from(t)).collect(),
                )),
                "delay" => Some(Return::Number(io.delay_ms)),
                "trackVisibility" => Some(Return::Boolean(io.track_visibility)),
                _ => None,
            }
        }
        ("IntersectionObserver", "observe", Method) => {
            let [Arg::Handle(target_handle)] = args else {
                return None;
            };
            let node = session.dom.node_id(*target_handle)?;
            let io = session.observers.intersection.get_mut(&receiver)?;
            if io.observations.iter().any(|t| t.target == node) {
                return Some(Return::Undefined);
            }
            io.observations.push(IoTarget {
                target: node,
                handle: *target_handle,
                last_state: None,
                pending_since: None,
            });
            io.dirty = true;
            session.objects.track_effects(receiver);
            session.effects.queue_related_commands(
                receiver,
                vec![Command::new(Op::Subscribe, *target_handle, receiver)],
            );
            Some(Return::UndefinedAndRetain(receiver))
        }
        ("IntersectionObserver", "unobserve", Method) => {
            let [Arg::Handle(target_handle)] = args else {
                return None;
            };
            let node = session.dom.node_id(*target_handle)?;
            let io = session.observers.intersection.get_mut(&receiver)?;
            let before = io.observations.len();
            io.observations.retain(|t| t.target != node);
            if io.observations.len() != before {
                session.objects.track_effects(receiver);
                session.effects.queue_related_commands(
                    receiver,
                    vec![Command::new(Op::Unsubscribe, *target_handle, receiver)],
                );
                Some(Return::UndefinedAndRetain(receiver))
            } else {
                Some(Return::Undefined)
            }
        }
        ("IntersectionObserver", "disconnect", Method) => {
            let io = session.observers.intersection.get_mut(&receiver)?;
            let cmds: Vec<Command> = io
                .observations
                .drain(..)
                .map(|t| Command::new(Op::Unsubscribe, t.handle, receiver))
                .collect();
            io.queued_entries.clear();
            io.dirty = false;
            if !cmds.is_empty() {
                session.objects.track_effects(receiver);
                session.effects.queue_related_commands(receiver, cmds);
                Some(Return::UndefinedAndRetain(receiver))
            } else {
                Some(Return::Undefined)
            }
        }
        ("IntersectionObserver", "takeRecords", Method) => {
            let queued = std::mem::take(
                &mut session
                    .observers
                    .intersection
                    .get_mut(&receiver)?
                    .queued_entries,
            );
            let brand = *session.plan.classes.get("IntersectionObserverEntry")?;
            let items = queued
                .into_iter()
                .map(|handle| DataObject { handle, brand })
                .collect();
            Some(Return::ObjectsWithRetain(items))
        }
        ("IntersectionObserverEntry", prop, Get) => {
            let &(target_handle, snap) = session.observers.io_entries.get(&receiver)?;
            match prop {
                "time" => Some(Return::Number(snap.time)),
                "isIntersecting" => Some(Return::Boolean(snap.is_intersecting)),
                "isVisible" => Some(Return::Boolean(snap.is_visible)),
                "intersectionRatio" => Some(Return::Number(snap.intersection_ratio)),
                "target" => Some(Return::Object(target_handle)),
                "boundingClientRect" => {
                    let [x, y, w, h] = snap.bounding_client_rect;
                    let id = session.insert(rect::read_only(x, y, w, h));
                    Some(Return::Object(id))
                }
                "intersectionRect" => {
                    let [x, y, w, h] = snap.intersection_rect;
                    let id = session.insert(rect::read_only(x, y, w, h));
                    Some(Return::Object(id))
                }
                "rootBounds" => match snap.root_bounds {
                    Some([x, y, w, h]) => {
                        let id = session.insert(rect::read_only(x, y, w, h));
                        Some(Return::Object(id))
                    }
                    None => Some(Return::Null),
                },
                _ => None,
            }
        }
        _ => None,
    }
}

struct ResizeGather {
    batches: Vec<(u64, Vec<DataObject>)>,
    min_depth: Option<usize>,
    has_skipped: bool,
}

fn gather_resize_with_depth(
    session: &mut Session,
    realm: u32,
    depth_limit: Option<usize>,
) -> ResizeGather {
    let doc_node = realm_doc_node(session, realm);
    let doc_ver = doc_node.map_or(0, |doc| session.dom.tree.layout_version(doc));
    let viewport = doc_node.and_then(|doc| session.dom.viewport(doc));
    let dpr = session
        .dom
        .env
        .value("Window", "devicePixelRatio")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);
    let ro_ids: BTreeSet<u64> = session
        .observers
        .resize
        .iter()
        .filter(|(_, ro)| ro.realm == realm)
        .map(|(&id, _)| id)
        .collect();
    if ro_ids.is_empty() {
        return ResizeGather {
            batches: Vec::new(),
            min_depth: None,
            has_skipped: false,
        };
    }

    let mut active: Vec<(u64, usize, usize, ResizeSnapshot, u64)> = Vec::new();
    let mut has_skipped = false;
    for &ro_id in &ro_ids {
        let mut ro_has_skipped = false;
        let targets: Vec<(usize, NodeId, ResizeBox, Option<BoxSize>, u64)> = session
            .observers
            .resize
            .get(&ro_id)
            .map(|ro| {
                ro.targets
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        (
                            i,
                            t.obs.target,
                            t.obs.observed_box,
                            t.obs.last_reported,
                            t.handle,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (idx, node, observed_box, last_reported, handle) in targets {
            let geom = session.dom.tree.geometry(node, viewport);
            let snap = ResizeSnapshot::compute(geom, dpr);
            let obs = ResizeObservation {
                target: node,
                observed_box,
                last_reported,
            };
            if obs.is_active(snap) {
                let depth = session.dom.tree.tree_depth(node);
                if depth_limit.is_none_or(|lim| depth > lim) {
                    active.push((ro_id, idx, depth, snap, handle));
                } else {
                    has_skipped = true;
                    ro_has_skipped = true;
                }
            }
        }
        if let Some(ro) = session.observers.resize.get_mut(&ro_id) {
            ro.dirty = ro_has_skipped;
            ro.last_layout_version = doc_ver;
        }
    }
    if active.is_empty() {
        return ResizeGather {
            batches: Vec::new(),
            min_depth: None,
            has_skipped,
        };
    }

    let Some(&entry_brand) = session.plan.classes.get("ResizeObserverEntry") else {
        return ResizeGather {
            batches: Vec::new(),
            min_depth: None,
            has_skipped: false,
        };
    };
    let mut by_observer: HashMap<u64, Vec<DataObject>> = HashMap::new();
    let mut min_depth = usize::MAX;
    for (ro_id, idx, depth, snap, target_handle) in active {
        min_depth = min_depth.min(depth);
        if let Some(ro) = session.observers.resize.get_mut(&ro_id)
            && let Some(t) = ro.targets.get_mut(idx)
        {
            t.obs.last_reported = Some(snap.size_for(t.obs.observed_box));
        }
        let entry_id = session.insert_owned(
            Cleanup::LayoutObserver,
            pyv8c_web::Object::host_object("ResizeObserverEntry"),
        );
        session.observers.resize_entries.insert(
            entry_id,
            ResizeEntryData {
                target_handle,
                snapshot: snap,
                content_rect: None,
                content_box: None,
                border_box: None,
                device_pixel_box: None,
            },
        );
        session.objects.track_effects(entry_id);
        session.effects.queue_related_commands(
            entry_id,
            vec![Command::new(Op::Link, entry_id, target_handle)],
        );
        by_observer.entry(ro_id).or_default().push(DataObject {
            handle: entry_id,
            brand: entry_brand,
        });
    }
    let ordered = ro_ids
        .into_iter()
        .filter_map(|id| by_observer.remove(&id).map(|entries| (id, entries)))
        .collect();
    ResizeGather {
        batches: ordered,
        min_depth: Some(min_depth),
        has_skipped,
    }
}

fn gather_intersection_observations(
    session: &mut Session,
    realm: u32,
    now: Instant,
    timestamp_ms: f64,
) -> VecDeque<u64> {
    let doc_node = realm_doc_node(session, realm);
    let doc_ver = doc_node.map_or(0, |doc| session.dom.tree.layout_version(doc));
    let viewport = doc_node.and_then(|doc| session.dom.viewport(doc));
    let io_ids: BTreeSet<u64> = session
        .observers
        .intersection
        .iter()
        .filter(|(_, io)| io.realm == realm)
        .map(|(&id, _)| id)
        .collect();
    let mut queue = VecDeque::new();
    for io_id in io_ids {
        let Some((
            root_node,
            root_margin,
            scroll_margin,
            thresholds,
            delay_ms,
            track_visibility,
            obs_copy,
        )) = session.observers.intersection.get(&io_id).map(|io| {
            (
                io.root_node,
                io.root_margin,
                io.scroll_margin,
                io.thresholds.clone(),
                io.delay_ms,
                io.track_visibility,
                io.observations
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (i, t.target, t.handle, t.last_state, t.pending_since))
                    .collect::<Vec<_>>(),
            )
        })
        else {
            continue;
        };

        let effective_root = root_node.or(doc_node);
        let root_is_doc = effective_root
            .is_some_and(|r| session.dom.tree.contains_id(r) && session.dom.tree[r].kind == 9);
        let (root_bounds_base, root_is_scroll_or_viewport) = if root_node.is_none() || root_is_doc {
            (
                viewport.map(|vp| {
                    RectBox::from_xywh(0.0, 0.0, f64::from(vp.width), f64::from(vp.height))
                }),
                true,
            )
        } else if let Some(root_id) = root_node {
            let is_scroll = session.dom.tree.is_scroll_container_any(root_id, viewport);
            let base = session.dom.tree.geometry(root_id, viewport).map(|g| {
                if is_scroll {
                    RectBox::from_xywh(
                        f64::from(g.x + g.client_left),
                        f64::from(g.y + g.client_top),
                        f64::from(g.client_width),
                        f64::from(g.client_height),
                    )
                } else {
                    RectBox::from_xywh(
                        f64::from(g.x),
                        f64::from(g.y),
                        f64::from(g.width),
                        f64::from(g.height),
                    )
                }
            });
            (base, is_scroll)
        } else {
            (None, false)
        };

        let delay_duration = if delay_ms > 0.0 {
            Duration::from_secs_f64(delay_ms / 1000.0)
        } else {
            Duration::ZERO
        };

        let mut new_entries = Vec::new();
        for (idx, target, target_handle, last_state, pending_since) in obs_copy {
            let target_connected_in_root = match effective_root {
                Some(root_id)
                    if session.dom.tree.contains_id(root_id)
                        && session.dom.tree.contains_id(target)
                        && session.dom.tree.connected(target) =>
                {
                    if root_is_doc {
                        session.dom.tree[target].document == root_id
                    } else {
                        target != root_id
                            && session.dom.tree.connected(root_id)
                            && session
                                .dom
                                .tree
                                .shadow_including_ancestors(target)
                                .contains(&root_id)
                    }
                }
                _ => false,
            };
            let target_rect = session.dom.tree.geometry(target, viewport).map(|g| {
                RectBox::from_xywh(
                    f64::from(g.x),
                    f64::from(g.y),
                    f64::from(g.width),
                    f64::from(g.height),
                )
            });
            let mut scroll_clips = Vec::new();
            if target_connected_in_root {
                let ancestors = session.dom.tree.shadow_including_ancestors(target);
                for anc in ancestors {
                    if anc == target {
                        continue;
                    }
                    if Some(anc) == effective_root {
                        break;
                    }
                    if session.dom.tree[anc].kind != 1 {
                        continue;
                    }
                    if session.dom.tree.is_scroll_container_any(anc, viewport)
                        && let Some(g) = session.dom.tree.geometry(anc, viewport)
                    {
                        scroll_clips.push(RectBox::from_xywh(
                            f64::from(g.x + g.client_left),
                            f64::from(g.y + g.client_top),
                            f64::from(g.client_width),
                            f64::from(g.client_height),
                        ));
                    }
                }
            }
            let target_visible = track_visibility
                && target_connected_in_root
                && session.dom.tree.is_node_visible_for_io(target, viewport);
            let snap = compute_intersection(IntersectionInput {
                time: timestamp_ms,
                root_bounds_base,
                root_is_scroll_or_viewport,
                root_margin: &root_margin,
                scroll_margin: &scroll_margin,
                thresholds: &thresholds,
                track_visibility,
                target_connected_in_root,
                target_rect,
                scroll_clips: &scroll_clips,
                target_visible,
            });
            if should_notify_intersection(last_state, &snap) {
                if !delay_duration.is_zero() {
                    let since = pending_since.unwrap_or(now);
                    if now < since + delay_duration {
                        if let Some(io) = session.observers.intersection.get_mut(&io_id)
                            && let Some(t) = io.observations.get_mut(idx)
                        {
                            t.pending_since = Some(since);
                        }
                        continue;
                    }
                }
                if let Some(io) = session.observers.intersection.get_mut(&io_id)
                    && let Some(t) = io.observations.get_mut(idx)
                {
                    t.pending_since = None;
                    t.last_state = Some(IntersectionState {
                        is_intersecting: snap.is_intersecting,
                        threshold_index: snap.threshold_index,
                    });
                }
                let entry_id = session.insert_owned(
                    Cleanup::LayoutObserver,
                    pyv8c_web::Object::host_object("IntersectionObserverEntry"),
                );
                session
                    .observers
                    .io_entries
                    .insert(entry_id, (target_handle, snap));
                session.objects.track_effects(entry_id);
                session.effects.queue_related_commands(
                    entry_id,
                    vec![Command::new(Op::Link, entry_id, target_handle)],
                );
                new_entries.push(entry_id);
            } else if let Some(io) = session.observers.intersection.get_mut(&io_id)
                && let Some(t) = io.observations.get_mut(idx)
            {
                t.pending_since = None;
            }
        }
        if let Some(io) = session.observers.intersection.get_mut(&io_id) {
            io.dirty = false;
            io.last_layout_version = doc_ver;
            io.queued_entries.extend(new_entries);
            if !io.queued_entries.is_empty() {
                queue.push_back(io_id);
            }
        }
    }
    queue
}

#[unsafe(no_mangle)]
extern "C" fn bindings_frame_step(session: &mut Session, realm: u32, out: *mut FrameStep) -> bool {
    reply(out, || {
        let now = Instant::now();
        if !session.observers.frame_runs.contains_key(&realm) {
            let timestamp_ms = session
                .timelines
                .get(&realm)
                .and_then(|t| t.clock.read("now"))
                .unwrap_or(0.0);
            session.observers.frame_runs.insert(
                realm,
                FrameRun {
                    phase: FramePhase::Callbacks,
                    timestamp_ms,
                    now,
                    ro_depth_limit: None,
                    ro_queue: VecDeque::new(),
                    io_queue: VecDeque::new(),
                    io_gathered: false,
                },
            );
        }
        loop {
            let phase = session.observers.frame_runs.get(&realm)?.phase;
            match phase {
                FramePhase::Callbacks => {
                    if let Some((id, ts)) = session
                        .timelines
                        .get_mut(&realm)
                        .and_then(|t| t.frames.next_callback())
                    {
                        return Some(FrameStep {
                            kind: FrameStepKind::InvokeCallback,
                            realm,
                            target: id.into(),
                            timestamp: ts,
                            ..Default::default()
                        });
                    }
                    session.observers.frame_runs.get_mut(&realm)?.phase = FramePhase::ResizeLoop;
                }
                FramePhase::ResizeLoop => {
                    if let Some((ro_id, entries)) = session
                        .observers
                        .frame_runs
                        .get_mut(&realm)?
                        .ro_queue
                        .pop_front()
                    {
                        if !session.observers.resize.contains_key(&ro_id) {
                            continue;
                        }
                        session.observers.entries_buf = entries;
                        return Some(FrameStep {
                            kind: FrameStepKind::InvokeObserver,
                            realm,
                            target: ro_id,
                            entries: session.observers.entries_buf.as_ptr(),
                            count: session.observers.entries_buf.len(),
                            ..Default::default()
                        });
                    }
                    let limit = session.observers.frame_runs.get(&realm)?.ro_depth_limit;
                    let ResizeGather {
                        batches: gathered,
                        min_depth,
                        has_skipped,
                    } = gather_resize_with_depth(session, realm, limit);
                    if let Some(new_limit) = min_depth {
                        let run = session.observers.frame_runs.get_mut(&realm)?;
                        run.ro_depth_limit = Some(new_limit);
                        run.ro_queue = gathered.into();
                        continue;
                    }
                    session.observers.frame_runs.get_mut(&realm)?.phase = FramePhase::Intersection;
                    if has_skipped {
                        return Some(FrameStep {
                            kind: FrameStepKind::ReportError,
                            realm,
                            message: RESIZE_LOOP_ERROR.as_ptr(),
                            message_len: RESIZE_LOOP_ERROR.len(),
                            ..Default::default()
                        });
                    }
                }
                FramePhase::Intersection => {
                    if !session.observers.frame_runs.get(&realm)?.io_gathered {
                        let (frame_now, ts) = {
                            let run = session.observers.frame_runs.get(&realm)?;
                            (run.now, run.timestamp_ms)
                        };
                        let queue = gather_intersection_observations(session, realm, frame_now, ts);
                        let run = session.observers.frame_runs.get_mut(&realm)?;
                        run.io_gathered = true;
                        run.io_queue = queue;
                    }
                    while let Some(io_id) = session
                        .observers
                        .frame_runs
                        .get_mut(&realm)?
                        .io_queue
                        .pop_front()
                    {
                        let Some(io) = session.observers.intersection.get_mut(&io_id) else {
                            continue;
                        };
                        let queued = std::mem::take(&mut io.queued_entries);
                        if queued.is_empty() {
                            continue;
                        }
                        let brand = *session.plan.classes.get("IntersectionObserverEntry")?;
                        session.observers.entries_buf = queued
                            .into_iter()
                            .map(|handle| DataObject { handle, brand })
                            .collect();
                        return Some(FrameStep {
                            kind: FrameStepKind::InvokeObserver,
                            realm,
                            target: io_id,
                            entries: session.observers.entries_buf.as_ptr(),
                            count: session.observers.entries_buf.len(),
                            ..Default::default()
                        });
                    }
                    session.observers.frame_runs.get_mut(&realm)?.phase = FramePhase::Done;
                }
                FramePhase::Done => {
                    return Some(FrameStep::default());
                }
            }
        }
    })
}

#[unsafe(no_mangle)]
extern "C" fn bindings_frame_end(session: &mut Session, realm: u32) {
    session.observers.frame_runs.remove(&realm);
    session.observers.entries_buf.clear();
    let (dirty, _) = observers_dirty(session, realm);
    if let Some(timeline) = session.timelines.get_mut(&realm) {
        timeline.frames.finish_frame(Instant::now(), dirty);
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_discard_frame_callback(session: &mut Session, realm: u32, id: u32) {
    if let Some(timeline) = session.timelines.get_mut(&realm) {
        timeline.frames.cancel(id as i32);
    }
}
