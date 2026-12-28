//! Native handles are leases on the same host-client owners used by PyO3.
//! No V8 handles or borrowed configuration bytes escape into this directory.
use crate::{
    CLOSED, INVALID, Reply, call,
    config::{Config, Entry},
    host,
};
use host::{Network, Owner};
use pyv8c_core::Environment;
use pyv8c_host_client::Override;
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char},
    sync::{Arc, Mutex},
};

type Id = u64;
struct Browser {
    config: Arc<Config>,
    directory: Mutex<Directory>,
    // Serialize close calls without blocking a caller that submits to a page.
    closing: Mutex<()>,
}
#[derive(Default)]
struct Directory {
    next: Id,
    closed: bool,
    profiles: BTreeMap<Id, Profile>,
}
struct Profile {
    closed: bool,
    context: ProfileContext,
    pages: BTreeMap<Id, Arc<Owner>>,
}
/// Profile-owned state shared by every page in the profile. The context is
/// immutable after creation, so page construction cannot accidentally mix a
/// network session or environment from another profile.
struct ProfileContext {
    environment: Environment,
    network: Network,
    state: Arc<host::ProfileState>,
}
/// Fully resolved page inputs. It is built once at the SDK boundary and then
/// moved into the owner thread, keeping page assembly out of the C ABI calls.
struct PageConfig {
    idl: Arc<[u8]>,
    environment: CString,
    overrides: Vec<Override>,
    network: Network,
    profile_state: Arc<host::ProfileState>,
}
impl PageConfig {
    fn from_profile(browser: &Browser, profile: &Profile, entries: &[Entry]) -> Result<Self, i32> {
        let (overrides, environment) = browser
            .config
            .overrides(entries, &profile.context.environment)
            .map_err(|_| INVALID)?;
        Ok(Self {
            idl: browser.config.bytes.clone(),
            environment: CString::new(environment.json()).map_err(|_| INVALID)?,
            overrides,
            network: profile.context.network.clone(),
            profile_state: profile.context.state.clone(),
        })
    }
}
pub(super) struct Page {
    pub owner: Arc<Owner>,
    pub id: Id,
    profile: Id,
}
impl Directory {
    fn allocate(&mut self) -> Result<Id, i32> {
        if self.closed {
            return Err(CLOSED);
        }
        self.next = self.next.checked_add(1).ok_or(2)?;
        Ok(self.next)
    }
    fn active(&mut self, id: Id) -> Result<&mut Profile, i32> {
        self.profiles
            .get_mut(&id)
            .filter(|p| !p.closed)
            .ok_or(CLOSED)
    }
}
impl Browser {
    fn close(&self, profile: Option<Id>) -> Result<(), i32> {
        if host::in_callback() {
            return Err(INVALID);
        }
        let _closing = self.closing.lock().unwrap();
        let mut dir = self.directory.lock().unwrap();
        if profile.is_none() {
            dir.closed = true;
        }
        let mut pages = Vec::new();
        let mut networks = Vec::new();
        for (id, p) in &mut dir.profiles {
            if profile.is_none_or(|selected| selected == *id) {
                p.closed = true;
                pages.extend(p.pages.values().cloned());
                networks.push(p.context.network.clone());
            }
        }
        drop(dir);
        for page in &pages {
            page.request_close()
        }
        for network in networks {
            network.close()
        }
        // Retryable: keep leases if a blocking extension prevented joining.
        let mut result = Ok(());
        for page in pages {
            if page.close().is_err() {
                result = Err(14);
            }
        }
        result?;
        let mut dir = self.directory.lock().unwrap();
        if let Some(id) = profile {
            dir.profiles.remove(&id);
        } else {
            dir.profiles.clear();
        }
        Ok(())
    }
}
#[unsafe(no_mangle)]
extern "C" fn nr_browser_create(
    config: Option<&Arc<Config>>,
    out: Option<&mut *mut Browser>,
) -> i32 {
    call(|| {
        let out = out.ok_or(INVALID)?;
        *out = std::ptr::null_mut();
        *out = Box::into_raw(Box::new(Browser {
            config: config.ok_or(INVALID)?.clone(),
            directory: Mutex::default(),
            closing: Mutex::new(()),
        }));
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_browser_close(browser: Option<&Browser>) -> i32 {
    call(|| browser.ok_or(INVALID)?.close(None))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_browser_destroy(browser: *mut Browser) {
    if !browser.is_null() {
        call(|| unsafe { Box::from_raw(browser) }.close(None));
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_profile_create(
    browser: Option<&Browser>,
    ua: *const c_char,
    language: *const c_char,
    out: Option<&mut Reply>,
) -> i32 {
    call(|| {
        let browser = browser.ok_or(INVALID)?;
        let out = out.ok_or(INVALID)?;
        if ua.is_null() || language.is_null() {
            return Err(INVALID);
        }
        let env = browser
            .config
            .network_environment(
                unsafe { CStr::from_ptr(ua) }
                    .to_str()
                    .map_err(|_| INVALID)?,
                unsafe { CStr::from_ptr(language) }
                    .to_str()
                    .map_err(|_| INVALID)?,
            )
            .map_err(|_| INVALID)?;
        let network = Network::with_environment(env.clone()).map_err(|_| INVALID)?;
        let mut dir = browser.directory.lock().unwrap();
        let id = dir.allocate()?;
        dir.profiles.insert(
            id,
            Profile {
                closed: false,
                context: ProfileContext {
                    state: host::ProfileState::new(&network).map_err(|_| INVALID)?,
                    network,
                    environment: env,
                },
                pages: BTreeMap::new(),
            },
        );
        *out = Reply::new(0, id, vec![]);
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_profile_close(browser: Option<&Browser>, id: Id) -> i32 {
    call(|| {
        if id == 0 {
            Err(INVALID)
        } else {
            browser.ok_or(INVALID)?.close(Some(id))
        }
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_profile_diagnostics(
    browser: Option<&Browser>,
    id: Id,
    reset: bool,
    out: Option<&mut Reply>,
) -> i32 {
    call(|| {
        let out = out.ok_or(INVALID)?;
        let pages: Vec<_> = browser
            .ok_or(INVALID)?
            .directory
            .lock()
            .unwrap()
            .active(id)?
            .pages
            .values()
            .cloned()
            .collect();
        let mut merged = BTreeMap::<String, u64>::new();
        for page in pages {
            let report = page.diagnostics(reset).map_err(|_| CLOSED)?;
            for (key, n) in
                serde_json::from_str::<BTreeMap<String, u64>>(&report).map_err(|_| INVALID)?
            {
                let total = merged.entry(key).or_default();
                *total = total.saturating_add(n);
            }
        }
        *out = Reply::new(0, 0, serde_json::to_vec(&merged).map_err(|_| INVALID)?);
        Ok(())
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn nr_page_create(
    browser: Option<&Browser>,
    profile: Id,
    entries: *const Entry,
    count: usize,
    endpoint: Option<&mut *mut Page>,
    out: Option<&mut Reply>,
) -> i32 {
    call(|| {
        let browser = browser.ok_or(INVALID)?;
        let endpoint = endpoint.ok_or(INVALID)?;
        *endpoint = std::ptr::null_mut();
        let out = out.ok_or(INVALID)?;
        if count > isize::MAX as usize / size_of::<Entry>() || host::in_callback() {
            return Err(INVALID);
        }
        let entries = if count == 0 {
            &[]
        } else if entries.is_null() || !entries.is_aligned() {
            return Err(INVALID);
        } else {
            unsafe { std::slice::from_raw_parts(entries, count) }
        };
        let mut dir = browser.directory.lock().unwrap();
        let id = dir.allocate()?;
        let target = dir.active(profile)?;
        // Starting the initial blank context does not execute user code. The
        // reservation and publication must be atomic with respect to close.
        let page_config = PageConfig::from_profile(browser, target, entries)?;
        let owner = Arc::new(
            Owner::start(
                page_config.idl,
                Some(page_config.environment),
                page_config.overrides,
                None,
                Some(page_config.network),
                Some(page_config.profile_state),
                None,
            )
            .map_err(|_| INVALID)?,
        );
        target.pages.insert(id, owner.clone());
        *endpoint = Box::into_raw(Box::new(Page { owner, id, profile }));
        *out = Reply::new(0, id, vec![]);
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_document_replace(page: Option<&Page>, id: Id, out: Option<&mut Reply>) -> i32 {
    call(|| {
        let page = page.ok_or(INVALID)?;
        let out = out.ok_or(INVALID)?;
        if page.id != id {
            return Err(CLOSED);
        }
        *out = match page.owner.replace_document() {
            Ok(generation) => Reply::new(0, generation, vec![]),
            Err(host::Error::Closed) => Reply::new(CLOSED, 0, vec![]),
            Err(host::Error::StaleDocument) => Reply::new(11, 0, vec![]),
            Err(host::Error::Timeout) => Reply::new(14, 0, vec![]),
            Err(host::Error::Failed(s)) => Reply::new(INVALID, 0, s.into_bytes()),
        };
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_page_close(browser: Option<&Browser>, profile: Id, page: Option<&Page>) -> i32 {
    call(|| {
        let browser = browser.ok_or(INVALID)?;
        let page = page.ok_or(INVALID)?;
        if page.profile != profile || host::in_callback() {
            return Err(INVALID);
        }
        let _closing = browser.closing.lock().unwrap();
        let mut dir = browser.directory.lock().unwrap();
        let Some(p) = dir.profiles.get_mut(&profile) else {
            return Ok(());
        };
        let Some(owner) = p.pages.get(&page.id) else {
            return Ok(());
        };
        if !Arc::ptr_eq(owner, &page.owner) {
            return Err(INVALID);
        }
        drop(dir);
        page.owner.close().map_err(|_| 14)?;
        if let Some(p) = browser.directory.lock().unwrap().profiles.get_mut(&profile) {
            p.pages.remove(&page.id);
        }
        Ok(())
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_page_destroy(page: *mut Page) {
    if !page.is_null() {
        call(|| {
            drop(unsafe { Box::from_raw(page) });
            Ok(())
        });
    }
}
