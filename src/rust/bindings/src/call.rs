//! Session state is owner-local. Only immutable plans can cross owners.
use crate::{Arg, Interface, Member, Plan, Slot, plan};
use anyhow::{Context, Result, ensure};
use pyv8c_web::{Action, Object, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    ptr,
    sync::{Arc, Mutex, OnceLock},
};

#[repr(C)]
struct View {
    version: u32,
    size: u32,
    global: u32,
    count: u32,
    interfaces: *const Interface,
    members: *const Member,
    slots: *const Slot,
    args: *const Arg,
    parameters: *const plan::Parameter,
    strings: *const u8,
}
#[repr(C)]
struct Field {
    name: *const u8,
    len: usize,
    value: f64,
}
#[repr(C)]
#[derive(Default)]
struct Reply {
    kind: u32,
    interface_id: u32,
    object: u64,
    number: f64,
    fields: *const Field,
    count: usize,
}
const _: () = assert!(
    size_of::<View>() == 64
        && std::mem::offset_of!(View, parameters) == 48
        && size_of::<Interface>() == 56
        && std::mem::offset_of!(Interface, call_slot) == 36
        && std::mem::offset_of!(Interface, named) == 50
        && size_of::<Member>() == 36
        && size_of::<Slot>() == 32
        && std::mem::offset_of!(Slot, access) == 29
        && std::mem::offset_of!(Slot, input) == 30
        && size_of::<Arg>() == 16
        && size_of::<Reply>() == 40
);

pub(super) fn load(bytes: &[u8]) -> Result<Arc<Plan>> {
    load_realm(bytes, plan::Realm::Window)
}

fn load_realm(bytes: &[u8], target: plan::Realm) -> Result<Arc<Plan>> {
    type Cache = HashMap<([u8; 32], plan::Realm), Arc<Plan>>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    ensure!(bytes.len() <= 64 * 1024 * 1024, "oversize IDL archive");
    let key = (Sha256::digest(bytes).into(), target);
    let cache = CACHE.get_or_init(Default::default);
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(plan) = lock().get(&key).cloned() {
        return Ok(plan);
    }
    let pkg = pyv8c_idl::IdlPackage::from_bytes(bytes)?;
    let built = Arc::new(plan::link(&pkg, target)?);
    let mut cache = lock();
    if let Some(plan) = cache.get(&key) {
        return Ok(plan.clone());
    }
    // Keep a small bounded set so independently-created hosts share their
    // checked plan without retaining arbitrary user archives forever.
    if cache.len() < 16 {
        cache.insert(key, built.clone());
    }
    Ok(built)
}

pub(crate) struct Session {
    pub(crate) plan: Arc<Plan>,
    pub(crate) diagnostic_id: u64,
    pub(crate) objects: HashMap<u64, Object>,
    pub(crate) timelines: HashMap<u32, crate::timing::Timeline>,
    pub(crate) effects: crate::events::Effects,
    pub(crate) input: crate::input::State,
    pub(crate) custom_elements: crate::custom_elements::RegistryState,
    pub(crate) storage: crate::storage::State,
    pub(crate) performance: crate::data::performance::State,
    pub(crate) crypto: crate::data::crypto::State,
    pub(crate) geometry: crate::data::geometry::State,
    pub(crate) messages: crate::messaging::State,
    pub(crate) services: crate::service::Services,
    pub(crate) trace: crate::trace::State,
    fields: Vec<Field>,
    misses: HashMap<u32, u64>,
    report: Vec<u8>,
    next: u64,
    pub(crate) log: Option<unsafe extern "C" fn(*mut c_void, u8, *const c_char, usize) -> bool>,
    pub(crate) log_data: *mut c_void,
    pub(crate) log_levels: u8,
}
impl Plan {
    pub(crate) fn inherits(&self, mut id: u32, base: u32) -> bool {
        while let Some(interface) = self.interfaces.get(id as usize) {
            if id == base {
                return true;
            }
            id = interface.parent;
        }
        false
    }
    fn diagnostic_key(&self, index: u32) -> String {
        let slot = &self.slots[index as usize];
        let owner = self.name(self.interfaces[slot.owner as usize].name);
        let action = match self.calls[index as usize].action {
            Action::Get => "getter",
            Action::Set => "setter",
            Action::Construct => return format!("{owner}.constructor"),
            Action::Static | Action::Method => "method",
        };
        format!("{owner}.{}.{action}", self.name(slot.member))
    }
    pub(crate) fn try_name(&self, offset: u32) -> Option<&str> {
        CStr::from_bytes_until_nul(self.strings.get(offset as usize..)?)
            .ok()?
            .to_str()
            .ok()
    }
    pub(crate) fn name(&self, offset: u32) -> &str {
        self.try_name(offset).expect("invalid linked string offset")
    }
}
impl Session {
    pub(crate) fn name(&self, offset: u32) -> &str {
        self.plan.name(offset)
    }
    pub(crate) fn allocate_id(&mut self) -> u64 {
        self.next = self.next.checked_add(1).expect("exhausted object handles");
        self.next
    }
    pub(crate) fn insert(&mut self, obj: Object) -> u64 {
        let id = self.allocate_id();
        self.objects.insert(id, obj);
        id
    }
    fn accepts(&self, slot: u32, id: u64) -> bool {
        let Some(crate::Call {
            target: crate::Target::Native(cap),
            ..
        }) = self.plan.calls.get(slot as usize)
        else {
            return false;
        };
        matches!(cap.action, Action::Construct | Action::Static)
            || self
                .objects
                .get(&id)
                .is_some_and(|o| o.supports(cap.interface))
    }
    fn invoke(&mut self, slot: u32, id: u64, values: &[f64]) -> Option<Reply> {
        if !self.accepts(slot, id) {
            return None;
        }
        let crate::Target::Native(cap) = self.plan.calls.get(slot as usize)?.target else {
            return None;
        };
        if values.len() != cap.fields.len() {
            return None;
        }
        let mut reply = Reply::default();
        match (cap.invoke)(self.objects.get_mut(&id), values) {
            Value::Undefined => (),
            Value::Number(value) => {
                reply.kind = 1;
                reply.number = value;
            }
            Value::Object(obj) => {
                if obj.interface() != cap.interface {
                    return None;
                }
                reply.kind = 2;
                reply.interface_id = self.plan.slots[slot as usize].owner;
                reply.object = self.insert(obj);
            }
            Value::Record(fields) => {
                self.fields.clear();
                self.fields
                    .extend(fields.into_iter().map(|(name, value)| Field {
                        name: name.as_ptr(),
                        len: name.len(),
                        value,
                    }));
                reply.kind = 3;
                reply.fields = self.fields.as_ptr();
                reply.count = self.fields.len();
            }
        }
        Some(reply)
    }
}

