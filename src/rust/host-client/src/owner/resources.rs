//! Owner-side handoff: only detached bytes, tickets and generation numbers
//! reach the transport. An I/O completion wakes the existing command channel;
//! only the owner may publish it to the engine's task source.
#[cfg(feature = "navigation")]
use super::{Cancel, Instant, Message, State, worker};
use super::{Session, Settings, Shared};
use crate::{engine::ResourceReply, resource_abi as abi};
#[cfg(feature = "navigation")]
use pyv8c_core::{
    DocumentResource, FetchOptions, FetchResponse, Request, SseConnect, SseEvent, WsCommand,
    WsConnect, WsEvent,
};
#[cfg(feature = "navigation")]
use std::{sync::Arc, time::Duration};

#[cfg(feature = "navigation")]
pub(super) enum Ticket {
    Loading(Cancel),
    Worker(Shared),
    WebSocket(pyv8c_core::WsHandle),
    EventSource(pyv8c_core::SseHandle),
}
#[cfg(feature = "navigation")]
impl Ticket {
    pub(super) fn cancel(self) {
        match self {
            Self::Loading(cancel) => cancel.cancel(),
            Self::Worker(owner) => State::stop(&owner),
            Self::WebSocket(handle) => handle.cancel(),
            Self::EventSource(handle) => handle.cancel(),
        }
    }
}

