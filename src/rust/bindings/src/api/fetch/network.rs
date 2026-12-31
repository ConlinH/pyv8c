use super::xhr;
// Owner-local resource tickets. Transport sends only detached metadata and
// bytes. A ticket remains cancellable until its delivery task actually runs.
use crate::bridge::arguments::{Return, Session};
use crate::{bridge::resources::Command, resource_abi as abi};
use pyv8c_web::{
    network::http::{Request, Response},
    primitives::binary::Blob,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

#[derive(Default)]
pub(crate) struct Resources {
    outbox: Vec<Command>,
    pending: BTreeMap<u64, Target>,
    ready: VecDeque<(u64, Outcome)>,
    pub(crate) clients: HashMap<u64, xhr::Client>,
    pub(crate) actions: HashMap<u64, xhr::Dispatch>,
}
#[derive(Copy, Clone)]
enum Target {
    Promise(Option<u64>, bool),
    Events(u64),
}
pub(crate) enum Failure {
    Network,
    Timeout,
}

pub(crate) type Outcome = Result<Response, Failure>;
pub(crate) const FETCH_FAILURE: &str = "Failed to fetch";

impl Resources {
    pub(crate) fn outgoing(&self) -> bool {
        !self.outbox.is_empty()
    }
    pub(crate) fn runnable(&self) -> bool {
        !self.ready.is_empty()
    }
    pub(crate) fn release(&mut self, handle: u64) {
        self.clients.remove(&handle);
    }
    pub(crate) fn pending_promises(&self) -> impl Iterator<Item = u64> + '_ {
        self.pending
            .iter()
            .filter_map(|(&id, target)| matches!(target, Target::Promise(..)).then_some(id))
    }
    pub(crate) fn retire(&mut self, commands: &mut Vec<Command>) {
        self.reset();
        commands.append(&mut self.outbox);
    }
    pub(crate) fn reset(&mut self) {
        for id in self.pending.keys().copied().collect::<Vec<_>>() {
            self.cancel(id);
        }
        self.actions.clear();
        for client in self.clients.values_mut() {
            client.interrupt();
        }
    }
    pub(crate) fn cancel(&mut self, ticket: u64) {
        if self.pending.remove(&ticket).is_none() {
            return;
        }
        if let Some(i) = self.outbox.iter().position(|c| c.ticket == ticket) {
            self.outbox.remove(i);
        } else if let Some(i) = self.ready.iter().position(|(id, _)| *id == ticket) {
            self.ready.remove(i);
        } else {
            self.outbox.push(Command::cancel(ticket));
        }
    }
    fn enqueue(
        &mut self,
        id: u64,
        target: Target,
        request: Request,
        origin: &str,
        timeout_ms: u32,
    ) {
        self.pending.insert(id, target);
        self.outbox.push(Command {
            ticket: id,
            kind: abi::FETCH,
            url: request.url,
            method: request.method,
            origin: origin.to_owned(),
            headers: request.headers.entries().to_vec(),
            credentials: request.credentials.to_owned(),
            mode: request.mode.to_owned(),
            redirect: request.redirect.to_owned(),
            timeout_ms: timeout_ms.into(),
            body: request.body,
            ..Default::default()
        });
    }
}

pub(crate) fn abort(session: &mut Session, signal: u64) -> Vec<(u32, u64)> {
    let mut tickets = vec![];
    for (&realm, t) in &mut session.timelines {
        let start = tickets.len();
        tickets.extend(t.resources.pending.iter().filter_map(|(&ticket, target)| {
            matches!(target,Target::Promise(Some(s),_) if *s==signal).then_some((realm, ticket))
        }));
        for &(_, ticket) in &tickets[start..] {
            t.resources.cancel(ticket);
        }
    }
    // One signal may span several windows; timeline HashMap order isn't observable order.
    tickets.sort_unstable_by_key(|&(_, ticket)| ticket);
    tickets
}

fn acquire(url: &str, method: &str, source: Option<Blob>) -> Outcome {
    let blob = source.filter(|_| method == "GET").ok_or(Failure::Network)?;
    Ok(Response::network(
        url.split('#').next().unwrap_or_default().into(),
        200,
        "OK".into(),
        vec![
            ("content-length".into(), blob.bytes().len().to_string()),
            ("content-type".into(), blob.mime().into()),
        ],
        blob,
        false,
        "basic",
    ))
}
fn submit(
    s: &mut Session,
    realm: u32,
    target: Target,
    request: Request,
    timeout_ms: u32,
) -> Option<u64> {
    let id = s.allocate_id();
    let t = s.timelines.get_mut(&realm)?;
    let origin = s
        .dom
        .loading
        .origin(realm)
        .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
        .unwrap_or("null");
    if request.url.starts_with("blob:") {
        // Acquire while the URL still exists, then queue even local delivery.
        let result = acquire(
            &request.url,
            &request.method,
            t.object_urls.acquire(&request.url),
        );
        t.resources.pending.insert(id, target);
        t.resources.ready.push_back((id, result));
    } else {
        t.resources.enqueue(id, target, request, origin, timeout_ms);
    }
    Some(id)
}
pub(crate) fn fetch(s: &mut Session, realm: u32, request: Request) -> Option<Return> {
    let signal = request.signal;
    if let Some(id) = signal
        && crate::api::events::aborted(s, id)
    {
        return Some(Return::RejectReason(id));
    }
    // Never claim that a response passed an integrity check we do not implement.
    if !request.integrity.is_empty() {
        return Some(Return::TypeError("Unsupported integrity metadata"));
    }
    let ticket = submit(
        s,
        realm,
        Target::Promise(signal, request.method == "HEAD"),
        request,
        0,
    )?;
    Some(Return::Pending(ticket, signal))
}
pub(crate) fn send(
    s: &mut Session,
    realm: u32,
    id: u64,
    request: Request,
    timeout: u32,
) -> Option<u64> {
    submit(s, realm, Target::Events(id), request, timeout)
}

