//! Owner-local handles never identify an object on another thread. Message
//! channels, workers and Window delivery share the same port task source.
mod broker;
mod delivery;
mod worker;
use crate::{
    call::Session,
    data::{DataObject, Return, publish},
};
use broker::{Notify, Packet, Queue, Wake, broker};
use pyv8c_web::{Object, events, http::resolve};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    sync::Arc,
};
pub(crate) use worker::{create, import_scripts, operation};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum BroadcastScope {
    Origin(String),
    Opaque(u64, u32),
}

#[derive(Default)]
pub(crate) struct BroadcastHub {
    channels: std::sync::Mutex<HashMap<(BroadcastScope, String), Vec<u64>>>,
}

impl BroadcastHub {
    fn register(&self, scope: BroadcastScope, name: String, endpoint: u64) {
        self.channels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((scope, name))
            .or_default()
            .push(endpoint);
    }

    fn unregister(&self, scope: &BroadcastScope, name: &str, endpoint: u64) {
        let mut map = self.channels.lock().unwrap_or_else(|e| e.into_inner());
        let key = (scope.clone(), name.to_owned());
        if let Some(list) = map.get_mut(&key) {
            list.retain(|&id| id != endpoint);
            if list.is_empty() {
                map.remove(&key);
            }
        }
    }

    fn recipients(&self, scope: &BroadcastScope, name: &str, sender: u64) -> Vec<u64> {
        let map = self.channels.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&(scope.clone(), name.to_owned()))
            .map(|list| list.iter().copied().filter(|&id| id != sender).collect())
            .unwrap_or_default()
    }
}

pub(crate) struct BroadcastMeta {
    pub name: String,
    pub scope: BroadcastScope,
}

pub(crate) struct ImportCursor {
    pub realm: u32,
    pub referrer: String,
    pub urls: std::collections::VecDeque<String>,
}