pub(super) fn drain(session: &Session, shared: &Shared, settings: &Settings) -> bool {
    #[cfg(not(feature = "navigation"))]
    let _ = settings;
    let Some(commands) = session.resources() else {
        return false;
    };
    if commands.is_empty() || shared.lock().unwrap().pending.is_none() {
        return false;
    }
    for cmd in commands {
        if cmd.kind == abi::CANCEL {
            #[cfg(feature = "navigation")]
            if let Some(resource) = shared.lock().unwrap().resources.remove(&cmd.ticket) {
                resource.cancel();
            }
            continue;
        }
        if cmd.kind == abi::URL_SYNC {
            shared.lock().unwrap().url = cmd.url;
            continue;
        }
        #[cfg(feature = "navigation")]
        if cmd.kind == abi::NAVIGATE {
            let mode = match cmd.flags {
                abi::NAV_REPLACE => pyv8c_core::HistoryMode::Replace,
                abi::NAV_RELOAD => pyv8c_core::HistoryMode::Reload,
                abi::NAV_TRAVERSE => pyv8c_core::HistoryMode::Traverse,
                _ => pyv8c_core::HistoryMode::Push,
            };
            let target_entry_id = cmd.source.parse::<u64>().unwrap_or(0);
            super::navigation::start_script_navigation(
                shared,
                settings,
                cmd.url,
                cmd.referrer,
                mode,
                target_entry_id,
            );
            continue;
        }
        if cmd.kind == abi::WS_SEND {
            #[cfg(feature = "navigation")]
            {
                let state = shared.lock().unwrap();
                if let Some(Ticket::WebSocket(handle)) = state.resources.get(&cmd.ticket) {
                    let message = if cmd.flags & abi::WS_BINARY_FLAG != 0 {
                        WsCommand::SendBinary(cmd.body)
                    } else {
                        WsCommand::SendText(cmd.body)
                    };
                    let _ = handle.send(message);
                }
            }
            continue;
        }
        if cmd.kind == abi::WS_CLOSE {
            #[cfg(feature = "navigation")]
            {
                let state = shared.lock().unwrap();
                if let Some(Ticket::WebSocket(handle)) = state.resources.get(&cmd.ticket) {
                    let code =
                        (cmd.flags & abi::WS_HAS_CODE_FLAG != 0).then_some(cmd.timeout_ms as u16);
                    let _ = handle.send(WsCommand::Close {
                        code,
                        reason: cmd.source,
                    });
                }
            }
            continue;
        }
        if cmd.kind == abi::WS_CONNECT {
            let ticket = cmd.ticket;
            #[cfg(feature = "navigation")]
            if let Some(net) = &settings.network {
                let cancel = Cancel::new();
                let generation = {
                    let mut state = shared.lock().unwrap();
                    if state.pending.is_none() || state.resources.contains_key(&ticket) {
                        return false;
                    }
                    state
                        .resources
                        .insert(ticket, Ticket::Loading(cancel.clone()));
                    state.generation
                };
                let weak = Arc::downgrade(shared);
                let connect = WsConnect {
                    http_url: cmd.url,
                    origin: cmd.origin,
                    protocols: cmd.headers.into_iter().map(|(_, v)| v).collect(),
                };
                let submitted = net.submit_websocket(connect, cancel, move |event| {
                    let Some(shared) = weak.upgrade() else { return };
                    let (response, keep_ticket) = match event {
                        WsEvent::Open {
                            protocol,
                            extensions,
                        } => (
                            ResourceReply {
                                kind: abi::WS_OPEN,
                                url: protocol,
                                status_text: extensions,
                                ..ResourceReply::status(true, false)
                            },
                            true,
                        ),
                        WsEvent::Text(body) => (
                            ResourceReply {
                                kind: abi::WS_TEXT,
                                body,
                                ..ResourceReply::status(true, false)
                            },
                            true,
                        ),
                        WsEvent::Binary(body) => (
                            ResourceReply {
                                kind: abi::WS_BINARY,
                                body,
                                ..ResourceReply::status(true, false)
                            },
                            true,
                        ),
                        WsEvent::Sent(len) => (
                            ResourceReply {
                                kind: abi::WS_SENT,
                                status_text: len.to_string(),
                                ..ResourceReply::status(true, false)
                            },
                            true,
                        ),
                        WsEvent::Error => (
                            ResourceReply {
                                kind: abi::WS_ERROR,
                                ..ResourceReply::status(false, false)
                            },
                            true,
                        ),
                        WsEvent::Closed {
                            was_clean,
                            code,
                            reason,
                        } => (
                            ResourceReply {
                                kind: abi::WS_CLOSED,
                                status: code,
                                redirected: was_clean,
                                status_text: reason,
                                ..ResourceReply::status(false, false)
                            },
                            false,
                        ),
                    };
                    let delivery = Delivery {
                        id: ticket,
                        generation,
                        worker: None,
                        keep_ticket,
                        response,
                    };
                    let state = shared.lock().unwrap();
                    if state.generation == generation
                        && state.resources.contains_key(&ticket)
                        && let Some(pending) = &state.pending
                    {
                        let _ = pending.send(Message::Resource(Box::new(delivery)));
                    }
                });
                match submitted {
                    Ok(ws_handle) => {
                        let mut state = shared.lock().unwrap();
                        if state.generation == generation && state.resources.contains_key(&ticket) {
                            state.resources.insert(ticket, Ticket::WebSocket(ws_handle));
                        } else {
                            drop(state);
                            ws_handle.cancel();
                        }
                        continue;
                    }
                    Err(_) => {
                        shared.lock().unwrap().resources.remove(&ticket);
                    }
                }
            }
            if !session.resource_complete(
                ticket,
                ResourceReply {
                    kind: abi::WS_ERROR,
                    ..ResourceReply::status(false, false)
                },
            ) || !session.resource_complete(
                ticket,
                ResourceReply {
                    kind: abi::WS_CLOSED,
                    status: 1006,
                    ..ResourceReply::status(false, false)
                },
            ) {
                return false;
            }
            continue;
        }
        if cmd.kind == abi::SSE_CONNECT {
            let ticket = cmd.ticket;
            #[cfg(feature = "navigation")]
            if let Some(net) = &settings.network {
                let cancel = Cancel::new();
                let generation = {
                    let mut state = shared.lock().unwrap();
                    if state.pending.is_none() || state.resources.contains_key(&ticket) {
                        return false;
                    }
                    state
                        .resources
                        .insert(ticket, Ticket::Loading(cancel.clone()));
                    state.generation
                };
                let weak = Arc::downgrade(shared);
                let connect = SseConnect {
                    url: cmd.url,
                    origin: cmd.origin,
                    with_credentials: cmd.flags & abi::SSE_WITH_CREDENTIALS_FLAG != 0,
                };
                let submitted = net.submit_event_source(connect, cancel, move |event| {
                    let Some(shared) = weak.upgrade() else { return };
                    let (response, keep_ticket) = match event {
                        SseEvent::Open { origin } => (
                            ResourceReply {
                                kind: abi::SSE_OPEN,
                                url: origin,
                                ..ResourceReply::status(true, false)
                            },
                            true,
                        ),
                        SseEvent::Message {
                            event_type,
                            data,
                            last_event_id,
                        } => (
                            ResourceReply {
                                kind: abi::SSE_MESSAGE,
                                url: event_type,
                                status_text: last_event_id,
                                body: data,
                                ..ResourceReply::status(true, false)
                            },
                            true,
                        ),
                        SseEvent::Reconnecting => (
                            ResourceReply {
                                kind: abi::SSE_ERROR,
                                ..ResourceReply::status(false, false)
                            },
                            true,
                        ),
                        SseEvent::Closed => (
                            ResourceReply {
                                kind: abi::SSE_CLOSED,
                                ..ResourceReply::status(false, false)
                            },
                            false,
                        ),
                    };
                    let delivery = Delivery {
                        id: ticket,
                        generation,
                        worker: None,
                        keep_ticket,
                        response,
                    };
                    let state = shared.lock().unwrap();
                    if state.generation == generation
                        && state.resources.contains_key(&ticket)
                        && let Some(pending) = &state.pending
                    {
                        let _ = pending.send(Message::Resource(Box::new(delivery)));
                    }
                });
                match submitted {
                    Ok(sse_handle) => {
                        let mut state = shared.lock().unwrap();
                        if state.generation == generation && state.resources.contains_key(&ticket) {
                            state
                                .resources
                                .insert(ticket, Ticket::EventSource(sse_handle));
                        } else {
                            drop(state);
                            sse_handle.cancel();
                        }
                        continue;
                    }
                    Err(_) => {
                        shared.lock().unwrap().resources.remove(&ticket);
                    }
                }
            }
            if !session.resource_complete(
                ticket,
                ResourceReply {
                    kind: abi::SSE_CLOSED,
                    ..ResourceReply::status(false, false)
                },
            ) {
                return false;
            }
            continue;
        }
        tracing::debug!(ticket = cmd.ticket, kind = cmd.kind, "resource.submitted");
        let ticket = cmd.ticket;
        #[cfg(feature = "navigation")]
        if let Some(net) = &settings.network
            && let Some(work) = decode(cmd)
        {
            let span =
                tracing::debug_span!("resource", ticket, owner_thread=?std::thread::current().id());
            let _span = span.enter();
            let id = ticket;
            let cancel = Cancel::new();
            let (generation, deadline) = {
                let mut state = shared.lock().unwrap();
                if state.pending.is_none() || state.resources.contains_key(&id) {
                    return false;
                }
                let deadline = match &work {
                    Work::Fetch(_, _, deadline) => *deadline,
                    Work::Worker(..) => Instant::now() + Duration::from_secs(300),
                    Work::Resource(..) => {
                        if let Some(load) = &state.loading {
                            // Discard any stale outgoing work until CancelLoad
                            // reaches the owner; never start a fresh transport.
                            if !state.current(load.id) {
                                continue;
                            }
                            load.deadline
                        } else {
                            Instant::now() + Duration::from_secs(300)
                        }
                    }
                };
                state.resources.insert(id, Ticket::Loading(cancel.clone()));
                (state.generation, deadline)
            };
            if let Work::Worker(mut entry) = work {
                entry.trace = session.worker_trace();
                if !entry.submit(shared, settings, id, generation, deadline, cancel) {
                    shared.lock().unwrap().resources.remove(&id);
                    if !session.resource_complete(id, ResourceReply::status(false, false)) {
                        return false;
                    }
                }
                continue;
            }
            let document_resource = matches!(work, Work::Resource(..));
            let weak = Arc::downgrade(shared);
            let reply = move |result: Result<FetchResponse, pyv8c_core::HttpError>| {
                let Some(shared) = weak.upgrade() else { return };
                let delivery = Delivery::new(
                    id,
                    generation,
                    result.ok(),
                    Instant::now() >= deadline,
                    document_resource,
                );
                let state = shared.lock().unwrap();
                if state.generation == generation
                    && state.resources.contains_key(&id)
                    && let Some(pending) = &state.pending
                {
                    let _ = pending.send(Message::Resource(Box::new(delivery)));
                } else {
                    drop(state);
                    tracing::debug!(ticket = id, generation, "resource.late_result_discarded");
                }
            };
            let submitted = match work {
                Work::Worker(_) => unreachable!(),
                Work::Fetch(request, policy, _) => {
                    net.submit_fetch(request, policy, deadline, cancel, reply)
                }
                Work::Resource(resource, parent) => {
                    net.submit_resource(resource, &parent, deadline, cancel, reply)
                }
            };
            if submitted.is_ok() {
                continue;
            }
            shared.lock().unwrap().resources.remove(&id);
        }
        #[cfg(not(feature = "navigation"))]
        let _ = cmd.body;
        if !session.resource_complete(ticket, ResourceReply::status(false, false)) {
            return false;
        }
    }
    true
}

