//! Owner-local V8 callbacks. Consume borrowed strings and attributes before returning.
use super::*;
use pyv8c_web::network::http::resolve;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
};
#[repr(C)]
pub(crate) struct ModuleAttr {
    pub key: *const u8,
    pub key_len: usize,
    pub value: *const u8,
    pub value_len: usize,
}

#[repr(C)]
pub(crate) struct ModuleRequestInput {
    pub specifier: *const u8,
    pub specifier_len: usize,
    pub attrs: *const ModuleAttr,
    pub attrs_len: usize,
    pub phase: u32,
    pub reserved: u32,
}

const _: () = assert!(size_of::<ModuleAttr>() == 32 && size_of::<ModuleRequestInput>() == 40);

unsafe fn read_utf8<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if len == 0 {
        return Some("");
    }
    if ptr.is_null() || len > isize::MAX as usize {
        return None;
    }
    std::str::from_utf8(unsafe { slice::from_raw_parts(ptr, len) }).ok()
}

unsafe fn parse_import_attributes(
    attrs: *const ModuleAttr,
    len: usize,
) -> Result<ModuleType, String> {
    if len == 0 {
        return Ok(ModuleType::JavaScript);
    }
    if attrs.is_null() || len > isize::MAX as usize / size_of::<ModuleAttr>() {
        return Err("Invalid import attributes".into());
    }
    let slice = unsafe { slice::from_raw_parts(attrs, len) };
    if slice.len() > 1 {
        return Err("Unsupported import attributes".into());
    }
    let attr = &slice[0];
    let key = unsafe { read_utf8(attr.key, attr.key_len) }
        .ok_or_else(|| "Invalid import attribute key".to_owned())?;
    let value = unsafe { read_utf8(attr.value, attr.value_len) }
        .ok_or_else(|| "Invalid import attribute value".to_owned())?;
    if key == "type" && value == "json" {
        Ok(ModuleType::Json)
    } else {
        Err(format!(
            "Failed to load module: unsupported import attribute \"{key}: {value}\"."
        ))
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_module_compiled(
    session: &mut Session,
    realm: Realm,
    module_id: u64,
    ok: bool,
    requests: *const ModuleRequestInput,
    count: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if !ok {
            if let Some(state) = session.modules.realms.get_mut(&realm)
                && let Some(record) = state.records.get_mut(&module_id)
            {
                record.status = ModuleStatus::CompileError;
            }
            session.advance_module_graphs(realm);
            return true;
        }
        if count > isize::MAX as usize / size_of::<ModuleRequestInput>()
            || (count != 0 && requests.is_null())
        {
            return false;
        }
        let reqs = if count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(requests, count) }
        };
        let (base_url, credentials) = {
            let Some(record) = session
                .modules
                .realms
                .get(&realm)
                .and_then(|s| s.records.get(&module_id))
            else {
                return false;
            };
            (record.response_url.clone(), record.credentials)
        };
        let Ok(base) = Url::parse(&base_url) else {
            if let Some(record) = session
                .modules
                .realms
                .get_mut(&realm)
                .and_then(|s| s.records.get_mut(&module_id))
            {
                record.status = ModuleStatus::ResolveError("Invalid module base URL.".into());
            }
            session.advance_module_graphs(realm);
            return true;
        };

        // Validate and resolve all requests before dispatching fetches for any dependency.
        let mut resolved = Vec::with_capacity(reqs.len());
        let mut resolve_error = None;
        {
            let state = session.modules.realms.entry(realm).or_default();
            for req in reqs {
                if req.phase != 0 {
                    resolve_error = Some("Unsupported module import phase.".to_owned());
                    break;
                }
                let Some(spec) = (unsafe { read_utf8(req.specifier, req.specifier_len) }) else {
                    resolve_error = Some("Invalid module specifier.".to_owned());
                    break;
                };
                let kind = match unsafe { parse_import_attributes(req.attrs, req.attrs_len) } {
                    Ok(k) => k,
                    Err(msg) => {
                        resolve_error = Some(msg);
                        break;
                    }
                };
                match state.import_map.resolve(spec, &base, true) {
                    Ok(url) => resolved.push((url, kind)),
                    Err(msg) => {
                        resolve_error = Some(msg);
                        break;
                    }
                }
            }
        }
        if let Some(msg) = resolve_error {
            if let Some(record) = session
                .modules
                .realms
                .get_mut(&realm)
                .and_then(|s| s.records.get_mut(&module_id))
            {
                record.status = ModuleStatus::ResolveError(msg);
            }
            session.advance_module_graphs(realm);
            return true;
        }
        let mut deps = Vec::with_capacity(resolved.len());
        for (url, kind) in resolved {
            deps.push(session.ensure_module(realm, url, kind, credentials, String::new()));
        }
        if let Some(record) = session
            .modules
            .realms
            .get_mut(&realm)
            .and_then(|s| s.records.get_mut(&module_id))
        {
            record.status = ModuleStatus::Compiled { deps, ready: false };
        }
        session.advance_module_graphs(realm);
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn bindings_module_dep(
    session: &Session,
    realm: Realm,
    module_id: u64,
    index: usize,
) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(record) = session
            .modules
            .realms
            .get(&realm)
            .and_then(|s| s.records.get(&module_id))
        else {
            return 0;
        };
        match &record.status {
            ModuleStatus::Compiled { deps, .. } => deps.get(index).copied().unwrap_or(0),
            _ => 0,
        }
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_module_meta_url(
    session: &Session,
    realm: Realm,
    module_id: u64,
    url: *mut *const u8,
    len: *mut usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if url.is_null() || len.is_null() {
            return false;
        }
        let Some(record) = session
            .modules
            .realms
            .get(&realm)
            .and_then(|s| s.records.get(&module_id))
        else {
            return false;
        };
        unsafe {
            *url = record.response_url.as_ptr();
            *len = record.response_url.len();
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_module_resolve(
    session: &mut Session,
    realm: Realm,
    base: *const u8,
    base_len: usize,
    specifier: *const u8,
    spec_len: usize,
    out: *mut *const u8,
    out_len: *mut usize,
    is_error: *mut bool,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() || out_len.is_null() || is_error.is_null() {
            return false;
        }
        let Some(base_str) = (unsafe { read_utf8(base, base_len) }) else {
            return false;
        };
        let Some(spec_str) = (unsafe { read_utf8(specifier, spec_len) }) else {
            return false;
        };
        let base_url = match Url::parse(base_str) {
            Ok(u) => u,
            Err(_) => {
                session.modules.reply_buf = "Invalid module base URL.".into();
                unsafe {
                    *out = session.modules.reply_buf.as_ptr();
                    *out_len = session.modules.reply_buf.len();
                    *is_error = true;
                }
                return true;
            }
        };
        let state = session.modules.realms.entry(realm).or_default();
        match state.import_map.resolve(spec_str, &base_url, false) {
            Ok(url) => {
                session.modules.reply_buf = url.into();
                unsafe { *is_error = false };
            }
            Err(msg) => {
                session.modules.reply_buf = msg;
                unsafe { *is_error = true };
            }
        }
        unsafe {
            *out = session.modules.reply_buf.as_ptr();
            *out_len = session.modules.reply_buf.len();
        }
        true
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_dynamic_import(
    session: &mut Session,
    realm: Realm,
    credential_tag: u32,
    referrer: *const u8,
    referrer_len: usize,
    specifier: *const u8,
    spec_len: usize,
    attrs: *const ModuleAttr,
    attrs_len: usize,
    ticket_out: *mut u64,
    error_out: *mut *const u8,
    error_len: *mut usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if ticket_out.is_null() || error_out.is_null() || error_len.is_null() {
            return false;
        }
        let set_err = |session: &mut Session, msg: String| {
            session.modules.reply_buf = msg;
            unsafe {
                *error_out = session.modules.reply_buf.as_ptr();
                *error_len = session.modules.reply_buf.len();
            }
            false
        };
        let Some(ref_str) = (unsafe { read_utf8(referrer, referrer_len) }) else {
            return set_err(session, "Invalid referrer URL.".into());
        };
        let Some(spec_str) = (unsafe { read_utf8(specifier, spec_len) }) else {
            return set_err(session, "Invalid module specifier.".into());
        };
        let kind = match unsafe { parse_import_attributes(attrs, attrs_len) } {
            Ok(k) => k,
            Err(msg) => return set_err(session, msg),
        };
        if !session.timelines.contains_key(&realm) {
            return set_err(session, "Module realm retired.".into());
        }
        let credentials = match credential_tag {
            x if x == Credentials::SameOrigin as u32 => Credentials::SameOrigin,
            x if x == Credentials::Include as u32 => Credentials::Include,
            x if x == Credentials::Omit as u32 => Credentials::Omit,
            _ => return set_err(session, "Invalid module credentials.".into()),
        };
        let fallback = if ref_str.is_empty() {
            session.module_fallback_base(realm)
        } else {
            Some(ref_str.to_owned())
        };
        let base_url = match fallback.as_deref().and_then(|s| resolve(s, None).ok()) {
            Some(u) => u,
            None => return set_err(session, "Failed to resolve module base URL.".into()),
        };
        let target_url = match session
            .modules
            .realms
            .entry(realm)
            .or_default()
            .import_map
            .resolve(spec_str, &base_url, true)
        {
            Ok(url) => url,
            Err(msg) => return set_err(session, msg),
        };
        let mod_id = session.ensure_module(realm, target_url, kind, credentials, String::new());
        let ticket = session.allocate_id();
        session
            .modules
            .realms
            .entry(realm)
            .or_default()
            .dynamic_imports
            .push(PendingRoot {
                ticket,
                root_module: mod_id,
            });
        session.advance_module_graphs(realm);
        unsafe { *ticket_out = ticket };
        true
    }))
    .unwrap_or(false)
}