// The engine owns the returned pointer. All borrowed spans become invalid on close.
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_open(
    archive: *const u8,
    size: usize,
    worker_id: u64,
    worker_url: *const c_char,
    wake: Option<unsafe extern "C" fn(*mut c_void)>,
    wake_data: *mut c_void,
    log: Option<unsafe extern "C" fn(*mut c_void, u8, *const c_char, usize) -> bool>,
    log_data: *mut c_void,
    out: *mut View,
    error: *mut u8,
    len: usize,
) -> *mut Session {
    let result = std::panic::catch_unwind(|| -> Result<_> {
        ensure!(
            !archive.is_null() && size <= 64 * 1024 * 1024 && !out.is_null(),
            "invalid plan input"
        );
        let target = if worker_id == 0 {
            plan::Realm::Window
        } else {
            plan::Realm::DedicatedWorker
        };
        let url = if worker_url.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(worker_url) }.to_str()?)
        };
        let log_levels = log.map_or(0, |sink| unsafe {
            u8::from(sink(log_data, 7, ptr::null(), 0))
                | (u8::from(sink(log_data, 8, ptr::null(), 0)) << 1)
        });
        let p = load_realm(unsafe { std::slice::from_raw_parts(archive, size) }, target)
            .with_context(|| format!("{} binding plan", target.name()))?;
        let messages = crate::messaging::State::new(worker_id, url, wake, wake_data)
            .context("invalid execution endpoint")?;
        let view = View {
            version: 17,
            size: size_of::<View>() as u32,
            global: p.global,
            count: p.interfaces.len().try_into()?,
            interfaces: p.interfaces.as_ptr(),
            members: p.members.as_ptr(),
            slots: p.slots.as_ptr(),
            args: p.args.as_ptr(),
            parameters: p.parameters.as_ptr(),
            strings: p.strings.as_ptr(),
        };
        unsafe { out.write(view) };
        static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(Box::into_raw(Box::new(Session {
            diagnostic_id: NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            services: crate::service::Services::new(p.dom_rules),
            plan: p,
            objects: HashMap::new(),
            effects: Default::default(),
            input: Default::default(),
            custom_elements: Default::default(),
            storage: Default::default(),
            performance: Default::default(),
            crypto: Default::default(),
            geometry: Default::default(),
            messages,
            timelines: Default::default(),
            trace: Default::default(),
            fields: Vec::new(),
            misses: HashMap::new(),
            report: Vec::new(),
            next: 0,
            log,
            log_data,
            log_levels,
        })))
    });
    let reason = match result {
        Ok(Ok(p)) => return p,
        Ok(Err(e)) => format!("{e:#}"),
        Err(_) => "binding initialization panic".to_owned(),
    };
    if !error.is_null() && len > 0 {
        let n = reason.len().min(len - 1);
        unsafe {
            ptr::copy_nonoverlapping(reason.as_ptr(), error, n);
            error.add(n).write(0)
        }
    }
    ptr::null_mut()
}
#[unsafe(no_mangle)]
pub(crate) extern "C" fn bindings_receiver(
    s: &Session,
    slot: u32,
    object: u64,
    global: bool,
) -> bool {
    let Some(row) = s.plan.slots.get(slot as usize) else {
        return false;
    };
    if global && s.plan.inherits(s.plan.global, row.owner) {
        return true;
    }
    if s.plan.calls[slot as usize].is_static {
        return true;
    }
    let Some(o) = s.objects.get(&object) else {
        return false;
    };
    s.plan
        .classes
        .get(o.interface())
        .is_some_and(|&id| s.plan.inherits(id, row.owner))
}

