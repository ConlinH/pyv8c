//! Active Window time domains. A replacement may coexist with its predecessor
//! until commit. Dropping either Realm cancels precisely its own pending work.
use crate::diagnostics::{Reporter, runtime_log};
use crate::{
    call::Session,
    data::result::{DataReply, Read},
};
use pyv8c_web::{timers::Timers, timing::TimeOrigin};
use std::collections::VecDeque;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

pub(crate) struct Timeline {
    pub window: Option<(u64, u64)>,
    pub clock: TimeOrigin,
    pub timers: Timers,
    pub reads: VecDeque<(u64, Read)>,
    pub resources: crate::data::network::Resources,
    next_source: u8,
    pub object_urls: pyv8c_web::values::ObjectUrls,
}

#[unsafe(no_mangle)]
extern "C" fn bindings_open_timeline(session: &mut Session, elapsed_ns: u64) -> u32 {
    static NEXT_REALM: AtomicU32 = AtomicU32::new(1);
    catch_unwind(AssertUnwindSafe(|| {
        let realm = NEXT_REALM
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .ok()?;
        session.timelines.insert(
            realm,
            Timeline {
                window: None,
                clock: TimeOrigin::capture(Duration::from_nanos(elapsed_ns))?,
                timers: Timers::default(),
                reads: VecDeque::new(),
                resources: Default::default(),
                next_source: 0,
                object_urls: Default::default(),
            },
        );
        Some(realm)
    }))
    .ok()
    .flatten()
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_close_timeline(session: &mut Session, realm: u32) {
    runtime_log!(Reporter::for_session(session), 1, "realm.retiring", {"realm":realm});
    session
        .messages
        .retire_with_hub(realm, &session.storage.profile.broadcast);
    session.storage.retire(realm, &mut session.objects);
    session.performance.retire(realm);
    session.crypto.retire(realm);
    crate::events::retire(session, realm);
    session.input.retire(realm);
    let load = &mut session.services.loading;
    if let Some(mut t) = session.timelines.remove(&realm)
        && load.root(realm) != realm
    {
        t.resources.retire(&mut load.outgoing);
    }
    session.services.retire(realm);
}

// The owner cannot be blocked on the channel while JS is submitting a read.
// A nonempty FIFO therefore makes the next wait zero without another wakeup.
#[unsafe(no_mangle)]
extern "C" fn bindings_task_wait(session: &mut Session, root: u32) -> u64 {
    let load = &mut session.services.loading;
    if session.messages.closed() {
        return u64::MAX - 3;
    }
    if load.take_dom_content_loaded(root) {
        return u64::MAX - 4;
    }
    if load.take_success(root) {
        return u64::MAX - 2;
    }
    let load = &session.services.loading;
    if !load.outgoing.is_empty() || !session.messages.outgoing.is_empty() {
        return u64::MAX - 1;
    }
    session
        .timelines
        .iter()
        .filter(|(r, _)| load.root(**r) == root)
        .map(|(&realm, t)| {
            if t.resources.outgoing() {
                return u64::MAX - 1;
            }
            if !t.reads.is_empty()
                || t.resources.runnable()
                || load.runnable(realm)
                || session.messages.runnable(realm)
            {
                return 0;
            }
            t.timers
                .deadline()
                .into_iter()
                .chain(crate::events::deadline(session, realm))
                .min()
                .map_or(u64::MAX, |at| {
                    at.saturating_duration_since(Instant::now()).as_nanos() as u64
                })
        })
        .fold(u64::MAX, |wait, next| {
            if wait == u64::MAX - 1 || next == u64::MAX - 1 {
                u64::MAX - 1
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
        let load = &session.services.loading;
        let last = load.last;
        let Some(realm) = session
            .timelines
            .iter()
            .filter(|(r, t)| {
                load.root(**r) == realm
                    && (load.runnable(**r)
                        || session.messages.runnable(**r)
                        || !t.reads.is_empty()
                        || t.resources.runnable()
                        || t.timers.deadline().is_some_and(|at| at <= now)
                        || crate::events::deadline(session, **r).is_some_and(|at| at <= now))
            })
            .map(|(&r, _)| r)
            .min_by_key(|r| (*r <= last, *r))
        else {
            return Some(Task::default());
        };
        session.services.loading.last = realm;
        let start = session.timelines.get(&realm)?.next_source;
        const SOURCES: u8 = 6;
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
                    (selected.resolver, *output) = crate::data::network::deliver(session, realm)?;
                }
                5 => {
                    let Some(target) = session.messages.next_delivery(realm) else {
                        continue;
                    };
                    selected.delivery = true;
                    selected.resolver = target;
                }
                4 => {
                    if !session.services.loading.runnable(realm) {
                        continue;
                    }
                    selected.load = true;
                }
                _ => {
                    let Some(id) = crate::events::take_due(session, realm) else {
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
