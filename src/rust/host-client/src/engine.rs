//! The owner alone may create, evaluate or drop a session. The only shared
//! capability is an interrupt, borrowed while the current ticket is published.
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use crate::logging::{Event as LogEvent, Level as LogLevel, LogContext};
use crate::overrides::{Entry, Override};
use crate::owner::Wake;
use crate::resource_abi as abi;
mod resources;
#[allow(unused_imports)]
pub(crate) use resources::{Resource, ResourceReply};
pub(crate) type Sink = unsafe extern "C" fn(*mut c_void, *const u8, usize);
type LogSink = unsafe extern "C" fn(*mut c_void, u8, *const c_char, usize) -> bool;
unsafe extern "C" {
    pub fn nr_engine_abi() -> u32;
    pub fn nr_engine_catalog_idl(idl: *const u8, len: usize, sink: Sink, data: *mut c_void) -> i32;
    pub fn nr_engine_initialize(directory: *const c_char) -> i32;
    pub fn nr_engine_shutdown() -> i32;
    #[cfg(feature = "navigation")]
    fn nr_engine_profile_create(
        read: unsafe extern "C" fn(*const c_void, *const u8, usize, Sink, *mut c_void) -> bool,
        write: unsafe extern "C" fn(*const c_void, *const u8, usize, *const u8, usize) -> bool,
        jar: *const c_void,
        fetch: Option<
            unsafe extern "C" fn(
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
            ) -> bool,
        >,
        host: *const c_void,
    ) -> *mut c_void;
    fn nr_engine_profile_destroy(profile: *mut c_void);
    #[cfg(feature = "navigation")]
    fn nr_engine_profile_storage_load(profile: *mut c_void, data: *const u8, size: usize) -> bool;
    #[cfg(feature = "navigation")]
    fn nr_engine_profile_storage_export(
        profile: *const c_void,
        sink: Sink,
        data: *mut c_void,
    ) -> bool;
    fn nr_engine_create(
        idl: *const u8,
        idl_len: usize,
        environment: *const c_char,
        entries: *const Entry,
        count: usize,
        out: *mut *mut c_void,
        sink: Sink,
        data: *mut c_void,
        worker_id: u64,
        worker_url: *const c_char,
        wake: unsafe extern "C" fn(*mut c_void),
        wake_data: *mut c_void,
        log: Option<LogSink>,
        log_data: *mut c_void,
        profile: *const c_void,
    ) -> i32;
    fn nr_engine_eval(
        page: *mut c_void,
        source: *const u8,
        len: usize,
        filename: *const u8,
        filename_len: usize,
        mode: u8,
        sink: Sink,
        data: *mut c_void,
    ) -> i32;
    #[cfg(feature = "navigation")]
    fn nr_engine_promise(
        page: *mut c_void,
        ticket: u64,
        op: u8,
        source: *const u8,
        len: usize,
        sink: Sink,
        data: *mut c_void,
    ) -> i32;
    fn nr_engine_selector_matches(
        page: *mut c_void,
        selector: *const u8,
        len: usize,
        sink: Sink,
        data: *mut c_void,
    ) -> i32;
    fn nr_engine_input(
        page: *mut c_void,
        command: *const u8,
        len: usize,
        sink: Sink,
        data: *mut c_void,
    ) -> i32;
    fn nr_engine_diagnostics(page: *mut c_void, reset: bool, sink: Sink, data: *mut c_void) -> i32;
    fn nr_engine_trace(
        page: *mut c_void,
        command: *const u8,
        len: usize,
        sink: Sink,
        data: *mut c_void,
    ) -> i32;
    fn nr_engine_task_wait(page: *mut c_void) -> u64;
    fn nr_engine_resources(
        page: *mut c_void,
        emit: unsafe extern "C" fn(*mut c_void, *const abi::Command),
        data: *mut c_void,
    ) -> bool;
    fn nr_engine_resource_complete(
        page: *mut c_void,
        ticket: u64,
        response: *mut abi::Response,
    ) -> bool;
    fn nr_engine_task_run(page: *mut c_void, sink: Sink, data: *mut c_void) -> i32;
    fn nr_engine_interrupt(page: *mut c_void);
    fn nr_engine_drain_extensions(page: *mut c_void, sink: Sink, out: *mut c_void);
    fn nr_engine_reset(page: *mut c_void);
    fn nr_engine_destroy(page: *mut c_void);
    #[cfg(feature = "navigation")]
    fn nr_engine_commit(
        page: *mut c_void,
        bytes: *const u8,
        len: usize,
        elapsed_ns: u64,
        sink: Sink,
        data: *mut c_void,
    ) -> i32;
    #[cfg(feature = "navigation")]
    fn nr_engine_cancel_load(page: *mut c_void);
}

