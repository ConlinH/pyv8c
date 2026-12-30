//! Only the owner runs engine code. Claim and disarm the interrupt under the
//! submission lock, including on unwind. Notify subscribers after unlocking.
use super::{
    Condition, Error, Job, Message, OperationId, Session, Settings, Shared, State, Work, resources,
};
#[cfg(feature = "navigation")]
use super::{Load, LoadState, blank_snapshot};
use crate::{
    engine::{TaskError, TaskWait},
    platform::Clock,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{MutexGuard, mpsc},
    time::{Duration, Instant},
};

pub(super) fn execute<'a, T>(
    shared: &'a Shared,
    mut state: MutexGuard<'a, State>,
    session: &Session,
    id: OperationId,
    run: impl FnOnce() -> T,
) -> (std::thread::Result<T>, MutexGuard<'a, State>) {
    state.active = Some((id, session.interrupt()));
    drop(state);
    let outcome = catch_unwind(AssertUnwindSafe(run));
    session.recycle_extensions();
    let mut state = shared.lock().unwrap();
    state.active = None;
    session.reset();
    (outcome, state)
}

pub(super) fn run(
    receive: &mpsc::Receiver<Message>,
    session: &Session,
    shared: &Shared,
    settings: &Settings,
) {
    while let Some(job) = next_job(receive, session, shared, settings) {
        let mut state = shared.lock().unwrap();
        if state.pending.is_none() {
            break;
        }
        if !state.jobs.contains_key(&job.id) {
            continue;
        }
        if job.deadline.is_some_and(|end| end <= Instant::now()) {
            drop(state);
            State::abort(shared, job.id, Error::Timeout);
            continue;
        }
        let ran_script = matches!(job.work, Work::Script(..) | Work::ScriptJson(..));
        // A trace command does not run JS. Claim its recipient before close can
        // intervene, without registering an interrupt for this operation.
        let (outcome, waiting) = if let Work::Trace(command) = job.work {
            let waiting = state.jobs.remove(&job.id);
            drop(state);
            (
                catch_unwind(AssertUnwindSafe(|| {
                    session.trace(&command).map_err(Error::Failed)
                })),
                waiting,
            )
        } else {
            let (outcome, mut state) = execute(shared, state, session, job.id, || match job.work {
                Work::Script(source, filename) => session
                    .evaluate(&source, filename.as_deref().unwrap_or_default())
                    .map_err(Error::Failed),
                Work::ScriptJson(source, filename) => session
                    .evaluate_json(&source, filename.as_deref().unwrap_or_default())
                    .map_err(Error::Failed),
                Work::Trace(_) => unreachable!(),
                Work::Diagnostics(reset) => session.diagnostics(reset).map_err(Error::Failed),
                #[cfg(feature = "navigation")]
                Work::Commit(document, cancel, started, wait_until) => {
                    let (meta, load) = Load::commit(
                        session,
                        job.id,
                        *document,
                        &cancel,
                        started,
                        job.deadline.unwrap(),
                        wait_until,
                    )?;
                    let url = load.url.clone();
                    let pending = (wait_until != LoadState::Commit).then_some(load);
                    let (_, keep) =
                        State::committed(shared, meta, LoadState::Commit, pending, Some(job.id));
                    if !keep {
                        session.cancel_load();
                    }
                    Ok(url)
                }
                #[cfg(feature = "navigation")]
                Work::Replace => {
                    let meta = session
                        .commit_meta(blank_snapshot(), Duration::ZERO)
                        .map_err(Error::Failed)?;
                    let old = shared.lock().unwrap().cancel_navigation();
                    if let Some(old) = old {
                        old.complete(Err(Error::Closed));
                    }
                    let (generation, _) =
                        State::committed(shared, meta, LoadState::Load, None, None);
                    Ok(generation.to_string())
                }
            });
            #[cfg(feature = "navigation")]
            let waiting = if state.current(job.id) {
                // Commit installed the snapshot but the document is still
                // loading. Only TaskWait::Loaded may succeed.
                if state.loading.as_ref().is_some_and(|load| load.id == job.id) {
                    None
                } else {
                    state.navigation = None;
                    state.jobs.remove(&job.id)
                }
            } else {
                state.jobs.remove(&job.id)
            };
            #[cfg(not(feature = "navigation"))]
            let waiting = state.jobs.remove(&job.id);
            (outcome, waiting)
        };
        if let (Some(_), Ok(Err(error))) = (&settings.logs, &outcome) {
            tracing::warn!(
                operation_id = job.id.0,
                error = %error,
                "runtime.host_operation_failed"
            );
        }
        let Ok(result) = outcome else {
            State::stop(shared);
            if let Some(waiting) = waiting {
                waiting.complete(Err(Error::Failed("Page owner panicked".to_owned())));
            }
            break;
        };
        if ran_script
            && matches!(session.task_wait(), TaskWait::Resources)
            && !resources::drain(session, shared, settings)
        {
            State::stop(shared);
            if let Some(waiting) = waiting {
                waiting.complete(Err(Error::Closed));
            }
            break;
        }
        if let Some(waiting) = waiting {
            shared.lock().unwrap().forget_ticket(job.id);
            waiting.complete(if job.deadline.is_some_and(|end| end <= Instant::now()) {
                Err(Error::Timeout)
            } else {
                result
            });
        }
        if ran_script && shared.lock().unwrap().has_waiters() && !check_waiters(session, shared) {
            break;
        }
    }
}

