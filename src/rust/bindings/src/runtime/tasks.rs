//! Active Window time domains. A replacement may coexist with its predecessor
//! until commit. Dropping either Realm cancels precisely its own pending work.
use crate::diagnostics::{Reporter, runtime_log};
use crate::task_wait_abi::{DOM_CONTENT_LOADED, EXIT, IDLE, LOADED, RESOURCES};
use crate::{
    bridge::result::{DataReply, Read},
    runtime::session::Session,
};
use pyv8c_web::{runtime::timers::Timers, runtime::timing::TimeOrigin};
use std::collections::VecDeque;
use std::time::Instant;

pub(crate) struct Timeline {
    pub window: Option<(u64, u64)>,
    pub clock: TimeOrigin,
    pub timers: Timers,
    pub(super) cursor: super::frames::Cursor,
    pub frames: pyv8c_web::runtime::frames::AnimationFrames,
    pub reads: VecDeque<(u64, Read)>,
    pub resources: crate::api::fetch::network::Resources,
    pub(super) next_source: u8,
    pub object_urls: pyv8c_web::primitives::values::ObjectUrls,
}

// A nonempty FIFO therefore makes the next wait zero without another wakeup.
#[unsafe(no_mangle)]
extern "C" fn bindings_task_wait(session: &mut Session, root: u32) -> u64 {
    let load = &mut session.dom.loading;
    if session.messages.closed() {
        return EXIT;
    }
    if load.take_dom_content_loaded(root) {
        return DOM_CONTENT_LOADED;
    }
    if load.take_success(root) {
        return LOADED;
    }
    let load = &session.dom.loading;
    if !load.outgoing.is_empty()
        || !session.messages.outgoing.is_empty()
        || !session.websockets.outbox.is_empty()
        || !session.event_sources.outbox.is_empty()
    {
        return RESOURCES;
    }
    session
        .timelines
        .iter()
        .filter(|(r, _)| load.root(**r) == root)
        .map(|(&realm, t)| {
            if t.resources.outgoing() {
                return RESOURCES;
            }
            if !t.reads.is_empty()
                || t.resources.runnable()
                || load.runnable(realm)
                || session.modules.runnable(realm)
                || session.messages.runnable(realm)
                || session.websockets.has_pending(realm)
                || session.event_sources.has_pending(realm)
                || session.history.has_pending_task(realm)
                || session.rejections.has_pending(realm)
                || session.has_dirty_media_queries(realm)
            {
                return 0;
            }
            let now = Instant::now();
            t.timers
                .deadline()
                .into_iter()
                .chain(crate::api::events::deadline(session, realm))
                .chain(super::frames::deadline(session, realm, now))
                .min()
                .map_or(IDLE, |at| {
                    at.saturating_duration_since(now).as_nanos() as u64
                })
        })
        .fold(IDLE, |wait, next| {
            if wait == RESOURCES || next == RESOURCES {
                RESOURCES
            } else {
                wait.min(next)
            }
        })
}

#[repr(C)]
#[derive(Default)]
struct Task {
    timer: u32,
    realm: u32,
    resolver: u64,
    load: bool,
    delivery: bool,
    frame: bool,
}
const _: () = assert!(size_of::<Task>() == 24);

