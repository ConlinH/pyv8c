//! Storage wrappers are Realm-local. The Profile shares each origin's UTF-16
//! map and borrows the host's read-only view of the transport cookie jar.
use crate::runtime::objects::Cleanup;
use crate::{
    bridge::arguments::{Arg, Input, Inputs, Return},
    runtime::session::Session,
};
use pyv8c_web::{
    Action,
    runtime::storage::{Namespace, Storage},
};
use std::{collections::HashMap, ffi::c_void, sync::Arc};

type Sink = unsafe extern "C" fn(*mut c_void, *const u8, usize);
type ReadCookies = unsafe extern "C" fn(*const c_void, *const u8, usize, Sink, *mut c_void) -> bool;
type WriteCookies = unsafe extern "C" fn(*const c_void, *const u8, usize, *const u8, usize) -> bool;
type FetchResource = unsafe extern "C" fn(
    *const c_void,
    *const u8,
    usize,
    *const u8,
    usize,
    *mut u16,
    Sink,
    *mut c_void,
    Sink,
    *mut c_void,
) -> bool;

#[derive(Clone, Default)]
pub(crate) struct Profile {
    local: Arc<Namespace>,
    pub(crate) broadcast: Arc<crate::api::messaging::BroadcastHub>,
    read: Option<ReadCookies>,
    write: Option<WriteCookies>,
    jar: *const c_void,
    fetch: Option<FetchResource>,
    host: *const c_void,
}

impl Profile {
    pub(crate) fn cookies(&self, url: &str, out: &mut Vec<u16>) -> Option<()> {
        unsafe extern "C" fn copy(data: *mut c_void, bytes: *const u8, len: usize) {
            // The sink is synchronous. The immutable UTF-8 view is borrowed
            // only for this call, and the host never retains our allocation.
            let result = unsafe { &mut *data.cast::<(&mut Vec<u16>, bool)>() };
            if bytes.is_null() || len > isize::MAX as usize {
                return;
            }
            let Ok(text) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, len) })
            else {
                return;
            };
            if result.0.try_reserve(len).is_ok() {
                result.0.extend(text.encode_utf16());
                result.1 = true;
            }
        }
        out.clear();
        let Some(read) = self.read else {
            return Some(());
        };
        let mut result = (out, false);
        let ok = unsafe {
            read(
                self.jar,
                url.as_ptr(),
                url.len(),
                copy,
                std::ptr::from_mut(&mut result).cast(),
            )
        };
        (ok && result.1).then_some(())
    }

    pub(crate) fn set_cookie(&self, url: &str, value: &str) -> Option<()> {
        let Some(write) = self.write else {
            return Some(());
        };
        let ok = unsafe {
            write(
                self.jar,
                url.as_ptr(),
                url.len(),
                value.as_ptr(),
                value.len(),
            )
        };
        ok.then_some(())
    }

    pub(crate) fn fetch_sync(&self, url: &str, referrer: &str) -> Option<(u16, String, Vec<u8>)> {
        unsafe extern "C" fn copy_bytes(data: *mut c_void, bytes: *const u8, len: usize) {
            if len == 0 || bytes.is_null() || len > isize::MAX as usize {
                return;
            }
            let buf = unsafe { &mut *data.cast::<Vec<u8>>() };
            let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
            buf.extend_from_slice(slice);
        }
        let fetch = self.fetch?;
        if self.host.is_null() {
            return None;
        }
        let mut status: u16 = 0;
        let mut ct_bytes: Vec<u8> = Vec::new();
        let mut body: Vec<u8> = Vec::new();
        let ok = unsafe {
            fetch(
                self.host,
                url.as_ptr(),
                url.len(),
                referrer.as_ptr(),
                referrer.len(),
                &mut status,
                copy_bytes,
                std::ptr::from_mut(&mut ct_bytes).cast(),
                copy_bytes,
                std::ptr::from_mut(&mut body).cast(),
            )
        };
        if !ok {
            return None;
        }
        let content_type = String::from_utf8_lossy(&ct_bytes).into_owned();
        Some((status, content_type, body))
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub profile: Profile,
    page: Namespace,
    wrappers: HashMap<(u32, bool), u64>,
    managers: HashMap<u32, u64>,
    manager_realms: HashMap<u64, u32>,
}

