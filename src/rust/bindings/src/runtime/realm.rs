//! Active Window time domains. A replacement may coexist with its predecessor
//! until commit. Dropping either Realm cancels precisely its own pending work.
use super::tasks::Timeline;
use crate::runtime::session::Session;
use pyv8c_web::{runtime::timers::Timers, runtime::timing::TimeOrigin};
use std::collections::VecDeque;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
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
                cursor: Default::default(),
                frames: pyv8c_web::runtime::frames::AnimationFrames::default(),
                reads: VecDeque::new(),
                resources: Default::default(),
                next_source: 0,
                object_urls: Default::default(),
            },
        );
        session.start_worker_module(realm);
        Some(realm)
    }))
    .ok()
    .flatten()
    .unwrap_or(0)
}