pub(crate) unsafe extern "C" fn collect(data: *mut c_void, text: *const u8, size: usize) {
    if size != 0 {
        let bytes = unsafe { std::slice::from_raw_parts(text, size) };
        let output = unsafe { &mut *data.cast::<Result<String, std::str::Utf8Error>>() };
        // The engine replaces lone UTF-16 surrogates before emitting UTF-8.
        // Reject a broken ABI contract rather than silently rewriting bytes.
        if output.is_ok() {
            *output = std::str::from_utf8(bytes).map(str::to_owned);
        }
    }
}

pub(crate) enum TaskWait {
    #[cfg(feature = "navigation")]
    DomContentLoaded,
    #[cfg(feature = "navigation")]
    Loaded,
    Resources,
    Exit,
    Deadline(Duration),
    Idle,
}

#[cfg(feature = "navigation")]
#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct DocumentMeta {
    pub url: String,
    pub origin: String,
}

pub(crate) enum TaskError {
    Terminated,
    Failed(String),
}

// Only the engine DLL dereferences this opaque lease. Pages can acquire
// independent references concurrently, even after the last page has closed.
pub struct ProfileState {
    ptr: NonNull<c_void>,
    #[cfg(feature = "navigation")]
    _cookies: Arc<pyv8c_core::CookieJar>,
    #[cfg(feature = "navigation")]
    _network: Arc<pyv8c_core::Session>,
}
unsafe impl Send for ProfileState {}
unsafe impl Sync for ProfileState {}
#[cfg(feature = "navigation")]
impl ProfileState {
    pub fn new(network: &crate::Network) -> Result<Arc<Self>, String> {
        // The opaque address is dereferenced only on this side of the ABI.
        // CookieJar::script_value releases the lock before the output sink.
        unsafe extern "C" fn read(
            jar: *const c_void,
            url: *const u8,
            len: usize,
            emit: Sink,
            data: *mut c_void,
        ) -> bool {
            std::panic::catch_unwind(|| {
                if jar.is_null() || url.is_null() || len > isize::MAX as usize {
                    return false;
                }
                let Ok(url) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(url, len) })
                else {
                    return false;
                };
                let value = unsafe { &*jar.cast::<pyv8c_core::CookieJar>() }.script_value(url);
                unsafe { emit(data, value.as_ptr(), value.len()) };
                true
            })
            .unwrap_or(false)
        }
        unsafe extern "C" fn write(
            jar: *const c_void,
            url: *const u8,
            url_len: usize,
            value: *const u8,
            value_len: usize,
        ) -> bool {
            std::panic::catch_unwind(|| {
                if jar.is_null()
                    || url.is_null()
                    || (value_len != 0 && value.is_null())
                    || url_len > isize::MAX as usize
                    || value_len > isize::MAX as usize
                {
                    return false;
                }
                let Ok(url) =
                    std::str::from_utf8(unsafe { std::slice::from_raw_parts(url, url_len) })
                else {
                    return false;
                };
                let value_bytes = if value_len == 0 {
                    &[][..]
                } else {
                    unsafe { std::slice::from_raw_parts(value, value_len) }
                };
                let Ok(value) = std::str::from_utf8(value_bytes) else {
                    return false;
                };
                unsafe { &*jar.cast::<pyv8c_core::CookieJar>() }.store_script(url, value);
                true
            })
            .unwrap_or(false)
        }
        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn fetch_sync(
            host: *const c_void,
            url: *const u8,
            url_len: usize,
            referrer: *const u8,
            referrer_len: usize,
            status_out: *mut u16,
            ct_sink: Sink,
            ct_data: *mut c_void,
            body_sink: Sink,
            body_data: *mut c_void,
        ) -> bool {
            use std::sync::mpsc;
            use std::time::Instant;
            std::panic::catch_unwind(|| {
                if host.is_null()
                    || url.is_null()
                    || referrer.is_null()
                    || status_out.is_null()
                    || url_len > isize::MAX as usize
                    || referrer_len > isize::MAX as usize
                {
                    return false;
                }
                let Ok(url) =
                    std::str::from_utf8(unsafe { std::slice::from_raw_parts(url, url_len) })
                else {
                    return false;
                };
                let Ok(referrer) = std::str::from_utf8(unsafe {
                    std::slice::from_raw_parts(referrer, referrer_len)
                }) else {
                    return false;
                };
                let net = unsafe { &*host.cast::<pyv8c_core::Session>() };
                let Ok(policy) =
                    pyv8c_core::FetchOptions::new(referrer, "no-cors", "same-origin", "follow")
                else {
                    return false;
                };
                let request = pyv8c_core::Request {
                    url: url.to_owned(),
                    method: "GET".into(),
                    ..pyv8c_core::Request::default()
                };
                let cancel = pyv8c_core::Cancel::new();
                let deadline = Instant::now() + Duration::from_secs(30);
                let (tx, rx) = mpsc::sync_channel(1);
                if net
                    .submit_fetch(request, policy, deadline, cancel.clone(), move |res| {
                        let _ = tx.send(res);
                    })
                    .is_err()
                {
                    return false;
                }
                loop {
                    if crate::owner::is_owner_stopped() || Instant::now() >= deadline {
                        cancel.cancel();
                        return false;
                    }
                    match rx.recv_timeout(Duration::from_millis(25)) {
                        Ok(Ok(fetched)) => {
                            unsafe { *status_out = fetched.response.status };
                            if let Some((_, ct)) = fetched
                                .response
                                .headers
                                .iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                            {
                                unsafe { ct_sink(ct_data, ct.as_ptr(), ct.len()) };
                            }
                            let body = &fetched.response.body;
                            unsafe { body_sink(body_data, body.as_ptr(), body.len()) };
                            return true;
                        }
                        Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                }
            })
            .unwrap_or(false)
        }
        let cookies = network.cookies();
        let net = Arc::new(network.clone());
        NonNull::new(unsafe {
            nr_engine_profile_create(
                read,
                write,
                Arc::as_ptr(&cookies).cast(),
                Some(fetch_sync),
                Arc::as_ptr(&net).cast(),
            )
        })
        .map(|ptr| Self {
            ptr,
            _cookies: cookies,
            _network: net,
        })
        .map(Arc::new)
        .ok_or_else(|| "Profile creation failed".into())
    }
    pub fn load_storage(&self, json: &str) -> Result<(), String> {
        let ok =
            unsafe { nr_engine_profile_storage_load(self.ptr.as_ptr(), json.as_ptr(), json.len()) };
        ok.then_some(())
            .ok_or_else(|| "Failed to load profile localStorage snapshot".into())
    }
    pub fn export_storage(&self) -> Result<String, String> {
        let mut text: Result<String, std::str::Utf8Error> = Ok(String::new());
        let ok = unsafe {
            nr_engine_profile_storage_export(
                self.ptr.as_ptr().cast_const(),
                collect,
                std::ptr::from_mut(&mut text).cast(),
            )
        };
        if !ok {
            return Err("Failed to export profile localStorage snapshot".into());
        }
        text.map_err(|e| format!("Invalid storage snapshot UTF-8: {e}"))
    }
}
impl Drop for ProfileState {
    fn drop(&mut self) {
        unsafe { nr_engine_profile_destroy(self.ptr.as_ptr()) }
    }
}