impl State {
    pub fn release(&mut self, id: u64) {
        if let Some(realm) = self.manager_realms.remove(&id)
            && self.managers.get(&realm) == Some(&id)
        {
            self.managers.remove(&realm);
        }
    }
    pub fn retire(&mut self, realm: u32, objects: &mut crate::runtime::objects::ObjectStore) {
        for local in [true, false] {
            if let Some(id) = self.wrappers.remove(&(realm, local))
                && let Some(object) = objects.get_mut(&id)
            {
                Storage::revoke(object);
            }
        }
        if let Some(id) = self.managers.remove(&realm) {
            self.manager_realms.remove(&id);
        }
    }
}

// Both ends of the lease are inside the engine DLL. The SDK and PyO3 only
// pass the opaque pointer to a new page while holding their own Arc.
#[unsafe(no_mangle)]
extern "C" fn nr_engine_profile_create(
    read: Option<ReadCookies>,
    write: Option<WriteCookies>,
    jar: *const c_void,
    fetch: Option<FetchResource>,
    host: *const c_void,
) -> *mut Profile {
    if read.is_none() || write.is_none() || jar.is_null() {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(Profile {
        read,
        write,
        jar,
        fetch,
        host,
        ..Default::default()
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nr_engine_profile_destroy(profile: *mut Profile) {
    if !profile.is_null() {
        drop(unsafe { Box::from_raw(profile) });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nr_engine_profile_storage_load(
    profile: *mut Profile,
    data: *const u8,
    size: usize,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(profile) = (unsafe { profile.as_ref() }) else {
            return false;
        };
        if size > isize::MAX as usize || (size != 0 && data.is_null()) {
            return false;
        }
        if size == 0 {
            return true;
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, size) };
        let Ok(entries) = serde_json::from_slice::<Vec<(String, Vec<(Vec<u16>, Vec<u16>)>)>>(bytes)
        else {
            return false;
        };
        profile.local.load_snapshot(entries);
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nr_engine_profile_storage_export(
    profile: *const Profile,
    sink: Option<Sink>,
    data: *mut c_void,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (Some(profile), Some(sink)) = (unsafe { profile.as_ref() }, sink) else {
            return false;
        };
        let snapshot = profile.local.export_snapshot();
        let Ok(bytes) = serde_json::to_vec(&snapshot) else {
            return false;
        };
        unsafe { sink(data, bytes.as_ptr(), bytes.len()) };
        true
    }))
    .unwrap_or(false)
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    use Input::*;
    Some(match (owner, key, action) {
        ("Window", "localStorage" | "sessionStorage", Get)
        | ("Navigator" | "WorkerNavigator", "storage", Get)
        | ("StorageManager", "estimate" | "persisted" | "persist", Method)
        | ("Storage", "length", Get)
        | ("Storage", "clear", Method) => &[],
        ("DeprecatedStorageQuota", "queryUsageAndQuota", Method) => &[
            Callback("StorageUsageCallback"),
            Optional(&Nullable(&Callback("StorageErrorCallback")), None),
        ],
        ("DeprecatedStorageQuota", "requestQuota", Method) => &[
            UnsignedInteger,
            Optional(&Nullable(&Callback("StorageQuotaCallback")), None),
            Optional(&Nullable(&Callback("StorageErrorCallback")), None),
        ],
        ("Storage", "key", Method) => &[Unsigned],
        ("Storage", "getItem" | "removeItem", Method) => &[Text],
        ("Storage", "setItem", Method) => &[Text, Text],
        _ => return None,
    })
}

pub(crate) const UNAVAILABLE: &str = "Storage is unavailable for this origin.";
pub(crate) const QUOTA_ERROR: &str = "The storage quota has been exceeded.";
const MANAGER_UNAVAILABLE: &str = "StorageManager is unavailable for this origin.";

pub(crate) fn execute(
    s: &mut Session,
    owner: &str,
    key: &str,
    realm: u32,
    receiver: u64,
    args: &[Arg<'_>],
) -> Option<Return> {
    if matches!(owner, "Navigator" | "WorkerNavigator") && key == "storage" {
        let nav_realm = *s.navigator_realms.get(&receiver)?;
        if let Some(&id) = s.storage.managers.get(&nav_realm)
            && s.objects.contains_key(&id)
        {
            return Some(Return::SameObject(id));
        }
        let id = s.insert_owned(
            Cleanup::Storage,
            pyv8c_web::object::Object::host_object("StorageManager"),
        );
        s.storage.managers.insert(nav_realm, id);
        s.storage.manager_realms.insert(id, nav_realm);
        return Some(Return::SameObject(id));
    }
    if owner == "DeprecatedStorageQuota" {
        let request = key == "requestQuota";
        let index = u32::from(request);
        let origin = s
            .dom
            .loading
            .serialized_origin(realm)
            .filter(|&o| o != "null");
        let (argument, values) = match origin {
            None => {
                let name = if request {
                    "AbortError"
                } else {
                    "NotSupportedError"
                };
                (index + 1, serde_json::json!([{"name":name}]))
            }
            Some(_) if request => {
                let Arg::Number(n) = args.first()? else {
                    return None;
                };
                let amount = if n.is_finite() {
                    n.trunc().rem_euclid(18446744073709551616.0) as u64
                } else {
                    0
                };
                (
                    index,
                    serde_json::json!([amount.min(pyv8c_web::runtime::storage::QUOTA as u64)]),
                )
            }
            Some(origin) => (
                index,
                serde_json::json!([
                    s.storage.profile.local.usage(origin),
                    pyv8c_web::runtime::storage::QUOTA
                ]),
            ),
        };
        return Some(Return::Callback(argument, values.to_string()));
    }
    if owner == "StorageManager" {
        let Some(&mgr_realm) = s.storage.manager_realms.get(&receiver) else {
            return Some(Return::TypeError(MANAGER_UNAVAILABLE));
        };
        if !s.timelines.contains_key(&mgr_realm) {
            return Some(Return::TypeError(MANAGER_UNAVAILABLE));
        }
        let origin = s
            .dom
            .loading
            .serialized_origin(mgr_realm)
            .or_else(|| s.messages.worker().map(|w| w.origin.as_str()));
        let Some(origin) = origin.filter(|&o| o != "null") else {
            return Some(Return::TypeError(MANAGER_UNAVAILABLE));
        };
        use crate::bridge::result::Read;
        return Some(match key {
            "estimate" => {
                let usage = s.storage.profile.local.usage(origin);
                Return::Deferred(Read::Json(format!(
                    r#"{{"quota":{},"usage":{}}}"#,
                    pyv8c_web::runtime::storage::QUOTA,
                    usage
                )))
            }
            "persisted" | "persist" => Return::Deferred(Read::Boolean(false)),
            _ => return None,
        });
    }
    if owner == "Window" {
        let local = key == "localStorage";
        let pair = (realm, local);
        if let Some(&id) = s.storage.wrappers.get(&pair)
            && s.objects.contains_key(&id)
        {
            return Some(Return::SameObject(id));
        }
        let Some(origin) = s.dom.loading.serialized_origin(realm) else {
            return Some(Return::Null);
        };
        if origin == "null" {
            return Some(Return::Exception("SecurityError", UNAVAILABLE));
        };
        let namespace = if local {
            &*s.storage.profile.local
        } else {
            &s.storage.page
        };
        let id = s.insert(namespace.open(origin));
        s.storage.wrappers.insert(pair, id);
        return Some(Return::SameObject(id));
    }
    let Some(mut area) = Storage::area(s.objects.get(&receiver)?) else {
        return Some(Return::Exception("SecurityError", UNAVAILABLE));
    };
    let item = |v: Option<&[u16]>| v.map_or(Return::Null, |s| Return::Text(s.to_vec()));
    Some(match (key, args) {
        ("length", []) => Return::Number(area.keys().len() as f64),
        ("key", [Arg::Number(n)]) => {
            let index = n.trunc().rem_euclid(4294967296.) as u32;
            item(area.keys().nth(index as usize))
        }
        ("getItem", [Arg::Text(name)]) => item(area.get(name)),
        ("setItem", [Arg::Text(name), Arg::Text(value)]) => {
            if !area.set(name, value) {
                return Some(Return::Exception("QuotaExceededError", QUOTA_ERROR));
            }
            Return::Undefined
        }
        ("removeItem", [Arg::Text(name)]) => {
            area.remove(name);
            Return::Undefined
        }
        ("clear", []) => {
            area.clear();
            Return::Undefined
        }
        _ => return None,
    })
}
