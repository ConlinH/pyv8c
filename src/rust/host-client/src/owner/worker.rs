//! Dedicated owners share the initiating Profile's HTTP session and immutable
//! IDL. No page object, JS handle or Python callback crosses the thread boundary.
use super::{
    Session, Settings, Shared, State, WorkerOwner,
    execution::{next_job, run_task},
    resources::{Delivery, Ticket},
};
use pyv8c_core::{Cancel, FetchOptions, Request, Response};
use std::{ffi::CString, sync::Arc, thread, time::Instant};

pub(super) struct Entry {
    pub id: u64,
    pub url: String,
    pub referrer: String,
    pub source: Option<Vec<u8>>,
    pub credentials: String,
    pub is_module: bool,
    pub trace: Option<Arc<str>>,
}

impl Entry {
    pub(super) fn submit(
        self,
        parent: &Shared,
        settings: &Settings,
        ticket: u64,
        generation: u64,
        deadline: Instant,
        cancel: Cancel,
    ) -> bool {
        let Self {
            id,
            url,
            referrer,
            source,
            credentials,
            is_module,
            trace,
        } = self;
        tracing::debug!(worker=id,ticket,generation,url=%pyv8c_core::diagnostic_url(&url),"worker.script.loading");
        let weak = Arc::downgrade(parent);
        let profile = settings.clone();
        let loaded = move |script: Option<(String, Vec<u8>)>| {
            let Some(parent) = weak.upgrade() else { return };
            let mut state = parent.lock().unwrap();
            if state.generation != generation
                || !matches!(state.resources.get(&ticket), Some(Ticket::Loading(_)))
            {
                drop(state);
                tracing::debug!(
                    worker = id,
                    ticket,
                    generation,
                    "worker.late_script_discarded"
                );
                return;
            }
            let Some(sender) = &state.pending else { return };
            if state.workers.contains_key(&id) {
                let _ = sender.send(Delivery::worker(ticket, generation, id, false));
                return;
            }
            let notify = Arc::downgrade(sender);
            if let Some((url, source)) = script
                && Instant::now() < deadline
                && let Ok(url_c) = CString::new(url.as_bytes())
            {
                // Publication is atomic with cancellation. The child never
                // locks its parent, not even while reporting termination.
                let (child, receive, wake) = State::channel();
                let owner = child.clone();
                let completed = notify.clone();
                let thread = thread::Builder::new()
                    .name("pyv8c-worker".into())
                    .spawn(move || {
                        let dispatch = profile.logs.as_ref().map(|logs| logs.dispatch());
                        let _tracing = dispatch.as_ref().map(tracing::dispatcher::set_default);
                        tracing::trace!(worker = id, "worker.owner.started");
                        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let _children = Children(&owner);
                            let stopped = {
                                let state = owner.lock().unwrap();
                                if state.pending.is_none() {
                                    return false;
                                }
                                state.stopped.clone()
                            };
                            let _stopped_guard = super::OwnerStoppedGuard::install(stopped);
                            let Ok(session) = Session::open(
                                &profile.idl,
                                profile.environment.as_deref(),
                                Vec::new(),
                                Some((id, &url_c)),
                                wake,
                                profile.profile_state.clone(),
                                profile.logs.clone(),
                            ) else {
                                return false;
                            };
                            if let Some(command) = trace
                                && let Err(error) = session.trace(&command)
                            {
                                tracing::warn!(worker = id, %error, "worker.trace.failed");
                                return false;
                            }
                            let started = run_task(
                                &session,
                                &owner,
                                &profile.clock,
                                profile.logs.is_some(),
                                Some((&source, &url)),
                            );
                            tracing::trace!(worker = id, started, "worker.entry.returned");
                            drop(source);
                            started
                                && next_job(&receive, &session, &owner, &profile).is_none()
                                && owner.lock().unwrap().pending.is_some()
                        }))
                        .unwrap_or(false);
                        tracing::trace!(worker = id, ok, "worker.owner.stopped");
                        if let Some(parent) = completed.upgrade() {
                            let _ = parent.send(Delivery::worker(ticket, generation, id, ok));
                        }
                    });
                if let Ok(thread) = thread {
                    state
                        .resources
                        .insert(ticket, Ticket::Worker(child.clone()));
                    state.workers.insert(
                        id,
                        WorkerOwner {
                            owner: child,
                            thread,
                        },
                    );
                    return;
                }
            }
            drop(state);
            tracing::debug!(worker = id, ticket, generation, "worker.start.failed");
            if let Some(sender) = notify.upgrade() {
                let _ = sender.send(Delivery::worker(ticket, generation, id, false));
            }
        };
        if is_module {
            loaded(Some((url, Vec::new())));
            return true;
        }
        if let Some(source) = source {
            loaded(Some((url, source)));
            return true;
        }
        let Ok(policy) = FetchOptions::new(&referrer, "same-origin", &credentials, "follow") else {
            return false;
        };
        let request = Request {
            url,
            method: "GET".into(),
            headers: vec![("sec-fetch-dest".into(), "worker".into())],
            ..Request::default()
        };
        settings.network.as_ref().is_some_and(|network| {
            network
                .submit_fetch(request, policy, deadline, cancel, move |result| {
                    loaded(result.ok().and_then(|fetch| script(fetch.response)));
                })
                .is_ok()
        })
    }
}

fn script(response: Response) -> Option<(String, Vec<u8>)> {
    if !(200..300).contains(&response.status) {
        return None;
    }
    if let Some((_, mime)) = response
        .headers
        .iter()
        .find(|(key, _)| key == "content-type")
    {
        let essence = mime.split(|&b| b == b';').next()?.trim_ascii();
        if !matches!(
            essence.to_ascii_lowercase().as_slice(),
            b"application/javascript"
                | b"text/javascript"
                | b"text/ecmascript"
                | b"application/ecmascript"
                | b"application/x-javascript"
                | b"application/x-ecmascript"
                | b"text/x-javascript"
                | b"text/x-ecmascript"
                | b"text/jscript"
                | b"text/livescript"
                | b"text/javascript1.0"
                | b"text/javascript1.1"
                | b"text/javascript1.2"
                | b"text/javascript1.3"
                | b"text/javascript1.4"
                | b"text/javascript1.5"
        ) {
            return None;
        }
    }
    Some((response.url, response.body))
}

// Never block navigate/terminate on another owner. Only the shutdown path
// joins remaining threads, after revoking every active entry and interrupt.
pub(super) struct Children<'a>(pub &'a Shared);
impl Drop for Children<'_> {
    fn drop(&mut self) {
        State::stop(self.0);
        let workers = std::mem::take(&mut self.0.lock().unwrap().workers);
        for worker in workers.into_values() {
            State::stop(&worker.owner);
            let _ = worker.thread.join();
        }
    }
}
