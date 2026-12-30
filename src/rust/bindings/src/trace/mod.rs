//! An owner-local recorder. No JS handles, Python callbacks or mutable state
//! in the shared binding plan. Complete snapshots publish to the Browser log queue.
mod assignment;
mod defaults;
mod filter;
mod record;
mod value;

use crate::{Plan, linker, runtime::session::Session};
use anyhow::{Result, ensure};
use pyv8c_web::Action;
use record::Record;
use serde::Deserialize;
use std::{
    io::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    slice, str,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};
use value::Input;

static NEXT_PAGE: AtomicU64 = AtomicU64::new(1);

#[derive(Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Bindings,
    Deep,
}

#[derive(Clone, Copy, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Style {
    #[default]
    Standard,
    Compact,
    Detailed,
}

#[derive(Deserialize, serde::Serialize)]
struct Config {
    #[serde(default)]
    text_only: bool,
    #[serde(default)]
    style: Style,
    mode: Mode,
    enabled: bool,
    #[serde(default)]
    scripts: Vec<String>,
    #[serde(default)]
    interfaces: Vec<String>,
    #[serde(default)]
    events: Vec<String>,
    #[serde(default)]
    routes: Vec<String>,
    #[serde(default = "enabled_by_default")]
    default_filter: bool,
    #[serde(default)]
    exclude_interfaces: Vec<String>,
    #[serde(default)]
    exclude_members: Vec<String>,
    #[serde(default)]
    keep_members: Vec<String>,
    max_string_length: u32,
    #[serde(default)]
    record_calls: bool,
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Command {
    Configure(Box<Config>),
    Set { enabled: bool },
    Enabled,
}

fn identity(plan: &Plan, i: usize, target: u32) -> (&str, &str, &'static str, &'static str) {
    let slot = &plan.slots[i];
    let interface = plan.name(plan.interfaces[slot.owner as usize].name);
    let member = plan.name(slot.member);
    let kind = match plan.calls[i].action {
        Action::Get => "get",
        Action::Set => "set",
        Action::Static | Action::Method => "method",
        Action::Construct => "construct",
    };
    let route = match target {
        1 => "python_override",
        2 => "fixed_override",
        3 => "illegal_constructor",
        4 => "javascript_override",
        _ => linker::route(slot, interface, member).unwrap_or("unknown"),
    };
    (interface, member, kind, route)
}

struct Recorder {
    config: Config,
    mask: Vec<u8>,
    probes: Vec<u8>,
    start: Instant,
    page_id: u64,
    sequence: u64,
    last_script: Option<std::rc::Rc<str>>,
    scratch: Vec<u8>,
    failed: Option<String>,
    assignment: Option<assignment::Assignment>,
}

impl Recorder {
    fn new(config: Config, plan: &Plan) -> Result<Self> {
        ensure!(
            (1..=65536).contains(&config.max_string_length),
            "Invalid trace limits"
        );
        Ok(Self {
            mask: filter::slots(&config, plan),
            probes: filter::properties(&config, plan),
            config,
            page_id: NEXT_PAGE.fetch_add(1, Ordering::Relaxed),
            start: Instant::now(),
            sequence: 0,
            last_script: None,
            scratch: Vec::new(),
            failed: None,
            assignment: None,
        })
    }

