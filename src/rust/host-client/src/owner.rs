//! One page or dedicated worker owner. The active interrupt is published and retired under the
//! same lock as submission/close. Never hold that lock across V8 or I/O.
mod execution;
#[cfg(feature = "navigation")]
mod fetch;
mod input;
#[cfg(feature = "navigation")]
mod navigation;
mod resources;
mod tickets;
#[cfg(feature = "navigation")]
mod worker;

#[cfg(feature = "navigation")]
pub use fetch::{PageFetchBody, PageFetchSpec};
pub use input::{InputSpec, MouseButton};

use crate::{
    Override,
    engine::{Interrupt, Session},
    in_callback,
    logging::LogContext,
    operation::{Operation, OperationId, Slot},
    platform::{Clock, Watch},
};
#[cfg(feature = "navigation")]
use navigation::Load;
#[cfg(feature = "navigation")]
use pyv8c_core::{Cancel, Document, Request, Response, Session as Network};
#[cfg(not(feature = "navigation"))]
type Network = std::convert::Infallible;
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::CString,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tickets::TicketRegistry;

thread_local! {
    static OWNER_STOPPED: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

pub(crate) fn is_owner_stopped() -> bool {
    OWNER_STOPPED.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    })
}

pub(crate) struct OwnerStoppedGuard(Option<Arc<AtomicBool>>);
impl OwnerStoppedGuard {
    pub(crate) fn install(flag: Arc<AtomicBool>) -> Self {
        let prev = OWNER_STOPPED.with(|slot| slot.borrow_mut().replace(flag));
        Self(prev)
    }
}
impl Drop for OwnerStoppedGuard {
    fn drop(&mut self) {
        OWNER_STOPPED.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoadState {
    #[default]
    Commit,
    DomContentLoaded,
    Load,
}

#[derive(Debug, Clone)]
pub enum Error {
    Closed,
    StaleDocument,
    Timeout,
    Failed(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("owner is closed"),
            Self::StaleDocument => f.write_str("document is stale"),
            Self::Timeout => f.write_str("operation timed out"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for Error {}
type Reply = Result<String, Error>;
type Shared = Arc<Mutex<State>>;
// A wake from another Isolate never owns the channel. Removing pending on
// shutdown still disconnects an idle receiver even with live endpoints.
#[derive(Default)]
struct Notice {
    owner: std::sync::OnceLock<thread::ThreadId>,
    pending: std::sync::atomic::AtomicBool,
}
pub(crate) struct Wake(std::sync::Weak<mpsc::Sender<Message>>, Arc<Notice>);
impl Wake {
    pub(crate) fn bind(&self) {
        self.1
            .owner
            .set(thread::current().id())
            .expect("owner already bound");
    }
    pub(crate) fn send(&self) {
        use std::sync::atomic::Ordering;
        // Synchronous engine work cannot be asleep on its owner channel. The
        // next task query sees the work without a self-message or extra query.
        if self.1.owner.get() == Some(&thread::current().id()) {
            return;
        }
        if let Some(sender) = self.0.upgrade()
            && !self.1.pending.swap(true, Ordering::AcqRel)
            && sender.send(Message::Wake(self.1.clone())).is_err()
        {
            self.1.pending.store(false, Ordering::Release);
        }
    }
}

#[derive(Clone)]
struct Settings {
    clock: Clock,
    idl: Arc<[u8]>,
    environment: Option<CString>,
    #[cfg(feature = "navigation")]
    network: Option<Network>,
    profile_state: Option<Arc<crate::ProfileState>>,
    pub(crate) logs: Option<Arc<LogContext>>,
}

enum Message {
    Wake(Arc<Notice>),
    Job(Job),
    CheckConditions,
    StartInput,
    #[cfg(feature = "navigation")]
    // Keep the command channel compact: response metadata must not enlarge
    // every script job's slot. The payload is already detached and movable.
    Resource(Box<resources::Delivery>),
    #[cfg(feature = "navigation")]
    CancelLoad(OperationId),
    #[cfg(feature = "navigation")]
    ScriptCommit(OperationId, Box<Document>, Cancel, Instant, Instant),
    #[cfg(feature = "navigation")]
    StartPageFetch(OperationId, Box<fetch::PageFetchSpec>),
    #[cfg(feature = "navigation")]
    CancelPageFetch(OperationId),
}
struct Job {
    id: OperationId,
    work: Work,
    deadline: Option<Instant>,
}
enum Work {
    Script(String, Option<String>),
    ScriptJson(String, Option<String>),
    Diagnostics(bool),
    Trace(String),
    #[cfg(feature = "navigation")]
    Commit(Box<Document>, Cancel, Instant, LoadState),
    #[cfg(feature = "navigation")]
    Replace,
}
#[derive(Clone)]
enum Condition {
    Expression(String),
    Selector(String),
}
struct ConditionWaiter {
    condition: Condition,
    deadline: Instant,
    slot: Arc<Slot<()>>,
    _watch: Option<Watch>,
}
#[cfg(feature = "navigation")]
struct LoadWaiter {
    target: LoadState,
    slot: Arc<Slot<()>>,
    _watch: Option<Watch>,
}
struct Waiting {
    reply: ReplyTarget,
    _watch: Option<Watch>,
}
enum ReplyTarget {
    Shared(Arc<Slot<String>>),
    // Private synchronous calls have exactly one consumer. Moving the result
    // avoids cloning a possibly large String and allocating subscriber state.
    Exclusive(mpsc::SyncSender<Reply>),
}
impl Waiting {
    fn complete(self, result: Reply) {
        match self.reply {
            ReplyTarget::Shared(slot) => slot.complete(result),
            ReplyTarget::Exclusive(sender) => {
                // This Waiting is consumed once, so the one-entry channel can
                // never be full. A timed-out caller may already have left.
                let _ = sender.send(result);
            }
        }
    }
}
#[cfg(feature = "navigation")]
struct RequestTicket {
    cancel: Cancel,
    deadline: Instant,
    slot: Arc<Slot<Response>>,
}
#[cfg(feature = "navigation")]
impl RequestTicket {
    fn finish(self, result: Result<Response, Error>) {
        self.slot.complete(if Instant::now() >= self.deadline {
            Err(Error::Timeout)
        } else {
            result
        });
    }
    fn retire(requests: HashMap<OperationId, Self>, error: Error) {
        // Stop every transport before notifying even the first subscriber.
        for request in requests.values() {
            request.cancel.cancel();
        }
        for request in requests.into_values() {
            request.finish(Err(error.clone()));
        }
    }
}
#[cfg(feature = "navigation")]
pub(super) struct WorkerOwner {
    pub owner: Shared,
    pub thread: JoinHandle<()>,
}
pub(crate) struct State {
    pending: Option<Arc<mpsc::Sender<Message>>>,
    stopped: Arc<AtomicBool>,
    active: Option<(OperationId, Interrupt)>,
    tickets: TicketRegistry,
    jobs: HashMap<OperationId, Waiting>,
    conditions: HashMap<OperationId, ConditionWaiter>,
    input: input::InputState,
    url: String,
    origin: String,
    #[cfg(feature = "navigation")]
    load_state: LoadState,
    #[cfg(feature = "navigation")]
    load_waiters: HashMap<OperationId, LoadWaiter>,
    #[cfg(feature = "navigation")]
    navigation: Option<(OperationId, Cancel)>,
    #[cfg(feature = "navigation")]
    loading: Option<Load>,
    #[cfg(feature = "navigation")]
    requests: HashMap<OperationId, RequestTicket>,
    #[cfg(feature = "navigation")]
    page_fetches: HashMap<OperationId, fetch::PageFetchWaiter>,
    #[cfg(feature = "navigation")]
    generation: u64,
    #[cfg(feature = "navigation")]
    resources: HashMap<u64, resources::Ticket>,
    #[cfg(feature = "navigation")]
    workers: HashMap<u64, WorkerOwner>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            pending: None,
            stopped: Arc::new(AtomicBool::new(false)),
            active: None,
            tickets: TicketRegistry::default(),
            jobs: HashMap::new(),
            conditions: HashMap::new(),
            input: input::InputState::default(),
            url: String::new(),
            origin: String::new(),
            #[cfg(feature = "navigation")]
            load_state: LoadState::default(),
            #[cfg(feature = "navigation")]
            load_waiters: HashMap::new(),
            #[cfg(feature = "navigation")]
            navigation: None,
            #[cfg(feature = "navigation")]
            loading: None,
            #[cfg(feature = "navigation")]
            requests: HashMap::new(),
            #[cfg(feature = "navigation")]
            page_fetches: HashMap::new(),
            #[cfg(feature = "navigation")]
            generation: 0,
            #[cfg(feature = "navigation")]
            resources: HashMap::new(),
            #[cfg(feature = "navigation")]
            workers: HashMap::new(),
        }
    }
}
impl State {
    fn has_waiters(&self) -> bool {
        #[cfg(feature = "navigation")]
        {
            !self.conditions.is_empty() || !self.page_fetches.is_empty() || self.input.has_pending()
        }
        #[cfg(not(feature = "navigation"))]
        {
            !self.conditions.is_empty() || self.input.has_pending()
        }
    }
    fn send_job(&self, job: Job) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|send| send.send(Message::Job(job)).is_ok())
    }
    fn channel() -> (Shared, mpsc::Receiver<Message>, Wake) {
        let (sender, receive) = mpsc::channel();
        let pending = Arc::new(sender);
        let wake = Wake(Arc::downgrade(&pending), Arc::default());
        let state = Arc::new(Mutex::new(Self {
            pending: Some(pending),
            url: "about:blank".into(),
            origin: "null".into(),
            #[cfg(feature = "navigation")]
            load_state: LoadState::Load,
            #[cfg(feature = "navigation")]
            generation: 1,
            ..Self::default()
        }));
        (state, receive, wake)
    }
    #[cfg(feature = "navigation")]
    fn committed(
        shared: &Shared,
        meta: crate::engine::DocumentMeta,
        load_state: LoadState,
        load: Option<Load>,
        navigation_id: Option<OperationId>,
    ) -> (u64, bool) {
        // Only a successful engine commit retires the previous document.
        // A request either wins the race to deliver, or is removed here.
        let mut state = shared.lock().unwrap();
        state.url = meta.url;
        state.origin = meta.origin;
        state.load_state = load_state;
        let keep = navigation_id.is_none_or(|id| state.current(id));
        state.loading = if keep { load } else { None };
        state.generation += 1;
        let generation = state.generation;
        state.retire_resources();
        let stale = std::mem::take(&mut state.requests);
        let stale_fetches = std::mem::take(&mut state.page_fetches);
        let stale_waiters = std::mem::take(&mut state.load_waiters);
        let stale_conditions = std::mem::take(&mut state.conditions);
        for id in stale
            .keys()
            .chain(stale_fetches.keys())
            .chain(stale_waiters.keys())
            .chain(stale_conditions.keys())
        {
            state.tickets.forget(*id);
        }
        let stale_inputs = state.input.retire_all();
        drop(state);
        RequestTicket::retire(stale, Error::StaleDocument);
        for waiter in stale_fetches.into_values() {
            waiter.slot.complete(Err(Error::StaleDocument));
        }
        for waiter in stale_waiters.into_values() {
            waiter.slot.complete(Err(Error::StaleDocument));
        }
        for waiter in stale_conditions.into_values() {
            waiter.slot.complete(Err(Error::StaleDocument));
        }
        for gesture in stale_inputs {
            gesture.slot.complete(Err(Error::StaleDocument));
        }
        (generation, keep)
    }
    fn ticket(&mut self) -> Result<OperationId, Error> {
        if in_callback() {
            return Err(Error::Failed(
                "Cannot synchronously reenter an owner callback".into(),
            ));
        }
        if self.pending.is_none() {
            return Err(Error::Closed);
        }
        self.tickets.issue()
    }
    pub(super) fn forget_ticket(&mut self, id: OperationId) {
        self.tickets.forget(id);
    }
    // Dropping a Watch unarms it, but an expiration can already be in
    // flight. The callback must validate the ticket under the owner lock.
    fn watch(
        shared: &Shared,
        clock: &Clock,
        id: OperationId,
        end: Instant,
        expire: fn(&Shared, OperationId),
    ) -> Result<Watch, Error> {
        let weak = Arc::downgrade(shared);
        let key = (end, weak.as_ptr() as usize, id.0);
        clock
            .watch(key, move || {
                if let Some(shared) = weak.upgrade() {
                    expire(&shared, id);
                }
            })
            .ok_or(Error::Closed)
    }
    fn interrupt(&self, ticket: OperationId) {
        if let Some((id, engine)) = &self.active
            && *id == ticket
        {
            engine.terminate();
        }
    }
    #[cfg(feature = "navigation")]
    fn wake_cancel(&self, id: OperationId) {
        if let Some(sender) = &self.pending {
            let _ = sender.send(Message::CancelLoad(id));
        }
    }
    #[cfg(feature = "navigation")]
    fn cancel_navigation(&mut self) -> Option<Waiting> {
        let (ticket, cancel) = self.navigation.take()?;
        cancel.cancel();
        self.interrupt(ticket);
        if self.loading.as_ref().is_some_and(|load| load.id == ticket) {
            self.wake_cancel(ticket);
        }
        self.jobs.remove(&ticket)
    }
    #[cfg(feature = "navigation")]
    fn advance_load_state(shared: &Shared, reached: LoadState) {
        let mut state = shared.lock().unwrap();
        if reached > state.load_state {
            state.load_state = reached;
        }
        let current_state = state.load_state;
        let ready_waiters: Vec<_> = state
            .load_waiters
            .extract_if(|_, waiter| waiter.target <= current_state)
            .map(|(_, waiter)| waiter)
            .collect();
        let finished = if state
            .loading
            .as_ref()
            .is_some_and(|load| load.wait_until <= current_state)
        {
            let load = state.loading.take().unwrap();
            if state.current(load.id) {
                state.navigation = None;
                let waiting = state.jobs.remove(&load.id);
                Some((load, waiting))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((load, _)) = &finished {
            state.tickets.forget(load.id);
        }
        drop(state);
        for waiter in ready_waiters {
            waiter.slot.complete(Ok(()));
        }
        if let Some((load, waiting)) = finished {
            let timed_out = Instant::now() >= load.deadline;
            tracing::debug!(operation_id = load.id.0, timed_out, "navigation.finished");
            if let Some(waiting) = waiting {
                waiting.complete(if timed_out {
                    Err(Error::Timeout)
                } else {
                    Ok(load.url)
                });
            }
        }
    }
    #[cfg(feature = "navigation")]
    fn current(&self, id: OperationId) -> bool {
        self.navigation
            .as_ref()
            .is_some_and(|(active, _)| *active == id)
    }
    pub(crate) fn abort(shared: &Shared, id: OperationId, error: Error) {
        let mut state = shared.lock().unwrap();
        state.tickets.forget(id);
        if let Some(waiter) = state.conditions.remove(&id) {
            state.interrupt(id);
            drop(state);
            return waiter.slot.complete(Err(error));
        }
        if let Some(gesture) = state.input.remove(id) {
            state.interrupt(id);
            drop(state);
            return gesture.slot.complete(Err(error));
        }
        #[cfg(feature = "navigation")]
        if let Some(waiter) = state.page_fetches.remove(&id) {
            state.interrupt(id);
            if let Some(sender) = &state.pending {
                let _ = sender.send(Message::CancelPageFetch(id));
            }
            drop(state);
            return waiter.slot.complete(Err(error));
        }
        #[cfg(feature = "navigation")]
        if let Some(waiter) = state.load_waiters.remove(&id) {
            drop(state);
            return waiter.slot.complete(Err(error));
        }
        #[cfg(feature = "navigation")]
        if let Some(ticket) = state.requests.remove(&id) {
            drop(state);
            ticket.cancel.cancel();
            return ticket.finish(Err(error));
        }
        #[cfg(feature = "navigation")]
        if state.current(id) {
            let pending = state.cancel_navigation();
            drop(state);
            if let Some(waiting) = pending {
                waiting.complete(Err(error));
            }
            return;
        }
        if let Some(pending) = state.jobs.remove(&id) {
            state.interrupt(id);
            drop(state);
            pending.complete(Err(error));
        }
    }
    fn stop(shared: &Shared) {
        let mut state = shared.lock().unwrap();
        if state.pending.take().is_none() {
            return;
        }
        state.stopped.store(true, Ordering::Release);
        state.tickets.clear();
        #[cfg(feature = "navigation")]
        if let Some((_, cancel)) = state.navigation.take() {
            cancel.cancel();
        }
        if let Some((_, engine)) = &state.active {
            engine.terminate();
        }
        let jobs = std::mem::take(&mut state.jobs);
        let conditions = std::mem::take(&mut state.conditions);
        let inputs = state.input.retire_all();
        #[cfg(feature = "navigation")]
        let (requests, page_fetches, resources, load_waiters) = {
            let requests = std::mem::take(&mut state.requests);
            let page_fetches = std::mem::take(&mut state.page_fetches);
            let resources = std::mem::take(&mut state.resources)
                .into_values()
                .collect::<Vec<_>>();
            let load_waiters = std::mem::take(&mut state.load_waiters);
            (requests, page_fetches, resources, load_waiters)
        };
        drop(state);
        #[cfg(feature = "navigation")]
        RequestTicket::retire(requests, Error::Closed);
        #[cfg(feature = "navigation")]
        for waiter in page_fetches.into_values() {
            waiter.slot.complete(Err(Error::Closed));
        }
        #[cfg(feature = "navigation")]
        for waiter in load_waiters.into_values() {
            waiter.slot.complete(Err(Error::Closed));
        }
        for waiter in conditions.into_values() {
            waiter.slot.complete(Err(Error::Closed));
        }
        for gesture in inputs {
            gesture.slot.complete(Err(Error::Closed));
        }
        #[cfg(feature = "navigation")]
        for resource in resources {
            resource.cancel();
        }
        for waiting in jobs.into_values() {
            waiting.complete(Err(Error::Closed));
        }
    }
}

// Created before Session so it signals only after all engine handles are dropped.
struct Finished(Arc<Slot<()>>);
impl Drop for Finished {
    fn drop(&mut self) {
        self.0.complete(Ok(()));
    }
}

pub struct Owner {
    state: Shared,
    logs: Option<Arc<LogContext>>,
    #[cfg(feature = "navigation")]
    network: Network,
    thread: Mutex<Result<Option<JoinHandle<()>>, String>>,
    stopped: Arc<Slot<()>>,
    clock: Clock,
}
impl Owner {
    pub fn start(
        idl: Arc<[u8]>,
        environment: Option<CString>,
        overrides: Vec<Override>,
        trace: Option<String>,
        network: Option<Network>,
        profile_state: Option<Arc<crate::ProfileState>>,
        logs: Option<Arc<LogContext>>,
    ) -> Result<Self, String> {
        if in_callback() {
            return Err("Cannot start a page from an owner callback".into());
        }
        #[cfg(feature = "navigation")]
        let profile = network.clone().ok_or("Missing Profile network")?;
        #[cfg(not(feature = "navigation"))]
        let _ = &network;
        #[cfg(feature = "navigation")]
        let owner_network = network.clone();
        let clock = Clock::get()?;
        let settings = Settings {
            clock: clock.clone(),
            idl,
            environment,
            #[cfg(feature = "navigation")]
            network: owner_network,
            profile_state: profile_state.clone(),
            logs,
        };
        let owner_logs = settings.logs.clone();
        let stopped = Slot::new();
        let signal = stopped.clone();
        let (state, receive, wake) = State::channel();
        let shared = Arc::clone(&state);
        let (ready, result) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("pyv8c-page".into())
            .spawn(move || {
                let dispatch = settings.logs.as_ref().map(|logs| logs.dispatch());
                let _tracing = dispatch.as_ref().map(tracing::dispatcher::set_default);
                let _done = Finished(signal);
                #[cfg(feature = "navigation")]
                let _children = worker::Children(&shared);
                let session = match Session::open(
                    &settings.idl,
                    settings.environment.as_deref(),
                    overrides,
                    None,
                    wake,
                    profile_state,
                    settings.logs.clone(),
                ) {
                    Ok(session) => session,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                // Deep probes belong to the templates of the first Realm,
                // even when collection starts disabled.
                if let Some(command) = trace
                    && let Err(error) = session.trace(&command)
                {
                    let _ = ready.send(Err(error));
                    return;
                }
                #[cfg(feature = "navigation")]
                match session.commit_meta(blank_snapshot(), Duration::ZERO) {
                    Ok(meta) => {
                        let mut state = shared.lock().unwrap();
                        state.url = meta.url;
                        state.origin = meta.origin;
                        state.load_state = LoadState::Load;
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                }
                if ready.send(Ok(())).is_err() {
                    return;
                }
                tracing::trace!(target: "pyv8c.runtime", "page.owner.started");
                execution::run(&receive, &session, &shared, &settings);
                drop(session);
                tracing::trace!(target: "pyv8c.runtime", "page.owner.stopped");
                // Closing interrupts active JS first. Only the owner may drain
                // the session, before its destruction and the stopped signal.
            })
            .map_err(|e| e.to_string())?;
        let owner = Self {
            state,
            logs: owner_logs,
            #[cfg(feature = "navigation")]
            network: profile,
            thread: Mutex::new(Ok(Some(thread))),
            clock,
            stopped,
        };
        result.recv().map_err(|e| e.to_string())??;
        Ok(owner)
    }
    pub fn url(&self) -> String {
        self.state.lock().unwrap().url.clone()
    }
    pub fn origin(&self) -> String {
        self.state.lock().unwrap().origin.clone()
    }
    #[cfg(feature = "navigation")]
    pub fn wait_for_load_state(&self, target: LoadState, deadline: Instant) -> Result<(), Error> {
        self.submit_load_state(target, deadline)?
            .result_ref(None)
            .copied()
    }
    #[cfg(feature = "navigation")]
    pub fn submit_load_state(
        &self,
        target: LoadState,
        deadline: Instant,
    ) -> Result<Operation<()>, Error> {
        let mut state = self.state.lock().unwrap();
        let id = state.ticket()?;
        let slot = Slot::new();
        if state.load_state >= target {
            drop(state);
            slot.complete(Ok(()));
            return Ok(Operation {
                id,
                state: Arc::downgrade(&self.state),
                slot,
            });
        }
        let watch = State::watch(&self.state, &self.clock, id, deadline, |shared, id| {
            State::abort(shared, id, Error::Timeout)
        })?;
        state.load_waiters.insert(
            id,
            LoadWaiter {
                target,
                slot: slot.clone(),
                _watch: Some(watch),
            },
        );
        Ok(Operation {
            id,
            state: Arc::downgrade(&self.state),
            slot,
        })
    }
    pub fn evaluate_json(
        &self,
        source: String,
        deadline: Option<Instant>,
        filename: Option<String>,
    ) -> Reply {
        self.call(Work::ScriptJson(source, filename), deadline)
    }
    pub fn submit_json(
        &self,
        source: String,
        deadline: Option<Instant>,
        filename: Option<String>,
    ) -> Result<Operation, Error> {
        self.enqueue(Work::ScriptJson(source, filename), deadline, true)
    }
    pub fn wait_for(&self, expression: String, deadline: Instant) -> Result<(), Error> {
        self.submit_wait_for(expression, deadline)?
            .result_ref(None)
            .copied()
    }
    pub fn submit_wait_for(
        &self,
        expression: String,
        deadline: Instant,
    ) -> Result<Operation<()>, Error> {
        self.submit_condition(Condition::Expression(expression), deadline)
    }
    pub fn wait_for_selector(&self, selector: String, deadline: Instant) -> Result<(), Error> {
        self.submit_wait_for_selector(selector, deadline)?
            .result_ref(None)
            .copied()
    }
    pub fn submit_wait_for_selector(
        &self,
        selector: String,
        deadline: Instant,
    ) -> Result<Operation<()>, Error> {
        self.submit_condition(Condition::Selector(selector), deadline)
    }
    fn submit_condition(
        &self,
        condition: Condition,
        deadline: Instant,
    ) -> Result<Operation<()>, Error> {
        let mut state = self.state.lock().unwrap();
        let id = state.ticket()?;
        let watch = State::watch(&self.state, &self.clock, id, deadline, |shared, id| {
            State::abort(shared, id, Error::Timeout)
        })?;
        let slot = Slot::new();
        state.conditions.insert(
            id,
            ConditionWaiter {
                condition,
                deadline,
                slot: slot.clone(),
                _watch: Some(watch),
            },
        );
        let sent = state
            .pending
            .as_ref()
            .is_some_and(|send| send.send(Message::CheckConditions).is_ok());
        drop(state);
        if !sent {
            State::abort(&self.state, id, Error::Closed);
            return Err(Error::Closed);
        }
        Ok(Operation {
            id,
            state: Arc::downgrade(&self.state),
            slot,
        })
    }
    pub fn evaluate(
        &self,
        source: String,
        deadline: Option<Instant>,
        filename: Option<String>,
    ) -> Reply {
        self.call(Work::Script(source, filename), deadline)
    }
    pub fn submit(
        &self,
        source: String,
        deadline: Option<Instant>,
        filename: Option<String>,
    ) -> Result<Operation, Error> {
        self.enqueue(Work::Script(source, filename), deadline, true)
    }
    pub fn trace(&self, command: String) -> Reply {
        self.call(Work::Trace(command), None)
    }
    pub fn submit_trace(&self, command: String) -> Result<Operation, Error> {
        self.enqueue(Work::Trace(command), None, false)
    }
    pub fn diagnostics(&self, reset: bool) -> Reply {
        self.call(Work::Diagnostics(reset), None)
    }
    #[cfg(feature = "navigation")]
    pub fn replace_document(&self) -> Result<u64, Error> {
        self.call(Work::Replace, None)?
            .parse()
            .map_err(|_| Error::Failed("Invalid document generation".to_owned()))
    }
    #[cfg(feature = "navigation")]
    pub fn submit_request(
        &self,
        request: Request,
        deadline: Instant,
    ) -> Result<Operation<Response>, Error> {
        let cancel = Cancel::new();
        let slot = Slot::new();
        let id = {
            let mut state = self.state.lock().unwrap();
            let id = state.ticket()?;
            state.requests.insert(
                id,
                RequestTicket {
                    cancel: cancel.clone(),
                    deadline,
                    slot: slot.clone(),
                },
            );
            id
        };
        let weak = Arc::downgrade(&self.state);
        let result = self
            .network
            .submit(request, deadline, cancel, move |result| {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                let pending = shared.lock().unwrap().requests.remove(&id);
                if let Some(ticket) = pending {
                    ticket.finish(result.map_err(|e| Error::Failed(e.to_string())));
                }
            });
        if let Err(error) = result {
            State::abort(&self.state, id, Error::Failed(error.to_string()));
        }
        Ok(Operation {
            id,
            state: Arc::downgrade(&self.state),
            slot,
        })
    }
    fn log_submission(&self, id: OperationId, accepted: bool) {
        let Some(logs) = &self.logs else { return };
        if !logs.enabled(crate::logging::Level::Trace) {
            return;
        }
        let owner = self
            .thread
            .lock()
            .unwrap()
            .as_ref()
            .ok()
            .and_then(|thread| thread.as_ref())
            .map(|thread| format!("{:?}", thread.thread().id()));
        let fields =
            serde_json::json!({"operation_id":id.0,"accepted":accepted,"owner_thread":owner});
        let event = crate::logging::Event::new(
            crate::logging::Level::Trace,
            "pyv8c.runtime",
            "",
            0,
            "runtime.operation.submitted",
            "runtime.operation.submitted",
            fields
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        let _ = logs.publish_auto(event, Duration::from_secs(30));
    }
    fn call(&self, work: Work, deadline: Option<Instant>) -> Reply {
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut state = self.state.lock().unwrap();
        let id = state.ticket()?;
        state.jobs.insert(
            id,
            Waiting {
                reply: ReplyTarget::Exclusive(sender),
                _watch: None,
            },
        );
        let sent = state.send_job(Job { id, work, deadline });
        drop(state);
        if self
            .logs
            .as_ref()
            .is_some_and(|logs| logs.enabled(crate::logging::Level::Trace))
        {
            self.log_submission(id, sent);
        }
        if !sent {
            State::abort(&self.state, id, Error::Closed);
            return Err(Error::Closed);
        }
        let result = match deadline {
            Some(end) => receiver
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => Error::Timeout,
                    mpsc::RecvTimeoutError::Disconnected => Error::Closed,
                }),
            None => receiver.recv().map_err(|_| Error::Closed),
        }
        .and_then(|result| result);
        if matches!(result, Err(Error::Timeout)) {
            State::abort(&self.state, id, Error::Timeout);
        }
        result
    }
    fn enqueue(
        &self,
        work: Work,
        deadline: Option<Instant>,
        watch: bool,
    ) -> Result<Operation, Error> {
        let mut state = self.state.lock().unwrap();
        let op = self.reserve(&mut state, deadline.filter(|_| watch))?;
        let job = Job {
            id: op.id,
            work,
            deadline,
        };
        let sent = state.send_job(job);
        drop(state);
        if self
            .logs
            .as_ref()
            .is_some_and(|logs| logs.enabled(crate::logging::Level::Trace))
        {
            self.log_submission(op.id, sent);
        }
        if !sent {
            op.cancel();
            return Err(Error::Closed);
        }
        Ok(op)
    }
    fn reserve(&self, state: &mut State, deadline: Option<Instant>) -> Result<Operation, Error> {
        let id = state.ticket()?;
        let timer = deadline
            .map(|end| {
                State::watch(&self.state, &self.clock, id, end, |shared, id| {
                    State::abort(shared, id, Error::Timeout)
                })
            })
            .transpose()?;
        let slot = Slot::new();
        state.jobs.insert(
            id,
            Waiting {
                reply: ReplyTarget::Shared(slot.clone()),
                _watch: timer,
            },
        );
        Ok(Operation {
            id,
            state: Arc::downgrade(&self.state),
            slot,
        })
    }
    pub fn request_close(&self) {
        State::stop(&self.state);
    }
    pub fn close(&self) -> Result<(), String> {
        if in_callback() {
            return Err("Cannot join an owner from its callback".into());
        }
        self.request_close();
        self.stopped
            .wait(Some(Duration::from_secs(5)))
            .map_err(|_| {
                "Page owner has not stopped; a host callback may still be running".to_string()
            })?;
        let mut handle = self.thread.lock().unwrap();
        if let Ok(worker) = &mut *handle
            && let Some(worker) = worker.take()
            && worker.join().is_err()
        {
            *handle = Err("Page owner panicked".into());
        }
        handle.as_ref().map(|_| ()).map_err(Clone::clone)
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.request_close();
        if !in_callback() {
            let _ = self.close();
        }
    }
}

#[cfg(feature = "navigation")]
fn blank_snapshot() -> &'static [u8] {
    static BLANK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BLANK.get_or_init(Document::initial_snapshot)
}

#[cfg(test)]
mod wake_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn owner_work_needs_no_self_wake_and_remote_notices_coalesce() {
        for _ in 0..5 {
            let (state, receive, wake) = State::channel();
            let wake = Arc::new(wake);
            wake.bind();
            for _ in 0..100 {
                wake.send();
            }
            assert!(receive.try_recv().is_err());
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    let wake = wake.clone();
                    thread::spawn(move || {
                        for _ in 0..1000 {
                            wake.send();
                        }
                    })
                })
                .collect();
            for task in threads {
                task.join().unwrap();
            }
            let Message::Wake(notice) = receive.try_recv().unwrap() else {
                panic!("wrong notice")
            };
            assert!(receive.try_recv().is_err());
            notice.pending.store(false, Ordering::Release);
            let other = wake.clone();
            thread::spawn(move || other.send()).join().unwrap();
            let Message::Wake(notice) = receive.try_recv().unwrap() else {
                panic!("wrong notice")
            };
            notice.pending.store(false, Ordering::Release);
            // Publications race with acknowledge/recheck. Reading the domain
            // after clearing the flag must never miss the final publication.
            let published = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let work = published.clone();
            let other = wake.clone();
            let writer = thread::spawn(move || {
                for i in 1..=5000 {
                    work.store(i, Ordering::Release);
                    other.send();
                }
            });
            let mut observed = 0;
            while observed < 5000 {
                let Message::Wake(notice) = receive.recv_timeout(Duration::from_secs(3)).unwrap()
                else {
                    panic!("wrong notice")
                };
                notice.pending.store(false, Ordering::Release);
                observed = published.load(Ordering::Acquire);
            }
            writer.join().unwrap();
            while receive.try_recv().is_ok() {}
            // The notifier must not keep the actual channel connected on close.
            state.lock().unwrap().pending.take();
            assert!(matches!(
                receive.try_recv(),
                Err(mpsc::TryRecvError::Disconnected)
            ));
            drop(wake);
        }
    }
}