#[cfg(feature = "navigation")]
enum Work {
    Fetch(Request, FetchOptions, Instant),
    Resource(DocumentResource, String),
    Worker(worker::Entry),
}

#[cfg(feature = "navigation")]
fn decode(cmd: crate::engine::Resource) -> Option<Work> {
    match cmd.kind {
        abi::WORKER if cmd.worker_id != 0 => {
            return Some(Work::Worker(worker::Entry {
                id: cmd.worker_id,
                trace: None,
                url: cmd.url,
                referrer: cmd.referrer,
                source: cmd.inline.then_some(cmd.body),
                credentials: cmd.credentials,
                is_module: cmd.flags & abi::WORKER_MODULE != 0,
            }));
        }
        abi::SCRIPT => {
            return Some(Work::Resource(
                DocumentResource::Script(cmd.url),
                cmd.referrer,
            ));
        }
        abi::STYLE => {
            let cors = (cmd.mode == "cors").then_some(cmd.credentials);
            return Some(Work::Resource(
                DocumentResource::Style { url: cmd.url, cors },
                cmd.referrer,
            ));
        }
        abi::FRAME => {
            return Some(Work::Resource(
                DocumentResource::Frame(cmd.url),
                cmd.referrer,
            ));
        }
        abi::SRCDOC => {
            return Some(Work::Resource(
                DocumentResource::Srcdoc(cmd.source),
                cmd.referrer,
            ));
        }
        abi::FETCH => {}
        _ => return None,
    }
    let deadline = Instant::now().checked_add(Duration::from_millis(if cmd.timeout_ms == 0 {
        300_000
    } else {
        cmd.timeout_ms
    }))?;
    let policy = FetchOptions::new(&cmd.origin, &cmd.mode, &cmd.credentials, &cmd.redirect).ok()?;
    Some(Work::Fetch(
        Request {
            url: cmd.url,
            method: cmd.method,
            headers: cmd.headers,
            body: cmd.body,
        },
        policy,
        deadline,
    ))
}