pub struct Session {
    ptr: NonNull<c_void>,
    // The DLL unregisters all callbacks during nr_engine_destroy, before
    // Rust releases the stable storage borrowed by those callbacks.
    overrides: Vec<Override>,
    recycler: Option<usize>,
    _wake: Box<Wake>,
    _profile: Option<Arc<ProfileState>>,
    logs: Option<Arc<LogContext>>,
    child_trace: std::cell::RefCell<Option<Arc<str>>>,
    trace_enabled: std::cell::Cell<bool>,
}
pub struct Interrupt(NonNull<c_void>);
// The owner unpublishes this under the same mutex before resetting or dropping
// the session. V8 explicitly permits TerminateExecution from another thread.
unsafe impl Send for Interrupt {}
impl Interrupt {
    pub fn terminate(&self) {
        unsafe { nr_engine_interrupt(self.0.as_ptr()) }
    }
}

impl Session {
    pub fn open(
        idl: &[u8],
        environment: Option<&CStr>,
        overrides: Vec<Override>,
        worker: Option<(u64, &CStr)>,
        wake: Wake,
        profile: Option<Arc<ProfileState>>,
        logs: Option<Arc<LogContext>>,
    ) -> Result<Self, String> {
        wake.bind();
        unsafe extern "C" fn notify(data: *mut c_void) {
            // The registered endpoint holds the DLL-side lock throughout
            // this signal. Never acquire an owner lock on this path.
            unsafe { &*data.cast::<Wake>() }.send();
        }
        unsafe extern "C" fn publish_warning(
            data: *mut c_void,
            level: u8,
            text: *const c_char,
            len: usize,
        ) -> bool {
            std::panic::catch_unwind(|| {
                if data.is_null() || (len != 0 && text.is_null()) || len > isize::MAX as usize {
                    return false;
                }
                let context = unsafe { &*data.cast::<LogContext>() };
                if matches!(level, 7 | 8) {
                    return context.enabled(if level == 7 {
                        LogLevel::Trace
                    } else {
                        LogLevel::Debug
                    });
                }
                if matches!(level, 5 | 6) {
                    let severity = if level == 5 {
                        LogLevel::Trace
                    } else {
                        LogLevel::Debug
                    };
                    if !context.enabled(severity) {
                        return true;
                    }
                    let bytes = if len == 0 {
                        &[][..]
                    } else {
                        unsafe { std::slice::from_raw_parts(text.cast(), len) }
                    };
                    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
                        return false;
                    };
                    let Some(name) = value.get("name").and_then(|v| v.as_str()) else {
                        return false;
                    };
                    let Some(fields) = value.get("fields").and_then(|v| v.as_object()) else {
                        return false;
                    };
                    let event = LogEvent::new(
                        severity,
                        "pyv8c.runtime",
                        "",
                        0,
                        name,
                        name,
                        fields.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                    );
                    return context.publish_auto(event, Duration::from_secs(30)).is_ok();
                }
                let bytes = if len == 0 {
                    &[]
                } else {
                    unsafe { std::slice::from_raw_parts(text.cast(), len) }
                };
                let parsed_level = match level {
                    0 => return context.publish_trace(bytes).is_ok(),
                    1 => LogLevel::Debug,
                    2 => LogLevel::Info,
                    3 => LogLevel::Warning,
                    4 => LogLevel::Error,
                    _ => return false,
                };
                let Ok(message) = std::str::from_utf8(bytes) else {
                    return false;
                };
                let event = LogEvent::new(
                    parsed_level,
                    "pyv8c.bindings",
                    "unimplemented",
                    0,
                    "web_api.unimplemented",
                    message,
                    Default::default(),
                );
                context.publish_auto(event, Duration::from_secs(1)).is_ok()
            })
            .unwrap_or(false)
        }
        let wake = Box::new(wake);
        let (id, url) = worker.map_or((0, std::ptr::null()), |(id, url)| (id, url.as_ptr()));
        let entries: Vec<_> = overrides.iter().map(Override::entry).collect();
        let log_sink: Option<LogSink> = logs.as_ref().map(|_| publish_warning as LogSink);
        let mut out = std::ptr::null_mut();
        let mut text: Result<String, std::str::Utf8Error> = Ok(String::new());
        let status = unsafe {
            nr_engine_create(
                idl.as_ptr(),
                idl.len(),
                environment.map_or(std::ptr::null(), CStr::as_ptr),
                entries.as_ptr(),
                entries.len(),
                &mut out,
                collect,
                std::ptr::from_mut(&mut text).cast(),
                id,
                url,
                notify,
                std::ptr::from_ref(wake.as_ref()).cast_mut().cast(),
                log_sink,
                logs.as_ref().map_or(std::ptr::null_mut(), |value| {
                    Arc::as_ptr(value).cast_mut().cast()
                }),
                profile
                    .as_ref()
                    .map_or(std::ptr::null(), |p| p.ptr.as_ptr().cast_const()),
            )
        };
        let text = text.map_err(|error| {
            if !out.is_null() {
                unsafe { nr_engine_destroy(out) };
            }
            format!("Invalid engine UTF-8: {error}")
        })?;
        if status != 0 {
            return Err(format!("Realm creation failed ({status}): {text}"));
        }
        NonNull::new(out)
            .map(|ptr| Self {
                ptr,
                recycler: overrides
                    .iter()
                    .position(|entry| entry.recycler().is_some()),
                overrides,
                _wake: wake,
                _profile: profile,
                logs,
                child_trace: Default::default(),
                trace_enabled: Default::default(),
            })
            .ok_or_else(|| "Empty session".into())
    }
    pub fn interrupt(&self) -> Interrupt {
        Interrupt(self.ptr)
    }
    pub fn diagnostics(&self, reset: bool) -> Result<String, String> {
        self.call(|p, sink, data| unsafe { nr_engine_diagnostics(p, reset, sink, data) })
    }
    pub fn trace(&self, command: &str) -> Result<String, String> {
        let mut input: serde_json::Value =
            serde_json::from_str(command).map_err(|e| e.to_string())?;
        // The Browser owns the sinks. Determine delivery once, including for workers.
        let configured;
        let command = if input["op"] == "configure" {
            input["text_only"] = self
                .logs
                .as_ref()
                .is_some_and(|log| !log.writes_jsonl())
                .into();
            configured = input.to_string();
            configured.as_str()
        } else {
            command
        };
        let result = self.call(|p, sink, data| unsafe {
            nr_engine_trace(p, command.as_ptr(), command.len(), sink, data)
        })?;
        // Update inheritance only after the engine has accepted the command.
        if let Some(enabled) = input["enabled"].as_bool() {
            self.trace_enabled.set(enabled);
            let mut child = self.child_trace.borrow_mut();
            if input["op"] == "configure" {
                input["enabled"] = true.into();
                *child = Some(input.to_string().into());
            } else if enabled && child.is_none() {
                *child = Some(command.into());
            }
        }
        Ok(result)
    }
    pub(crate) fn worker_trace(&self) -> Option<Arc<str>> {
        if self.trace_enabled.get() {
            self.child_trace.borrow().clone()
        } else {
            None
        }
    }
    pub fn task_wait(&self) -> TaskWait {
        let value = unsafe { nr_engine_task_wait(self.ptr.as_ptr()) };
        match crate::task_wait_abi::decode(value) {
            Some(crate::task_wait_abi::Control::Idle) => TaskWait::Idle,
            Some(crate::task_wait_abi::Control::Resources) => TaskWait::Resources,
            Some(crate::task_wait_abi::Control::Exit) => TaskWait::Exit,
            #[cfg(feature = "navigation")]
            Some(crate::task_wait_abi::Control::DomContentLoaded) => TaskWait::DomContentLoaded,
            #[cfg(feature = "navigation")]
            Some(crate::task_wait_abi::Control::Loaded) => TaskWait::Loaded,
            #[cfg(not(feature = "navigation"))]
            Some(crate::task_wait_abi::Control::DomContentLoaded)
            | Some(crate::task_wait_abi::Control::Loaded) => TaskWait::Idle,
            None => TaskWait::Deadline(Duration::from_nanos(value)),
        }
    }
    pub fn run_task(&self, entry: Option<(&[u8], &str)>) -> Result<(), TaskError> {
        let (status, text) = self.invoke(|p, sink, data| unsafe {
            if let Some((source, url)) = entry {
                nr_engine_eval(
                    p,
                    source.as_ptr(),
                    source.len(),
                    url.as_ptr(),
                    url.len(),
                    4,
                    sink,
                    data,
                )
            } else {
                nr_engine_task_run(p, sink, data)
            }
        });
        match status {
            0 => Ok(()),
            2 => Err(TaskError::Terminated),
            _ => Err(TaskError::Failed(text)),
        }
    }
    // Called outside shared locks and JS execution. The engine only copies
    // retired IDs, then host destructors may run inside the callback guard.
    pub(crate) fn recycle_extensions(&self) {
        let Some(i) = self.recycler else {
            return;
        };
        let mut ids: Result<String, std::str::Utf8Error> = Ok(String::new());
        unsafe {
            nr_engine_drain_extensions(
                self.ptr.as_ptr(),
                collect,
                std::ptr::from_mut(&mut ids).cast(),
            )
        };
        let failure = match ids {
            Ok(ids) if ids.is_empty() => return,
            Ok(ids) => match self.overrides[i].recycler() {
                Some(run) => match crate::overrides::callback(|| run(0, &ids)) {
                    Ok(Ok(_)) => return,
                    Ok(Err(message)) => message,
                    Err(_) => "recycler panicked".to_owned(),
                },
                None => "no recycler registered".to_owned(),
            },
            Err(error) => error.to_string(),
        };
        // A cleanup diagnostic must not replace the original operation outcome.
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr(),
            "[pyv8c] Web API cleanup failed: {failure}"
        );
    }
    pub fn reset(&self) {
        unsafe { nr_engine_reset(self.ptr.as_ptr()) }
    }
    #[cfg(feature = "navigation")]
    pub fn commit_meta(&self, snapshot: &[u8], elapsed: Duration) -> Result<DocumentMeta, String> {
        let json = self.call(|p, sink, data| unsafe {
            nr_engine_commit(
                p,
                snapshot.as_ptr(),
                snapshot.len(),
                elapsed.as_nanos() as u64,
                sink,
                data,
            )
        })?;
        serde_json::from_str(&json)
            .map_err(|error| format!("Invalid committed document metadata: {error}"))
    }
    #[cfg(feature = "navigation")]
    pub fn cancel_load(&self) {
        unsafe { nr_engine_cancel_load(self.ptr.as_ptr()) }
    }
    pub fn evaluate(&self, source: &str, filename: &str) -> Result<String, String> {
        self.call(|p, sink, data| unsafe {
            nr_engine_eval(
                p,
                source.as_ptr(),
                source.len(),
                filename.as_ptr(),
                filename.len(),
                1,
                sink,
                data,
            )
        })
    }
    pub fn evaluate_bool(&self, source: &str) -> Result<bool, TaskError> {
        let (status, text) = self.invoke(|p, sink, data| unsafe {
            nr_engine_eval(
                p,
                source.as_ptr(),
                source.len(),
                "".as_ptr(),
                0,
                2,
                sink,
                data,
            )
        });
        match status {
            0 if text == "1" => Ok(true),
            0 if text == "0" => Ok(false),
            0 => Err(TaskError::Failed(format!("Invalid boolean result: {text}"))),
            2 => Err(TaskError::Terminated),
            _ => Err(TaskError::Failed(text)),
        }
    }
    pub fn evaluate_json(&self, source: &str, filename: &str) -> Result<String, String> {
        self.call(|p, sink, data| unsafe {
            nr_engine_eval(
                p,
                source.as_ptr(),
                source.len(),
                filename.as_ptr(),
                filename.len(),
                3,
                sink,
                data,
            )
        })
    }
    #[cfg(feature = "navigation")]
    pub fn start_promise(&self, ticket: u64, source: &str) -> Result<String, String> {
        self.call(|p, sink, data| unsafe {
            nr_engine_promise(p, ticket, 0, source.as_ptr(), source.len(), sink, data)
        })
    }
    #[cfg(feature = "navigation")]
    pub fn take_promise(&self, ticket: u64) -> Result<Option<String>, String> {
        let (status, text) = self.invoke(|p, sink, data| unsafe {
            nr_engine_promise(p, ticket, 1, "".as_ptr(), 0, sink, data)
        });
        match status {
            0 => Ok(Some(text)),
            3 => Ok(None),
            _ => Err(text),
        }
    }
    #[cfg(feature = "navigation")]
    pub fn cancel_promise(&self, ticket: u64) -> Result<(), TaskError> {
        let (status, text) = self.invoke(|p, sink, data| unsafe {
            nr_engine_promise(p, ticket, 2, "".as_ptr(), 0, sink, data)
        });
        match status {
            0 => Ok(()),
            2 => Err(TaskError::Terminated),
            _ => Err(TaskError::Failed(text)),
        }
    }
    pub fn selector_matches(&self, selector: &str) -> Result<bool, String> {
        let (status, text) = self.invoke(|p, sink, data| unsafe {
            nr_engine_selector_matches(p, selector.as_ptr(), selector.len(), sink, data)
        });
        match status {
            1 => Ok(true),
            0 => Ok(false),
            _ => Err(text),
        }
    }
    pub fn input(&self, command: &str) -> Result<String, TaskError> {
        let (status, text) = self.invoke(|p, sink, data| unsafe {
            nr_engine_input(p, command.as_ptr(), command.len(), sink, data)
        });
        match status {
            0 => Ok(text),
            2 => Err(TaskError::Terminated),
            _ => Err(TaskError::Failed(text)),
        }
    }
    fn invoke(&self, run: impl FnOnce(*mut c_void, Sink, *mut c_void) -> i32) -> (i32, String) {
        let mut text: Result<String, std::str::Utf8Error> = Ok(String::new());
        let status = run(
            self.ptr.as_ptr(),
            collect,
            std::ptr::from_mut(&mut text).cast(),
        );
        match text {
            Ok(text) => (status, text),
            Err(error) => (255, format!("Invalid engine UTF-8: {error}")),
        }
    }
    fn call(
        &self,
        run: impl FnOnce(*mut c_void, Sink, *mut c_void) -> i32,
    ) -> Result<String, String> {
        let (status, text) = self.invoke(run);
        match status {
            0 => Ok(text),
            2 => Err("JavaScript execution was terminated".into()),
            _ => Err(format!("JavaScript evaluation failed ({status}): {text}")),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { nr_engine_destroy(self.ptr.as_ptr()) }
    }
}