fn check_waiters(session: &Session, shared: &Shared) -> bool {
    if !super::input::advance(session, shared) {
        return false;
    }
    if !check_conditions(session, shared) {
        return false;
    }
    #[cfg(feature = "navigation")]
    if !super::fetch::check(session, shared) {
        return false;
    }
    true
}

fn check_conditions(session: &Session, shared: &Shared) -> bool {
    let entries: Vec<(OperationId, Instant, Condition)> = {
        let state = shared.lock().unwrap();
        if state.pending.is_none() || state.conditions.is_empty() {
            return state.pending.is_some();
        }
        let mut items: Vec<_> = state
            .conditions
            .iter()
            .map(|(&id, waiter)| (id, waiter.deadline, waiter.condition.clone()))
            .collect();
        items.sort_by_key(|(id, _, _)| id.0);
        items
    };
    for (id, deadline, condition) in entries {
        let mut state = shared.lock().unwrap();
        if state.pending.is_none() {
            return false;
        }
        if !state.conditions.contains_key(&id) {
            continue;
        }
        if Instant::now() >= deadline {
            let waiter = state.conditions.remove(&id);
            drop(state);
            if let Some(waiter) = waiter {
                waiter.slot.complete(Err(Error::Timeout));
            }
            continue;
        }
        let (outcome, mut state) = execute(shared, state, session, id, || match &condition {
            Condition::Expression(expr) => session.evaluate_bool(expr),
            Condition::Selector(selector) => session
                .selector_matches(selector)
                .map_err(TaskError::Failed),
        });
        let closed = state.pending.is_none();
        let settled = match outcome {
            Ok(Ok(true)) => Some(Ok(())),
            Ok(Ok(false)) => None,
            Ok(Err(TaskError::Terminated)) if closed => Some(Err(Error::Closed)),
            Ok(Err(TaskError::Terminated)) if Instant::now() >= deadline => {
                Some(Err(Error::Timeout))
            }
            Ok(Err(TaskError::Terminated)) => Some(Err(Error::Failed(
                "JavaScript execution was terminated".into(),
            ))),
            Ok(Err(TaskError::Failed(message))) => Some(Err(Error::Failed(message))),
            Err(_) => {
                drop(state);
                State::stop(shared);
                return false;
            }
        };
        let waiter = if let Some(result) = settled {
            state.conditions.remove(&id).map(|w| (w, result))
        } else if Instant::now() >= deadline {
            state
                .conditions
                .remove(&id)
                .map(|w| (w, Err(Error::Timeout)))
        } else {
            None
        };
        if waiter.is_some() {
            state.forget_ticket(id);
        }
        drop(state);
        if let Some((waiter, result)) = waiter {
            waiter.slot.complete(result);
        }
        if closed {
            return false;
        }
    }
    true
}