pub(crate) fn deliver(
    s: &mut Session,
    realm: u32,
) -> Option<(u64, crate::bridge::arguments::result::DataReply)> {
    let resources = &mut s.timelines.get_mut(&realm)?.resources;
    let (ticket, outcome) = resources.ready.pop_front()?;
    let result = match resources.pending.remove(&ticket)? {
        Target::Promise(_, head) => match outcome {
            Ok(mut response) => {
                if head {
                    response.body = None;
                }
                Return::Object(s.insert(response.object()))
            }
            Err(_) => Return::TypeError(FETCH_FAILURE),
        },
        Target::Events(target) => xhr::complete(s, realm, target, ticket, outcome)?,
    };
    Some((ticket, result.lower(s, realm)?))
}

type Emit = unsafe extern "C" fn(*mut c_void, *const abi::Command);
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_resources(
    s: &mut Session,
    realm: u32,
    emit: Emit,
    data: *mut c_void,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let load = &mut s.dom.loading;
        for command in s
            .messages
            .outgoing
            .drain(..)
            .chain(s.websockets.outbox.drain(..))
            .chain(s.event_sources.outbox.drain(..))
            .chain(load.outgoing.drain(..))
        {
            unsafe { command.emit(emit, data) };
        }
        for (&id, t) in &mut s.timelines {
            if load.root(id) != realm {
                continue;
            }
            for command in t.resources.outbox.drain(..) {
                unsafe { command.emit(emit, data) };
            }
        }
        true
    }))
    .unwrap_or(false)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_resource_complete(
    s: &mut Session,
    realm: u32,
    id: u64,
    response: &mut abi::Response,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if !response.body.valid() || response.kind > abi::SSE_CLOSED {
            return false;
        }
        if s.websockets.on_resource_complete(id, response) {
            return true;
        }
        if s.event_sources.on_resource_complete(id, response) {
            return true;
        }
        if s.messages.complete(id, response.kind != abi::SUCCESS) {
            return true;
        }
        if s.complete_module_fetch(id, response) {
            return true;
        }
        let load = &mut s.dom.loading;
        let success = if response.kind == abi::SUCCESS {
            let Some(url) = (unsafe { response.url.text() }) else {
                return false;
            };
            let kind = (unsafe { response.response_type.text() }).unwrap_or("basic");
            Some((response.status, url, kind))
        } else {
            None
        };
        if load.complete(id, success, response.body.as_ref()) {
            return true;
        }
        let Some((_, t)) = s
            .timelines
            .iter_mut()
            .find(|(rid, t)| load.root(**rid) == realm && t.resources.pending.contains_key(&id))
        else {
            return true;
        };
        let outcome = match response.kind {
            abi::SUCCESS => {
                let Some(url) = (unsafe { response.url.text() }) else {
                    return false;
                };
                let Some(text) = (unsafe { response.status_text.text() }) else {
                    return false;
                };
                let Some(kind) = (unsafe { response.response_type.text() }) else {
                    return false;
                };
                let kind = match kind {
                    "basic" => "basic",
                    "cors" => "cors",
                    "opaque" => "opaque",
                    "opaqueredirect" => "opaqueredirect",
                    _ => return false,
                };
                let Ok(status) = response.status.try_into() else {
                    return false;
                };
                if response.headers_len > isize::MAX as usize / size_of::<abi::Header>()
                    || (response.headers_len != 0 && response.headers.is_null())
                {
                    return false;
                }
                let headers = if response.headers_len == 0 {
                    &[][..]
                } else {
                    unsafe { std::slice::from_raw_parts(response.headers, response.headers_len) }
                };
                let Some(headers) = headers
                    .iter()
                    .map(|h| {
                        Some((
                            unsafe { h.name.text()? }.to_owned(),
                            unsafe { h.value.read()? }
                                .iter()
                                .copied()
                                .map(char::from)
                                .collect(),
                        ))
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                let body = std::mem::take(&mut response.body);
                Ok(Response::network(
                    url.to_owned(),
                    status,
                    text.to_owned(),
                    headers,
                    Blob::from_shared(body),
                    response.redirected != 0,
                    kind,
                ))
            }
            abi::TIMEOUT => Err(Failure::Timeout),
            _ => Err(Failure::Network),
        };
        t.resources.ready.push_back((id, outcome));
        true
    }))
    .unwrap_or(false)
}