// Rotate over runnable sources. A hot source cannot monopolize an owner.
#[unsafe(no_mangle)]
extern "C" fn bindings_begin_task(
    session: &mut Session,
    realm: u32,
    output: &mut DataReply,
    task: *mut Task,
) -> bool {
    let reporter = Reporter::for_session(session);
    crate::reply(task, || {
        let now = Instant::now();
        let load = &session.dom.loading;
        let last = load.last;
        let Some(realm) = session
            .timelines
            .iter()
            .filter(|(r, t)| {
                load.root(**r) == realm
                    && (load.runnable(**r)
                        || session.modules.runnable(**r)
                        || session.messages.runnable(**r)
                        || session.websockets.has_pending(**r)
                        || session.event_sources.has_pending(**r)
                        || session.history.has_pending_task(**r)
                        || session.rejections.has_pending(**r)
                        || session.has_dirty_media_queries(**r)
                        || !t.reads.is_empty()
                        || t.resources.runnable()
                        || t.timers.deadline().is_some_and(|at| at <= now)
                        || crate::api::events::deadline(session, **r).is_some_and(|at| at <= now)
                        || super::frames::deadline(session, **r, now).is_some_and(|at| at <= now))
            })
            .map(|(&r, _)| r)
            .min_by_key(|r| (*r <= last, *r))
        else {
            return Some(Task::default());
        };
        session.dom.loading.last = realm;
        let start = session.timelines.get(&realm)?.next_source;
        const SOURCES: u8 = 12;
        for offset in 0..SOURCES {
            let source = (start + offset) % SOURCES;
            let t = session.timelines.get_mut(&realm)?;
            let mut selected = Task {
                realm,
                ..Task::default()
            };
            match source {
                0 => {
                    let Some(timer) = t.timers.begin(now) else {
                        continue;
                    };
                    selected.timer = timer;
                }
                1 => {
                    let Some((ticket, read)) = t.reads.pop_front() else {
                        continue;
                    };
                    selected.resolver = ticket;
                    *output = read.complete();
                }
                2 => {
                    if !t.resources.runnable() {
                        continue;
                    }
                    (selected.resolver, *output) =
                        crate::api::fetch::network::deliver(session, realm)?;
                }
                5 => {
                    let Some(target) = session.messages.next_delivery(realm) else {
                        continue;
                    };
                    selected.delivery = true;
                    selected.resolver = target;
                }
                4 => {
                    if !session.dom.loading.runnable(realm) && !session.modules.runnable(realm) {
                        continue;
                    }
                    selected.load = true;
                }
                6 => {
                    if !super::frames::deadline(session, realm, now).is_some_and(|at| at <= now) {
                        continue;
                    }
                    let timestamp = session
                        .timelines
                        .get(&realm)
                        .and_then(|t| t.clock.read("now"))
                        .unwrap_or(0.0);
                    session
                        .timelines
                        .get_mut(&realm)?
                        .frames
                        .begin_frame(now, timestamp);
                    selected.frame = true;
                }
                7 => {
                    let Some(task_id) = crate::api::window::history::take_task(session, realm)
                    else {
                        continue;
                    };
                    *output = DataReply::effect_task(task_id);
                }
                8 => {
                    let Some((id, handled)) = session.rejections.take_task(realm) else {
                        continue;
                    };
                    *output = DataReply::rejection_task(id, handled);
                }
                9 => {
                    let Some(target) = session.websockets.next_delivery(realm) else {
                        continue;
                    };
                    selected.delivery = true;
                    selected.resolver = target;
                }
                10 => {
                    let Some(target) = session.event_sources.next_delivery(realm) else {
                        continue;
                    };
                    selected.delivery = true;
                    selected.resolver = target;
                }
                11 => {
                    let Some(task_id) = session.poll_media_queries(realm) else {
                        continue;
                    };
                    *output = DataReply::effect_task(task_id);
                }
                _ => {
                    let Some(id) = crate::api::events::take_due(session, realm) else {
                        continue;
                    };
                    *output = DataReply::deadline(id);
                }
            }
            runtime_log!(reporter, 0, "task.selected", {"realm":realm,"source":source,"timer":selected.timer,"ticket":selected.resolver});
            session.timelines.get_mut(&realm)?.next_source = (source + 1) % SOURCES;
            return Some(selected);
        }
        Some(Task::default())
    })
}

#[unsafe(no_mangle)]
extern "C" fn bindings_cancel_deliveries(session: &mut Session, realm: u32) {
    if let Some(t) = session.timelines.get_mut(&realm) {
        t.reads.clear();
        t.resources.reset();
    }
    // A terminated script does not retire the document. Message delivery
    // leases are returned separately by bindings_finish_message.
    session.modules.cancel_dynamic_imports(realm);
}

#[unsafe(no_mangle)]
extern "C" fn bindings_discard_delivery(session: &mut Session, realm: u32, ticket: u64) {
    if let Some(t) = session.timelines.get_mut(&realm) {
        t.resources.cancel(ticket);
        t.reads.retain(|(id, _)| *id != ticket);
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_discard_timer(session: &mut Session, realm: u32, id: u32) {
    if let Some(timeline) = session.timelines.get_mut(&realm) {
        timeline.timers.cancel(id);
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_finish_timer(session: &mut Session, realm: u32, completed: bool) -> bool {
    session
        .timelines
        .get_mut(&realm)
        .is_some_and(|timeline| timeline.timers.finish(completed))
}