// Engine tasks are local to this thread. New host work and shutdown wake the
// existing channel; no helper thread posts engine jobs or stale wakeups.
pub(super) fn next_job(
    receive: &mpsc::Receiver<Message>,
    session: &Session,
    shared: &Shared,
    settings: &Settings,
) -> Option<Job> {
    loop {
        let message = next_message(receive, session, shared, settings)?;
        match message {
            Message::Wake(notice) => {
                // Clear before inspecting the engine. A concurrent publication
                // after this point must enqueue another wake, never get lost.
                notice
                    .pending
                    .store(false, std::sync::atomic::Ordering::Release);
                continue;
            }
            Message::Job(job) => return Some(job),
            Message::CheckConditions | Message::StartInput => {
                if !check_waiters(session, shared) {
                    State::stop(shared);
                    return None;
                }
                continue;
            }
            #[cfg(feature = "navigation")]
            Message::StartPageFetch(id, spec) => {
                if !super::fetch::start(session, shared, id, *spec) {
                    State::stop(shared);
                    return None;
                }
                continue;
            }
            #[cfg(feature = "navigation")]
            Message::CancelPageFetch(id) => {
                if !super::fetch::cancel(session, shared, &settings.clock, id)
                    || !check_waiters(session, shared)
                {
                    State::stop(shared);
                    return None;
                }
                continue;
            }
            #[cfg(feature = "navigation")]
            Message::ScriptCommit(id, document, cancel, started, deadline) => {
                let state = shared.lock().unwrap();
                state.pending.as_ref()?;
                if !state.current(id) {
                    continue;
                }
                let (outcome, state) = execute(shared, state, session, id, || {
                    Load::commit(
                        session,
                        id,
                        *document,
                        &cancel,
                        started,
                        deadline,
                        LoadState::Load,
                    )
                });
                drop(state);
                match outcome {
                    Ok(Ok((meta, load))) => {
                        let (_, keep) =
                            State::committed(shared, meta, LoadState::Commit, Some(load), Some(id));
                        if !keep {
                            session.cancel_load();
                        }
                    }
                    Ok(Err(error)) => {
                        State::abort(shared, id, error);
                    }
                    Err(_) => {
                        State::stop(shared);
                        return None;
                    }
                }
                continue;
            }
            #[cfg(feature = "navigation")]
            Message::CancelLoad(id) => {
                let mut state = shared.lock().unwrap();
                if state.loading.as_ref().is_some_and(|load| load.id == id) {
                    state.loading = None;
                    drop(state);
                    session.cancel_load();
                }
            }
            #[cfg(feature = "navigation")]
            Message::Resource(delivery) => {
                if !delivery.finish(session, shared) {
                    State::stop(shared);
                    return None;
                }
            }
        }
    }
}