#[unsafe(no_mangle)]
extern "C" fn bindings_stub(
    session: &mut Session,
    index: u32,
    receiver: u64,
    global: bool,
    handle: &mut u64,
) -> bool {
    let plan = &session.plan;
    let Some(slot) = plan.slots.get(index as usize) else {
        return false;
    };
    if slot.kind != plan::PLACEHOLDER {
        return false;
    }
    *handle = if plan.calls[index as usize].action == Action::Construct {
        let interface = plan.name(plan.interfaces[slot.owner as usize].name);
        let target = plan
            .classes
            .get("EventTarget")
            .is_some_and(|&base| plan.inherits(slot.owner, base));
        session.insert(Object::placeholder(interface, target))
    } else if bindings_receiver(session, index, receiver, global) {
        0
    } else {
        return false;
    };
    let n = session.misses.entry(index).or_default();
    *n = n.saturating_add(1);
    if *n == 1 {
        // Diagnostics are owner-local, independent of Trace. Never convert
        // arguments, invoke a script or fail the JS call on a closed stderr.
        let key = session.plan.diagnostic_key(index);
        if let Some(log) = session.log {
            let text = key.as_bytes();
            unsafe { log(session.log_data, 3, text.as_ptr().cast(), text.len()) };
        } else {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr().lock(),
                "[pyv8c] WARNING: {} is not implemented",
                key.escape_debug()
            );
        }
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_report(session: &mut Session, reset: bool, len: &mut usize) -> *const u8 {
    let mut counts = std::collections::BTreeMap::<String, u64>::new();
    for (&id, &n) in &session.misses {
        let count = counts.entry(session.plan.diagnostic_key(id)).or_default();
        *count = count.saturating_add(n);
    }
    let Ok(data) = serde_json::to_vec(&counts) else {
        return ptr::null();
    };
    if reset {
        session.misses.clear()
    }
    session.report = data;
    *len = session.report.len();
    session.report.as_ptr()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_accepts(s: *const Session, slot: u32, id: u64) -> bool {
    unsafe { s.as_ref() }.is_some_and(|s| s.accepts(slot, id))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_call(
    s: *mut Session,
    slot: u32,
    id: u64,
    args: *const f64,
    count: usize,
    reply: *mut Reply,
) -> bool {
    use crate::diagnostics::{Failure, Reporter};
    let Some(session) = (unsafe { s.as_mut() }) else {
        return false;
    };
    let reporter = Reporter::for_session(session);
    reporter
        .run("call", || {
            if reply.is_null() || count > u32::MAX as usize || (count != 0 && args.is_null()) {
                return Err(Failure::Input("invalid numeric call buffer"));
            }
            if session.plan.calls.get(slot as usize).is_none() {
                return Err(Failure::Input("unknown slot"));
            }
            // Receiver mismatch belongs to the existing V8 TypeError path.
            if !session.accepts(slot, id) {
                return Ok(false);
            }
            let values = if count == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(args, count) }
            };
            let result = session
                .invoke(slot, id, values)
                .ok_or(Failure::Contract("numeric result or argument shape"))?;
            unsafe { reply.write(result) };
            Ok(true)
        })
        .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_release(s: *mut Session, id: u64) {
    if let Some(s) = unsafe { s.as_mut() } {
        let removed = s.objects.remove(&id);
        s.services.release(id);
        s.storage.release(id);
        s.performance.release(id);
        s.crypto.release(id);
        s.geometry.release(id);
        s.effects.release(id);
        s.custom_elements.release(id);
        s.messages
            .release_with_hub(id, &s.storage.profile.broadcast);
        if let Some(obj) = removed
            && obj.interface() == "XMLHttpRequest"
        {
            for timeline in s.timelines.values_mut() {
                timeline.resources.release(id);
            }
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_close(s: *mut Session) {
    if !s.is_null() {
        let mut session = unsafe { Box::from_raw(s) };
        let hub = session.storage.profile.broadcast.clone();
        let realms: Vec<u32> = session.timelines.keys().copied().collect();
        for realm in realms {
            session.messages.retire_with_hub(realm, &hub);
        }
        drop(session);
    }
}