pub(crate) struct WorkerInfo {
    pub url: String,
    pub name: String,
    pub origin: String,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Port,
    Worker,
    Global,
    Broadcast,
}
#[derive(Clone, Copy)]
struct Binding {
    realm: u32,
    endpoint: u64,
    kind: Kind,
    started: bool,
}
// Broker pairs start at 2. A closed (but still transferable) port has no
// endpoint, whereas a transferred wrapper has no Binding at all.
const CLOSED: u64 = 0;
struct Channel {
    realm: u32,
    first: u64,
    // Until materialized the channel owns the endpoint. Afterwards its V8
    // wrapper retains the original port, including after a transfer.
    ports: [Option<u64>; 2],
}
impl Channel {
    fn endpoint(&self, index: usize) -> u64 {
        if self.first == CLOSED {
            CLOSED
        } else {
            self.first ^ index as u64
        }
    }
    fn close_unread(&mut self) {
        if self.first == CLOSED {
            return;
        }
        let unused: Vec<_> = self
            .ports
            .iter()
            .enumerate()
            .filter_map(|(i, port)| port.is_none().then_some(self.endpoint(i)))
            .collect();
        self.first = CLOSED;
        if !unused.is_empty() {
            broker().discard(unused);
        }
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.close_unread();
    }
}
pub(crate) struct State {
    wake: Wake,
    worker: Option<(u64, WorkerInfo)>,
    closed: bool,
    handles: HashMap<u64, Binding>,
    channels: HashMap<u64, Channel>,
    pub(crate) broadcast_channels: HashMap<u64, BroadcastMeta>,
    pub(crate) import_cursors: HashMap<u64, ImportCursor>,
    queues: HashMap<u32, Arc<Queue>>,
    windows: HashMap<u32, u64>,
    worker_tickets: HashMap<u64, u64>,
    finished_workers: HashSet<u64>,
    pub(crate) event_meta: HashMap<u64, EventMeta>,
    leases: HashMap<u64, delivery::Lease>,
    pub outgoing: Vec<crate::resources::Command>,
}
pub(crate) struct EventMeta {
    pub origin: Vec<u16>,
    pub last_event_id: Vec<u16>,
    pub source: u64,
}
impl State {
    pub fn new(
        worker_id: u64,
        worker_url: Option<&str>,
        wake: Option<Notify>,
        data: *mut c_void,
    ) -> Option<Self> {
        let worker = if worker_id == 0 {
            None
        } else {
            let mut info = broker().claim(worker_id)?;
            if let Some(url) = worker_url {
                info.url = url.to_owned();
            }
            Some((worker_id, info))
        };
        Some(Self {
            wake: Wake(wake, data as usize),
            worker,
            closed: false,
            handles: Default::default(),
            channels: Default::default(),
            broadcast_channels: Default::default(),
            import_cursors: Default::default(),
            queues: Default::default(),
            windows: Default::default(),
            event_meta: Default::default(),
            leases: Default::default(),
            worker_tickets: Default::default(),
            finished_workers: Default::default(),
            outgoing: Vec::new(),
        })
    }
    pub fn worker(&self) -> Option<&WorkerInfo> {
        self.worker.as_ref().map(|(_, info)| info)
    }
    pub fn close(&mut self) {
        self.closed = true;
    }
    pub fn open(&mut self, realm: u32, handle: u64) {
        if let Some((endpoint, _)) = self.worker {
            self.bind(realm, handle, endpoint, Kind::Global);
        }
    }
    pub fn bind_worker(&mut self, realm: u32, target: u64, endpoint: u64) {
        self.bind(realm, target, endpoint, Kind::Worker);
    }
    pub fn worker_ticket(&mut self, ticket: u64, target: u64) {
        self.worker_tickets.insert(ticket, target);
    }
    pub fn complete(&mut self, ticket: u64, error: bool) -> bool {
        let Some(target) = self.worker_tickets.remove(&ticket) else {
            return false;
        };
        self.finished_workers.insert(target);
        if error && let Some(binding) = self.handles.get(&target) {
            broker().send(
                binding.endpoint,
                Packet {
                    finish: Some(true),
                    ..Default::default()
                },
            );
        }
        self.drain_finished(target);
        true
    }
    fn drain_finished(&mut self, target: u64) {
        if !self.finished_workers.contains(&target)
            || self.leases.values().any(|lease| lease.target == target)
            || self
                .handles
                .get(&target)
                .is_some_and(|b| broker().has_pending(b.endpoint))
        {
            return;
        }
        self.finished_workers.remove(&target);
        self.release_finished(target);
    }
    fn release_finished(&mut self, target: u64) {
        if let Some(b) = self.handles.remove(&target) {
            broker().discard(vec![b.endpoint, b.endpoint ^ 1]);
        }
    }
    pub fn closed(&self) -> bool {
        self.closed
    }
    fn bind(&mut self, realm: u32, target: u64, endpoint: u64, kind: Kind) {
        self.handles.insert(
            target,
            Binding {
                realm,
                endpoint,
                kind,
                started: false,
            },
        );
        if kind != Kind::Port {
            self.start(target);
        }
    }
    pub fn start(&mut self, target: u64) -> bool {
        let Some(binding) = self.handles.get_mut(&target) else {
            return false;
        };
        if binding.started || binding.endpoint == CLOSED {
            return false;
        }
        binding.started = true;
        let queue = self.queues.entry(binding.realm).or_default().clone();
        broker().connect(binding.endpoint, target, queue, self.wake);
        true
    }
    fn window(&mut self, realm: u32) -> u64 {
        if let Some(id) = self.windows.get(&realm) {
            return *id;
        }
        let endpoint = broker().pair(None);
        broker().discard(vec![endpoint ^ 1]);
        let queue = self.queues.entry(realm).or_default().clone();
        broker().connect(endpoint, 0, queue, self.wake);
        self.windows.insert(realm, endpoint);
        endpoint
    }
    pub fn runnable(&self, realm: u32) -> bool {
        self.queues.get(&realm).is_some_and(|q| q.ready())
    }
    pub fn next_delivery(&self, realm: u32) -> Option<u64> {
        let queue = self.queues.get(&realm)?;
        while let Some((target, endpoint)) = queue.next() {
            if self
                .take_endpoint(target, realm)
                .is_some_and(|b| b.endpoint == endpoint)
            {
                return Some(target);
            }
        }
        None
    }
    pub fn create_channel(s: &mut Session, realm: u32) -> Option<Return> {
        if !s.timelines.contains_key(&realm) {
            return Some(Return::TypeError("Invalid channel realm"));
        }
        let channel = s.insert(Object::placeholder("MessageChannel", false));
        let first = broker().pair(None);
        s.messages.channels.insert(
            channel,
            Channel {
                realm,
                first,
                ports: [None; 2],
            },
        );
        Some(Return::Object(channel))
    }
    pub fn port(s: &mut Session, channel: u64, index: usize) -> Option<Return> {
        let c = s.messages.channels.get(&channel)?;
        if let Some(id) = c.ports[index] {
            return Some(Return::SameObject(id));
        }
        let (realm, endpoint) = (c.realm, c.endpoint(index));
        let id = s.insert(events::target_for("MessagePort"));
        s.messages.channels.get_mut(&channel)?.ports[index] = Some(id);
        s.messages.bind(realm, id, endpoint, Kind::Port);
        Some(Return::SameObject(id))
    }
    fn close_port(&mut self, id: u64) {
        if let Some(binding) = self.handles.get_mut(&id)
            && binding.kind == Kind::Port
            && binding.endpoint != CLOSED
        {
            let endpoint = std::mem::replace(&mut binding.endpoint, CLOSED);
            binding.started = false;
            broker().discard(vec![endpoint]);
        }
    }
    pub(crate) fn close_broadcast(&mut self, hub: &BroadcastHub, id: u64) {
        if let Some(meta) = self.broadcast_channels.get(&id)
            && let Some(binding) = self.handles.get_mut(&id)
            && binding.kind == Kind::Broadcast
            && binding.endpoint != CLOSED
        {
            let endpoint = std::mem::replace(&mut binding.endpoint, CLOSED);
            binding.started = false;
            hub.unregister(&meta.scope, &meta.name, endpoint);
            broker().discard(vec![endpoint, endpoint ^ 1]);
        }
    }
    pub fn release_with_hub(&mut self, id: u64, hub: &BroadcastHub) {
        self.close_broadcast(hub, id);
        self.broadcast_channels.remove(&id);
        self.import_cursors.remove(&id);
        self.release(id);
    }
    pub fn release(&mut self, id: u64) {
        self.channels.remove(&id);
        self.broadcast_channels.remove(&id);
        self.import_cursors.remove(&id);
        self.event_meta.remove(&id);
        self.finished_workers.remove(&id);
        // Only the delivery guard may drop a borrowed message payload.
        if let Some(b) = self.handles.remove(&id) {
            if b.kind == Kind::Worker {
                let ticket = self
                    .worker_tickets
                    .iter()
                    .find_map(|(&ticket, handle)| (*handle == id).then_some(ticket));
                if let Some(ticket) = ticket {
                    self.worker_tickets.remove(&ticket);
                    if let Some(i) = self.outgoing.iter().position(|c| c.ticket == ticket) {
                        self.outgoing.remove(i);
                    } else {
                        self.outgoing
                            .push(crate::resources::Command::cancel(ticket));
                    }
                }
                broker().discard(vec![b.endpoint, b.endpoint ^ 1]);
            } else if b.endpoint != CLOSED {
                broker().discard(vec![b.endpoint]);
            }
        }
    }
    pub fn retire_with_hub(&mut self, realm: u32, hub: &BroadcastHub) {
        let bcast_ids: Vec<u64> = self
            .handles
            .iter()
            .filter_map(|(&id, b)| (b.realm == realm && b.kind == Kind::Broadcast).then_some(id))
            .collect();
        for id in bcast_ids {
            self.close_broadcast(hub, id);
        }
        self.retire(realm);
    }
    pub fn retire(&mut self, realm: u32) {
        let ids = self
            .handles
            .iter()
            .filter_map(|(&id, b)| (b.realm == realm).then_some(id))
            .collect::<Vec<_>>();
        for id in ids {
            if matches!(self.handles[&id].kind, Kind::Port | Kind::Broadcast) {
                if self.handles[&id].kind == Kind::Port {
                    self.close_port(id);
                } else {
                    self.handles.remove(&id);
                }
            } else {
                self.release(id);
            }
        }
        if let Some(id) = self.windows.remove(&realm) {
            broker().discard(vec![id]);
        }
        // Foreign scripts may still hold the channel or a port. Retire its
        // transport, but preserve wrapper identity until the weak callback.
        for channel in self.channels.values_mut().filter(|c| c.realm == realm) {
            channel.close_unread();
        }
        self.queues.remove(&realm);
    }
}
impl Drop for State {
    fn drop(&mut self) {
        if self.handles.is_empty() && self.windows.is_empty() && self.worker.is_none() {
            return;
        }
        let mut ids = Vec::from_iter(self.windows.values().copied());
        for binding in self.handles.values() {
            ids.push(binding.endpoint);
            if binding.kind == Kind::Worker {
                ids.push(binding.endpoint ^ 1);
            }
        }
        if let Some((id, _)) = self.worker.take() {
            ids.push(id);
        }
        broker().discard(ids);
    }
}

