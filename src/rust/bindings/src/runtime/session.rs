//! Session state is owner-local. Only immutable plans can cross owners.
use super::objects::ObjectStore;
use crate::{Arg, Interface, Member, Plan, Slot, linker};
use anyhow::{Context, Result, ensure};

use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    ptr,
    sync::Arc,
};

#[repr(C)]
pub(crate) struct View {
    version: u32,
    size: u32,
    global: u32,
    count: u32,
    interfaces: *const Interface,
    members: *const Member,
    slots: *const Slot,
    args: *const Arg,
    pub(crate) parameters: *const linker::Parameter,
    strings: *const u8,
}
pub(crate) struct Session {
    pub(crate) plan: Arc<Plan>,
    pub(crate) diagnostic_id: u64,
    pub(crate) objects: ObjectStore,
    pub(crate) timelines: HashMap<u32, crate::runtime::tasks::Timeline>,
    pub(crate) effects: crate::api::events::Effects,
    pub(crate) input: crate::api::input::State,
    pub(crate) custom_elements: crate::api::dom::custom_elements::RegistryState,
    pub(crate) storage: crate::api::storage::State,
    pub(crate) navigator_realms: HashMap<u64, u32>,
    pub(crate) performance: crate::api::performance::State,
    pub(crate) crypto: crate::api::crypto::State,
    pub(crate) navigator: crate::api::navigator::State,
    pub(crate) geometry: crate::api::geometry::State,
    pub(crate) messages: crate::api::messaging::State,
    pub(crate) websockets: crate::api::websocket::State,
    pub(crate) event_sources: crate::api::event_source::State,
    pub(crate) observers: crate::api::observers::State,
    pub(crate) script: crate::bridge::script_ops::ScriptEngine,
    pub(crate) streams: crate::api::streams::State,
    pub(crate) traversal: crate::api::dom::traversal::State,
    pub(crate) history: crate::api::window::history::State,
    pub(crate) rejections: crate::api::events::rejections::State,
    pub(crate) modules: crate::document::modules::Modules,
    pub(crate) dom: crate::runtime::dom::DomState,
    pub(crate) trace: crate::trace::State,
    pub(crate) fields: Vec<Field>,
    pub(crate) extensions: crate::overrides::Extensions,
    pub(crate) misses: HashMap<u32, u64>,
    pub(crate) report: Vec<u8>,
    pub(super) next: u64,
    pub(crate) log: Option<unsafe extern "C" fn(*mut c_void, u8, *const c_char, usize) -> bool>,
    pub(crate) log_data: *mut c_void,
    pub(crate) log_levels: u8,
}

/// Immutable domain view used by read-only binding paths. Keeping these
/// borrows together prevents a getter from accidentally acquiring mutable
/// access to an unrelated owner subsystem while it is inspecting a wrapper.
pub(crate) struct ReadState<'a> {
    pub(crate) plan: &'a Plan,
    pub(crate) objects: &'a ObjectStore,
}
impl Session {
    pub(crate) fn name(&self, offset: u32) -> &str {
        self.plan.name(offset)
    }

    pub(crate) fn read_state(&self) -> ReadState<'_> {
        ReadState {
            plan: &self.plan,
            objects: &self.objects,
        }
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
            linker::Realm::Window
        } else {
            linker::Realm::DedicatedWorker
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
        let p =
            linker::cache::load_realm(unsafe { std::slice::from_raw_parts(archive, size) }, target)
                .with_context(|| format!("{} binding plan", target.name()))?;
        let messages = crate::api::messaging::State::new(worker_id, url, wake, wake_data)
            .context("invalid execution endpoint")?;
        let view = View {
            version: 22,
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
            dom: crate::runtime::dom::DomState::new(p.dom_rules),
            plan: p,
            objects: ObjectStore::default(),
            effects: Default::default(),
            input: Default::default(),
            custom_elements: Default::default(),
            storage: Default::default(),
            navigator_realms: Default::default(),
            performance: Default::default(),
            crypto: Default::default(),
            navigator: Default::default(),
            geometry: Default::default(),
            messages,
            websockets: Default::default(),
            event_sources: Default::default(),
            observers: Default::default(),
            script: Default::default(),
            streams: Default::default(),
            traversal: Default::default(),
            history: Default::default(),
            rejections: Default::default(),
            modules: Default::default(),
            timelines: Default::default(),
            trace: Default::default(),
            fields: Vec::new(),
            extensions: Default::default(),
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
use crate::bridge::dispatch::Field;