fn next_message(
    receive: &mpsc::Receiver<Message>,
    session: &Session,
    shared: &Shared,
    settings: &Settings,
) -> Option<Message> {
    let mut ran_task = false;
    loop {
        let input_wait = shared.lock().unwrap().input.next_wait();
        let delay = match session.task_wait() {
            TaskWait::Exit => return None,
            TaskWait::Idle => {
                if input_wait == Some(Duration::ZERO) {
                    if !check_waiters(session, shared) {
                        State::stop(shared);
                        return None;
                    }
                    continue;
                }
                if !shared.lock().unwrap().conditions.is_empty() || input_wait.is_some() {
                    let wait = input_wait
                        .unwrap_or(Duration::from_millis(10))
                        .min(Duration::from_millis(10));
                    match receive.recv_timeout(wait) {
                        Ok(job) => return Some(job),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if !check_waiters(session, shared) {
                                State::stop(shared);
                                return None;
                            }
                            continue;
                        }
                    }
                }
                return receive.recv().ok();
            }
            #[cfg(feature = "navigation")]
            TaskWait::DomContentLoaded => {
                State::advance_load_state(shared, LoadState::DomContentLoaded);
                if shared.lock().unwrap().has_waiters() && !check_waiters(session, shared) {
                    State::stop(shared);
                    return None;
                }
                continue;
            }
            #[cfg(feature = "navigation")]
            TaskWait::Loaded => {
                State::advance_load_state(shared, LoadState::Load);
                if shared.lock().unwrap().has_waiters() && !check_waiters(session, shared) {
                    State::stop(shared);
                    return None;
                }
                continue;
            }
            TaskWait::Resources => {
                if !resources::drain(session, shared, settings) {
                    State::stop(shared);
                    return None;
                }
                continue;
            }
            TaskWait::Deadline(delay) => delay,
        };
        if input_wait == Some(Duration::ZERO) {
            if !check_waiters(session, shared) {
                State::stop(shared);
                return None;
            }
            continue;
        }
        let has_waiters = !shared.lock().unwrap().conditions.is_empty();
        let mut wait = if has_waiters {
            delay.min(Duration::from_millis(10))
        } else {
            delay
        };
        if let Some(iw) = input_wait {
            wait = wait.min(iw);
        }
        if !wait.is_zero() {
            match receive.recv_timeout(wait) {
                Ok(job) => return Some(job),
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if (has_waiters || input_wait.is_some()) && !check_waiters(session, shared) {
                        State::stop(shared);
                        return None;
                    }
                    continue; // Recheck the engine clock.
                }
            }
        }
        // After each host command a ready task gets first turn, then offer
        // the channel a turn before selecting another ready task.
        if ran_task {
            match receive.try_recv() {
                Ok(job) => return Some(job),
                Err(mpsc::TryRecvError::Disconnected) => return None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if !run_task(
            session,
            shared,
            &settings.clock,
            settings.logs.is_some(),
            None,
        ) {
            State::stop(shared);
            return None;
        }
        if shared.lock().unwrap().has_waiters() && !check_waiters(session, shared) {
            State::stop(shared);
            return None;
        }
        ran_task = true;
    }
}

pub(super) fn run_task(
    session: &Session,
    shared: &Shared,
    clock: &Clock,
    logs_present: bool,
    entry: Option<(&[u8], &str)>,
) -> bool {
    let mut state = shared.lock().unwrap();
    #[cfg(feature = "navigation")]
    let loading = state.loading.as_ref().map(|load| (load.id, load.deadline));
    #[cfg(not(feature = "navigation"))]
    let loading: Option<(OperationId, Instant)> = None;
    let (id, deadline, watch) = if let Some((id, deadline)) = loading {
        // Never start JS after cancellation, even when the wakeup is queued
        // behind a delivery. Reuse goto's or script navigation's active ticket.
        if !state.current(id) {
            return true;
        }
        if Instant::now() >= deadline {
            drop(state);
            State::abort(shared, id, Error::Timeout);
            return true;
        }
        (id, deadline, None)
    } else {
        let deadline = Instant::now() + Duration::from_secs(30);
        let Ok(id) = state.ticket() else { return false };
        let Ok(watch) = State::watch(shared, clock, id, deadline, |shared, id| {
            shared.lock().unwrap().interrupt(id);
        }) else {
            return false;
        };
        (id, deadline, Some(watch))
    };
    let (result, state) = execute(shared, state, session, id, || session.run_task(entry));
    let closed = state.pending.is_none();
    drop(state);
    drop(watch);
    if loading.is_none() {
        shared.lock().unwrap().forget_ticket(id);
    }
    let message = match result {
        Ok(Ok(())) => return !closed,
        Ok(Err(TaskError::Terminated)) if closed => return false,
        Ok(Err(TaskError::Terminated)) if loading.is_some() => {
            let cause = if Instant::now() >= deadline {
                Error::Timeout
            } else {
                Error::Failed("JavaScript execution was terminated".into())
            };
            State::abort(shared, id, cause);
            return true;
        }
        Ok(Err(TaskError::Terminated)) if Instant::now() >= deadline => "callback timed out",
        Ok(Err(TaskError::Terminated)) => "JavaScript execution was terminated",
        Ok(Err(TaskError::Failed(ref error))) => error,
        Err(_) => return false,
    };
    if logs_present {
        tracing::warn!(
            operation_id = id.0,
            during_navigation = loading.is_some(),
            error = message,
            "runtime.task_failed"
        );
    } else {
        use std::io::Write;
        let _ = writeln!(std::io::stderr().lock(), "pyv8c task: {message}");
    }
    !closed && entry.is_none()
}
