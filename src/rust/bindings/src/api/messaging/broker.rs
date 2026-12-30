//! Endpoints are opaque, process-unique capabilities. Only detached payloads
//! and a nonblocking owner notification cross the Isolate boundary. A port in
//! transit has no route; messages accumulate until its new owner starts it.
use super::WorkerInfo;
use pyv8c_web::object::Object;
use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) type Notify = unsafe extern "C" fn(*mut c_void);
#[derive(Clone, Copy)]
pub(super) struct Wake(pub Option<Notify>, pub usize);
#[derive(Default)]
pub(super) struct Queue {
    ready: AtomicBool,
    pending: Mutex<VecDeque<(u64, u64)>>,
}
impl Queue {
    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    pub fn next(&self) -> Option<(u64, u64)> {
        let mut q = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let item = q.pop_front();
        if q.is_empty() {
            self.ready.store(false, Ordering::Release);
        }
        item
    }
    pub fn cancel(&self, target: u64, endpoint: u64) {
        let mut q = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        q.retain(|&(t, e)| t != target || e != endpoint);
        if q.is_empty() {
            self.ready.store(false, Ordering::Release);
        }
    }
}
struct Route {
    queue: Arc<Queue>,
    target: u64,
    wake: Wake,
}
#[derive(Default)]
pub(super) struct Packet {
    pub bytes: Vec<u8>,
    pub objects: Vec<Object>,
    pub ports: Vec<u64>,
    pub origin: String,
    pub source: u32,
    pub finish: Option<bool>,
    pub error_info: Option<pyv8c_web::runtime::events::ErrorInfo>,
}
#[derive(Default)]
struct Endpoint {
    route: Option<Route>,
    messages: VecDeque<Packet>,
    // When transferred, this endpoint is owned by a message on another port.
    container: Option<u64>,
    startup: Option<WorkerInfo>,
}
#[derive(Default)]
pub(super) struct Broker {
    next: u64,
    entries: HashMap<u64, Endpoint>,
}
pub(super) fn broker() -> MutexGuard<'static, Broker> {
    static BUS: LazyLock<Mutex<Broker>> = LazyLock::new(Default::default);
    BUS.lock().unwrap_or_else(|e| e.into_inner())
}
impl Broker {
    pub fn pair(&mut self, startup: Option<WorkerInfo>) -> u64 {
        self.next = self.next.checked_add(2).expect("endpoint IDs exhausted");
        self.entries.insert(
            self.next,
            Endpoint {
                startup,
                ..Default::default()
            },
        );
        self.entries.insert(self.next ^ 1, Endpoint::default());
        self.next
    }
    pub fn claim(&mut self, id: u64) -> Option<WorkerInfo> {
        self.entries.get_mut(&id)?.startup.take()
    }
    pub fn connect(&mut self, id: u64, target: u64, queue: Arc<Queue>, wake: Wake) {
        let Some(port) = self.entries.get_mut(&id) else {
            return;
        };
        if port.route.is_some() {
            return;
        }
        port.container = None;
        port.route = Some(Route {
            queue,
            target,
            wake,
        });
        self.notify(id);
    }
    fn notify(&self, id: u64) {
        let Some(port) = self.entries.get(&id) else {
            return;
        };
        let Some(route) = &port.route else { return };
        if port.messages.is_empty() {
            return;
        }
        let q = &route.queue;
        q.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back((route.target, id));
        if !q.ready.swap(true, Ordering::AcqRel)
            && let Some(wake) = route.wake.0
        {
            // Session retirement removes the route under this same lock before
            // the host drops wake_data. wake only sends a unit signal, never JS.
            unsafe { wake(route.wake.1 as *mut c_void) }
        }
    }
    pub fn detach(&mut self, id: u64) {
        if let Some(port) = self.entries.get_mut(&id) {
            if let Some(route) = port.route.take() {
                route.queue.cancel(route.target, id);
            }
            port.container = None;
        }
    }
    pub fn send(&mut self, dest: u64, message: Packet) {
        let mut cursor = Some(dest);
        while let Some(id) = cursor {
            if message.ports.contains(&id) || !self.entries.contains_key(&id) {
                self.discard(message.ports);
                return;
            }
            cursor = self.entries[&id].container;
        }
        for id in &message.ports {
            if let Some(port) = self.entries.get_mut(id) {
                port.container = Some(dest);
            }
        }
        let endpoint = self.entries.get_mut(&dest).unwrap();
        endpoint.messages.push_back(message);
        if endpoint.messages.len() == 1 {
            self.notify(dest);
        }
    }
    pub fn has_pending(&self, id: u64) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|e| !e.messages.is_empty())
    }
    pub fn receive(&mut self, id: u64) -> Option<Packet> {
        let msg = self.entries.get_mut(&id)?.messages.pop_front()?;
        for port in &msg.ports {
            self.detach(*port);
        }
        self.notify(id);
        Some(msg)
    }
    pub fn discard(&mut self, mut pending: Vec<u64>) {
        while let Some(id) = pending.pop() {
            if let Some(port) = self.entries.remove(&id) {
                if let Some(route) = port.route {
                    route.queue.cancel(route.target, id);
                }
                for message in port.messages {
                    pending.extend(message.ports);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_startup_is_attached_to_the_claimed_endpoint() {
        let mut broker = Broker::default();
        let endpoint = broker.pair(Some(WorkerInfo {
            url: "https://fixture.invalid/worker.js".into(),
            name: "worker".into(),
            origin: "https://fixture.invalid".into(),
            is_module: false,
            credentials: crate::document::modules::Credentials::SameOrigin,
            entry: crate::api::messaging::WorkerEntry::Classic,
        }));
        let info = broker.claim(endpoint).expect("worker startup metadata");
        assert_eq!(info.url, "https://fixture.invalid/worker.js");
        assert!(broker.claim(endpoint ^ 1).is_none());
    }

    #[test]
    fn discarding_a_message_releases_its_transferred_endpoint() {
        let mut broker = Broker::default();
        let receiver = broker.pair(None);
        let transferred = broker.pair(None);
        broker.send(
            receiver,
            Packet {
                ports: vec![transferred],
                ..Default::default()
            },
        );
        assert_eq!(broker.entries[&transferred].container, Some(receiver));

        let packet = broker.receive(receiver).expect("queued packet");
        broker.discard(packet.ports);
        assert!(!broker.entries.contains_key(&transferred));
        assert!(broker.entries.contains_key(&(transferred ^ 1)));
    }
}
