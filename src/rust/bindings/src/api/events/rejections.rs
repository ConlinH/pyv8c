//! Pure Rust per-realm promise rejection queue (`unhandledrejection` / `rejectionhandled`).
//! V8 pins the live Promise/reason handles in a per-Context Map keyed by the ID issued here.
use crate::runtime::session::Session;
use pyv8c_web::runtime::events;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};

const MAX_OUTSTANDING: usize = 65_536;

#[derive(Default)]
pub(crate) struct State {
    next_id: u64,
    about_to_be_notified: Vec<(u32, u64)>,
    ready: VecDeque<(u32, u64, bool)>,
    outstanding: HashMap<u64, u32>,
    notified: HashSet<u64>,
}

impl State {
    pub(crate) fn has_pending(&self, realm: u32) -> bool {
        self.ready.iter().any(|&(r, _, _)| r == realm)
    }

    pub(crate) fn take_task(&mut self, realm: u32) -> Option<(u64, bool)> {
        let pos = self.ready.iter().position(|&(r, _, _)| r == realm)?;
        let (_, id, handled) = self.ready.remove(pos)?;
        Some((id, handled))
    }

    pub(crate) fn retire(&mut self, realm: u32) {
        self.about_to_be_notified.retain(|&(r, _)| r != realm);
        self.ready.retain(|&(r, _, _)| r != realm);
        let removed: Vec<u64> = self
            .outstanding
            .iter()
            .filter_map(|(&id, &r)| (r == realm).then_some(id))
            .collect();
        for id in removed {
            self.outstanding.remove(&id);
            self.notified.remove(&id);
        }
    }

    fn rejected(&mut self, realm: u32) -> u64 {
        if self.outstanding.len() >= MAX_OUTSTANDING {
            return 0;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.outstanding.insert(id, realm);
        self.about_to_be_notified.push((realm, id));
        id
    }

    /// Returns `true` if V8 should keep the Promise pinned for a `rejectionhandled` task.
    fn handled(&mut self, realm: u32, id: u64) -> bool {
        if self.outstanding.get(&id) != Some(&realm) {
            return false;
        }
        if let Some(pos) = self
            .about_to_be_notified
            .iter()
            .position(|&(r, i)| r == realm && i == id)
        {
            self.about_to_be_notified.remove(pos);
            self.outstanding.remove(&id);
            return false;
        }
        if let Some(pos) = self
            .ready
            .iter()
            .position(|&(r, i, h)| r == realm && i == id && !h)
        {
            self.ready.remove(pos);
            self.outstanding.remove(&id);
            return false;
        }
        if self.notified.remove(&id) {
            self.outstanding.remove(&id);
            self.ready.push_back((realm, id, true));
            return true;
        }
        false
    }

    fn microtasks_completed(&mut self) {
        for (realm, id) in self.about_to_be_notified.drain(..) {
            if self.outstanding.get(&id) == Some(&realm) {
                self.ready.push_back((realm, id, false));
            }
        }
    }

    fn finish(&mut self, realm: u32, id: u64, handled: bool) {
        if self.outstanding.get(&id) != Some(&realm) {
            return;
        }
        if handled {
            self.outstanding.remove(&id);
            self.notified.remove(&id);
        } else {
            self.notified.insert(id);
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_promise_rejected(session: &mut Session, realm: u32) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        if !session.timelines.contains_key(&realm) {
            return 0;
        }
        session.rejections.rejected(realm)
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_promise_handled(session: &mut Session, realm: u32, id: u64) -> bool {
    catch_unwind(AssertUnwindSafe(|| session.rejections.handled(realm, id))).unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_microtasks_completed(session: &mut Session) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        session.rejections.microtasks_completed();
    }));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_begin_rejection_event(
    session: &mut Session,
    realm: u32,
    handled: bool,
    brand: *mut u32,
    handle: *mut u64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if brand.is_null() || handle.is_null() {
            return false;
        }
        let Some(&class_id) = session.plan.classes.get("PromiseRejectionEvent") else {
            return false;
        };
        let ts = session
            .timelines
            .get(&realm)
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        let name = if handled {
            "rejectionhandled"
        } else {
            "unhandledrejection"
        };
        let kind: Vec<u16> = name.encode_utf16().collect();
        let ev = events::promise_rejection_event(&kind, false, !handled, false, ts);
        let id = session.insert(ev);
        unsafe {
            *brand = class_id;
            *handle = id;
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_finish_rejection(session: &mut Session, realm: u32, id: u64, handled: bool) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        session.rejections.finish(realm, id, handled);
    }));
}