#[cfg(feature = "navigation")]
impl State {
    pub(super) fn retire_resources(&mut self) {
        for (_, resource) in self.resources.drain() {
            resource.cancel();
        }
    }
}

#[cfg(feature = "navigation")]
pub(super) struct Delivery {
    id: u64,
    generation: u64,
    worker: Option<u64>,
    keep_ticket: bool,
    response: ResourceReply,
}
#[cfg(feature = "navigation")]
impl Delivery {
    fn new(
        id: u64,
        generation: u64,
        result: Option<FetchResponse>,
        expired: bool,
        document_resource: bool,
    ) -> Self {
        let response = if expired {
            ResourceReply::status(false, true)
        } else if let Some(fetched) = result {
            let response = fetched.response;
            ResourceReply {
                kind: abi::SUCCESS,
                status: response.status,
                url: response.url,
                status_text: fetched.status_text,
                response_type: fetched.kind,
                headers: if document_resource {
                    Vec::new()
                } else {
                    response.headers
                },
                body: response.body,
                redirected: fetched.redirected,
            }
        } else {
            ResourceReply::status(false, false)
        };
        Self {
            id,
            generation,
            worker: None,
            keep_ticket: false,
            response,
        }
    }
    pub(super) fn worker(id: u64, generation: u64, worker: u64, success: bool) -> Message {
        Message::Resource(Box::new(Self {
            id,
            generation,
            worker: Some(worker),
            keep_ticket: false,
            response: ResourceReply::status(success, false),
        }))
    }
    pub(super) fn finish(self, session: &Session, shared: &Shared) -> bool {
        // The exit notification is sent after the Isolate and all child
        // owners are gone. Reap even if navigation retired this ticket.
        if let Some(id) = self.worker {
            let worker = shared.lock().unwrap().workers.remove(&id);
            if let Some(worker) = worker {
                let _ = worker.thread.join();
            }
        }
        let mut state = shared.lock().unwrap();
        if state.pending.is_none() {
            return false;
        }
        let active = if self.keep_ticket {
            state.resources.contains_key(&self.id)
        } else {
            state.resources.remove(&self.id).is_some()
        };
        if state.generation != self.generation || !active {
            drop(state);
            tracing::debug!(
                ticket = self.id,
                generation = self.generation,
                "resource.delivery.discarded"
            );
            return true;
        }
        drop(state);
        tracing::debug!(
            ticket = self.id,
            generation = self.generation,
            "resource.delivered"
        );
        session.resource_complete(self.id, self.response)
    }
}