    fn record(
        &mut self,
        plan: &Plan,
        input: &Input,
        log: Option<
            unsafe extern "C" fn(*mut std::ffi::c_void, u8, *const std::ffi::c_char, usize) -> bool,
        >,
        data: *mut std::ffi::c_void,
    ) {
        let probe_origin = assignment::observe(&mut self.assignment, plan, input);
        if self.config.text_only && probe_origin.is_some() {
            return;
        }
        self.sequence += 1;
        let record = Record::capture(
            plan,
            input,
            self.sequence,
            self.start.elapsed().as_nanos(),
            &mut self.last_script,
            self.config.style == Style::Detailed,
        );
        let Some(log) = log else {
            self.failed = Some("Trace requires Browser(log=...)".to_owned());
            return;
        };

        self.scratch.clear();
        if serde_json::to_writer(
            &mut self.scratch,
            &record.event(self.page_id, plan, self.config.style, probe_origin),
        )
        .is_err()
        {
            self.failed = Some("Trace event serialization failed".to_owned());
            return;
        }
        if !unsafe {
            log(
                data.cast(),
                0,
                self.scratch.as_ptr().cast(),
                self.scratch.len(),
            )
        } {
            self.failed =
                Some("Trace event was not published to the Browser log writer".to_owned());
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    recorder: Option<Box<Recorder>>,
    pub(crate) failed: bool,
}

impl State {
    pub(crate) fn reset_assignment(&mut self) {
        if let Some(r) = &mut self.recorder {
            r.assignment = None;
        }
    }

    fn command(&mut self, cmd: Command, plan: &Plan) -> Result<Vec<u8>> {
        if matches!(cmd, Command::Set { enabled: false }) {
            self.failed = false;
            if let Some(recorder) = &mut self.recorder {
                recorder.config.enabled = false;
                recorder.failed = None;
            }
            return Ok(b"{}".to_vec());
        }
        ensure!(!self.failed, "Trace publication failed");
        if let Some(recorder) = &self.recorder {
            ensure!(
                recorder.failed.is_none(),
                "{}",
                recorder.failed.as_deref().unwrap_or("Trace failure")
            );
        }
        let mut output = Vec::new();
        match cmd {
            Command::Configure(config) => {
                ensure!(self.recorder.is_none(), "Trace is already configured");
                self.failed = false;
                self.recorder = Some(Box::new(Recorder::new(*config, plan)?));
            }
            Command::Enabled => {
                let enabled = self.recorder.as_ref().is_some_and(|r| r.config.enabled);
                write!(output, "{enabled}")?;
            }
            Command::Set { enabled } => {
                if let Some(recorder) = &mut self.recorder {
                    recorder.config.enabled = enabled;
                    if !enabled {
                        self.failed = false;
                    }
                } else if enabled {
                    self.recorder = Some(Box::new(Recorder::new(
                        Config {
                            text_only: false,
                            mode: Mode::Bindings,
                            style: Style::Standard,
                            enabled,
                            scripts: vec![],
                            interfaces: vec![],
                            events: vec![],
                            routes: vec![],
                            default_filter: true,
                            exclude_interfaces: vec![],
                            exclude_members: vec![],
                            keep_members: vec![],
                            max_string_length: 4096,
                            record_calls: false,
                        },
                        plan,
                    )?));
                }
            }
        }
        if output.is_empty() {
            output.extend_from_slice(b"{}");
        }
        Ok(output)
    }
}

#[repr(C)]
struct Control {
    max_string: u32,
    filtered: u32,
    probes: *const u8,
    slots: *const u8,
}
const _: () = assert!(size_of::<Control>() == 24);

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_trace_control(
    s: &mut Session,
    text: *const u8,
    len: usize,
    reply: &mut Control,
    sink: unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize),
    data: *mut std::ffi::c_void,
) -> bool {
    let trace = &mut s.trace;
    trace.reset_assignment();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let cmd = serde_json::from_slice(unsafe { slice::from_raw_parts(text, len) })?;
        trace.command(cmd, &s.plan)
    }));
    let (ok, output) = match result {
        Ok(Ok(bytes)) => (true, bytes),
        Ok(Err(err)) => (false, err.to_string().into_bytes()),
        Err(_) => (false, b"Trace command failed".to_vec()),
    };
    // The engine sink copies once before the temporary buffer is released.
    unsafe { sink(data, output.as_ptr(), output.len()) };
    if let Some(r) = &trace.recorder {
        reply.max_string = if r.config.enabled {
            r.config.max_string_length
        } else {
            0
        };
        reply.slots = if r.mask.is_empty() {
            std::ptr::null()
        } else {
            r.mask.as_ptr()
        };
        reply.filtered = (u32::from(!r.config.scripts.is_empty()) << 1)
            | (u32::from(r.config.record_calls) << 2)
            | (u32::from(r.config.style == Style::Detailed) << 3);
        if !r.probes.is_empty() {
            reply.probes = r.probes.as_ptr();
            reply.filtered |= assignment::position_mask(&r.probes) << 8;
        }
    }
    ok
}

unsafe fn source<'a>(data: *const u8, n: usize) -> Option<&'a str> {
    if n == 0 || data.is_null() {
        return None;
    }
    str::from_utf8(unsafe { slice::from_raw_parts(data, n) }).ok()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_trace_property(s: &Session, property: &value::Property) -> bool {
    s.trace
        .recorder
        .as_ref()
        .is_some_and(|r| filter::property(&r.config, &s.plan, property))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_trace_script(s: &Session, script: *const u8, len: usize) -> bool {
    let Some(r) = &s.trace.recorder else {
        return false;
    };
    filter::script(
        &r.config.scripts,
        unsafe { source(script, len) }.unwrap_or_default(),
    )
}

#[unsafe(no_mangle)]
extern "C" fn bindings_trace_record(s: &mut Session, input: &Input) {
    let failed = if let Some(recorder) = &mut s.trace.recorder {
        let result = catch_unwind(AssertUnwindSafe(|| {
            recorder.record(&s.plan, input, s.log, s.log_data)
        }));
        if result.is_err() {
            recorder.failed = Some("Trace observer panicked".to_owned());
        }
        if recorder.failed.is_some()
            && !s.trace.failed
            && let Some(log) = s.log
        {
            // An empty frame cannot be a JSON event. Notify the Browser even
            // when the owner is a Worker without a trace control client.
            unsafe { log(s.log_data, 0, std::ptr::null(), 0) };
        }
        recorder.failed.is_some()
    } else {
        false
    };
    s.trace.failed |= failed;
}