#[test]
fn completed_worker_waits_only_for_its_own_messages() {
    let mut state = State::new(0, None, None, std::ptr::null_mut()).unwrap();
    let window = state.window(1);
    broker().send(window, Packet::default());
    for target in [2, 3] {
        let endpoint = broker().pair(None);
        state.bind_worker(1, target, endpoint);
        state.worker_ticket(target, target);
        if target == 3 {
            broker().send(endpoint, Packet::default());
        }
        assert!(state.complete(target, false));
        assert_eq!(state.handles.contains_key(&target), target == 3);
    }
    assert_eq!(state.next_delivery(1), Some(0));
    assert_eq!(state.next_delivery(1), Some(3));
    assert!(broker().receive(state.handles[&3].endpoint).is_some());
    state.drain_finished(3);
    assert!(state.handles.is_empty());
}

type Failure = (&'static str, &'static str);
const DETACHED: Failure = (
    "DataCloneError",
    "MessagePort is already detached or duplicated",
);
pub(crate) fn valid_port(s: &Session, h: u64) -> bool {
    s.messages
        .handles
        .get(&h)
        .is_some_and(|b| b.kind == Kind::Port)
}
pub(crate) fn reserve_local(s: &mut Session, realm: u32) -> Option<DataObject> {
    s.timelines.get(&realm)?;
    publish(s, events::target_for("MessagePort"))
}
fn take(s: &mut Session, ports: &[u64]) -> Result<Vec<u64>, Failure> {
    if ports.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique = HashSet::new();
    if ports
        .iter()
        .any(|&h| !valid_port(s, h) || !unique.insert(h))
    {
        return Err(DETACHED);
    }
    let mut bus = broker();
    Ok(ports
        .iter()
        .map(|id| {
            let b = s.messages.handles.remove(id).unwrap();
            bus.detach(b.endpoint);
            b.endpoint
        })
        .collect())
}
pub(crate) fn commit_local(
    s: &mut Session,
    realm: u32,
    ports: &[u64],
    new_ports: &[DataObject],
) -> Result<(), Failure> {
    if new_ports.len() != ports.len() || !s.timelines.contains_key(&realm) {
        return Err(DETACHED);
    }
    for (endpoint, obj) in take(s, ports)?.into_iter().zip(new_ports) {
        s.messages.bind(realm, obj.handle, endpoint, Kind::Port);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn post(
    s: &mut Session,
    receiver: u64,
    realm: u32,
    caller: u32,
    target_origin: Option<&str>,
    bytes: Vec<u8>,
    objects: Vec<Object>,
    ports: &[u64],
) -> Result<(), Failure> {
    if ports.contains(&receiver) {
        return Err(("DataCloneError", "Cannot transfer the source port"));
    }
    let mut packet = Packet {
        bytes,
        objects,
        ..Default::default()
    };
    let source_origin = || {
        s.services
            .loading
            .serialized_origin(caller)
            .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
            .unwrap_or("null")
            .to_owned()
    };
    let dest = if let Some(expected) = target_origin {
        let destination = realm;
        let load = &s.services.loading;
        let allow = match expected {
            "*" => true,
            "/" => load.same_origin(caller, destination),
            value => {
                let requested = resolve(value, None)
                    .map_err(|_| ("SyntaxError", "Invalid target origin"))?
                    .origin()
                    .ascii_serialization();
                if requested == "null" {
                    return Err(("SyntaxError", "Invalid target origin"));
                }
                load.serialized_origin(destination) == Some(requested.as_str())
            }
        };
        packet.origin = source_origin();
        packet.source = caller;
        if allow && s.timelines.contains_key(&realm) {
            Some(s.messages.window(destination))
        } else {
            None
        }
    } else {
        s.messages.handles.get(&receiver).and_then(|h| {
            if h.kind != Kind::Port {
                packet.origin = source_origin();
            }
            (h.endpoint != CLOSED).then_some(h.endpoint ^ 1)
        })
    };
    crate::diagnostics::runtime_log!(crate::diagnostics::Reporter::for_session(s), 0, "message.published", {"realm":realm,"caller_realm":caller,"target":receiver,"bytes":packet.bytes.len(),"ports":ports.len(),"deliverable":dest.is_some()});
    packet.ports = take(s, ports)?;
    if let Some(dest) = dest {
        broker().send(dest, packet);
    } else if !packet.ports.is_empty() {
        broker().discard(packet.ports);
    }
    Ok(())
}

pub(crate) fn post_broadcast(
    s: &mut Session,
    receiver: u64,
    realm: u32,
    bytes: Vec<u8>,
    objects: Vec<Object>,
) -> Result<(), Failure> {
    let Some(binding) = s.messages.handles.get(&receiver) else {
        return Err(("InvalidStateError", "BroadcastChannel is closed"));
    };
    if binding.kind != Kind::Broadcast || binding.endpoint == CLOSED {
        return Err(("InvalidStateError", "BroadcastChannel is closed"));
    }
    let sender_endpoint = binding.endpoint;
    let Some(meta) = s.messages.broadcast_channels.get(&receiver) else {
        return Err(("InvalidStateError", "BroadcastChannel is closed"));
    };
    let origin = s
        .services
        .loading
        .serialized_origin(realm)
        .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
        .unwrap_or("null")
        .to_owned();
    let recipients =
        s.storage
            .profile
            .broadcast
            .recipients(&meta.scope, &meta.name, sender_endpoint);
    if recipients.is_empty() {
        return Ok(());
    }
    let mut bus = broker();
    let last = recipients.len() - 1;
    let mut bytes_opt = Some(bytes);
    let mut objects_opt = Some(objects);
    for (idx, dest) in recipients.into_iter().enumerate() {
        let (pkt_bytes, pkt_objects) = if idx == last {
            (bytes_opt.take().unwrap(), objects_opt.take().unwrap())
        } else {
            let cloned_objects = objects_opt
                .as_ref()
                .unwrap()
                .iter()
                .map(Object::structured_clone)
                .collect::<Option<Vec<_>>>()
                .ok_or(("DataCloneError", "Value could not be cloned"))?;
            (bytes_opt.as_ref().unwrap().clone(), cloned_objects)
        };
        bus.send(
            dest,
            Packet {
                bytes: pkt_bytes,
                objects: pkt_objects,
                origin: origin.clone(),
                source: 0,
                ..Default::default()
            },
        );
    }
    Ok(())
}
