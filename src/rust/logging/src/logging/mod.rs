//! Browser-scoped logging with an in-process Rust writer thread.
mod console;
mod journal;
mod tracing_layer;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Loguru,
    Jsonl,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Success,
    Warning,
    Error,
    Critical,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Success => "SUCCESS",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
            Self::Critical => "CRITICAL",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "TRACE" => Some(Self::Trace),
            "DEBUG" => Some(Self::Debug),
            "INFO" => Some(Self::Info),
            "SUCCESS" => Some(Self::Success),
            "WARNING" => Some(Self::Warning),
            "ERROR" => Some(Self::Error),
            "CRITICAL" => Some(Self::Critical),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Event {
    pub run: u64,
    pub producer: u32,
    pub local: u64,
    pub ts_us: u64,
    pub level: String,
    pub thread: String,
    pub module: String,
    pub function: String,
    pub line: u32,
    pub name: String,
    pub message: String,
    pub fields: BTreeMap<String, Value>,
}

pub(crate) fn current_thread_label() -> String {
    let id = format!("{:?}", std::thread::current().id());
    id.clone()
        .strip_prefix("ThreadId(")
        .and_then(|v| v.strip_suffix(')'))
        .map_or(id, |v| format!("Thread-{v}"))
}

impl Event {
    pub fn new(
        level: Level,
        target: impl Into<String>,
        function: impl Into<String>,
        line: u32,
        name: impl Into<String>,
        message: impl Into<String>,
        fields: BTreeMap<String, Value>,
    ) -> Self {
        Self {
            run: 0,
            producer: 1,
            local: 0,
            ts_us: 0,
            level: level.as_str().into(),
            thread: current_thread_label(),
            module: target.into(),
            function: function.into(),
            line,
            name: name.into(),
            message: message.into(),
            fields,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receipt {
    pub event_id: String,
    pub publish_sequence: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stats {
    pub state: &'static str,
    pub published: u64,
    pub written: u64,
    pub durable: u64,
    pub pending: u64,
    pub backpressure_count: u64,
    pub last_error: Option<String>,
    pub console_dropped: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    pub stage: &'static str,
    pub published: bool,
    pub message: String,
    pub system_error: Option<i32>,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.stage, self.message)
    }
}
impl std::error::Error for Error {}
impl Error {
    fn new(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            stage,
            published: false,
            message: message.into(),
            system_error: None,
        }
    }
    fn io(stage: &'static str, error: std::io::Error) -> Self {
        Self {
            system_error: error.raw_os_error(),
            ..Self::new(stage, error.to_string())
        }
    }
}

enum Command {
    Event(Event),
    Flush(mpsc::Sender<Result<u64, Error>>),
    Close(mpsc::Sender<Result<Stats, Error>>),
}
#[derive(Default)]
struct Counters {
    published: AtomicU64,
    written: AtomicU64,
    durable: AtomicU64,
    pending: AtomicU64,
    backpressure: AtomicU64,
    console_dropped: AtomicU64,
}
impl Counters {
    fn snapshot(&self, state: &'static str, error: Option<String>) -> Stats {
        Stats {
            state,
            published: self.published.load(Ordering::Acquire),
            written: self.written.load(Ordering::Acquire),
            durable: self.durable.load(Ordering::Acquire),
            pending: self.pending.load(Ordering::Acquire),
            backpressure_count: self.backpressure.load(Ordering::Acquire),
            last_error: error,
            console_dropped: self.console_dropped.load(Ordering::Acquire),
        }
    }
}
struct Writer {
    tx: SyncSender<Command>,
    counters: Arc<Counters>,
    join: Mutex<Option<JoinHandle<()>>>,
}
enum State {
    Active(Arc<Writer>),
    Finished(Stats),
}
pub struct LogContext {
    state: RwLock<State>,
    close_result: OnceLock<Result<(), Error>>,
    automatic_failure: OnceLock<Error>,
    run: u64,
    minimum_level: Level,
}
const QUEUE_CAPACITY: usize = 4096;

impl LogContext {
    pub fn dispatch(self: &Arc<Self>) -> tracing::Dispatch {
        tracing_layer::dispatch(Arc::clone(self))
    }
    pub fn start(
        path: Option<&Path>,
        format: Format,
        minimum_level: Level,
        console: bool,
    ) -> Result<Arc<Self>, Error> {
        let path = path.map(PathBuf::from);
        let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
        let counters = Arc::new(Counters::default());
        let thread_counters = Arc::clone(&counters);
        let (ready_tx, ready_rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("pyv8c-log-writer-thread".into())
            .spawn(move || writer_loop(rx, path, format, console, thread_counters, ready_tx))
            .map_err(|e| Error::io("open", e))?;
        if let Err(error) = ready_rx
            .recv()
            .map_err(|_| Error::new("open", "log writer stopped"))?
        {
            let _ = join.join();
            return Err(error);
        }
        static LAST_RUN: AtomicU64 = AtomicU64::new(0);
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64
            ^ u64::from(std::process::id());
        let mut run = 0;
        let _ = LAST_RUN.try_update(Ordering::Relaxed, Ordering::Relaxed, |prev| {
            let next = if seed > prev {
                seed
            } else {
                prev.wrapping_add(1)
            };
            run = next;
            Some(next)
        });
        Ok(Arc::new(Self {
            state: RwLock::new(State::Active(Arc::new(Writer {
                tx,
                counters,
                join: Mutex::new(Some(join)),
            }))),
            close_result: OnceLock::new(),
            automatic_failure: OnceLock::new(),
            run,
            minimum_level,
        }))
    }
    pub fn enabled(&self, level: Level) -> bool {
        level >= self.minimum_level
    }
    fn writer(&self, stage: &'static str) -> Result<Arc<Writer>, Error> {
        match &*self.state.read().unwrap() {
            State::Active(w) => Ok(w.clone()),
            State::Finished(_) => Err(Error::new(stage, "log writer is closed")),
        }
    }
    pub fn publish_explicit(
        &self,
        mut event: Event,
        timeout: Option<Duration>,
    ) -> Result<Receipt, Error> {
        if event.thread.is_empty() {
            event.thread = current_thread_label();
        }
        event.run = self.run;
        event.producer = 1;
        event.ts_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        let writer = self.writer("publish")?;
        let sequence = writer.counters.published.fetch_add(1, Ordering::AcqRel) + 1;
        writer.counters.pending.fetch_add(1, Ordering::AcqRel);
        let mut command = Command::Event(event);
        let deadline = timeout.map(|t| Instant::now() + t);
        loop {
            match writer.tx.try_send(command) {
                Ok(()) => {
                    return Ok(Receipt {
                        event_id: format!("{}:1:{sequence}", self.run),
                        publish_sequence: sequence,
                    });
                }
                Err(TrySendError::Disconnected(_)) => break,
                Err(TrySendError::Full(next)) => {
                    writer.counters.backpressure.fetch_add(1, Ordering::Relaxed);
                    command = next;
                    let Some(deadline) = deadline else { break };
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        writer.counters.pending.fetch_sub(1, Ordering::AcqRel);
        Err(Error {
            stage: if timeout.is_some() {
                "backpressure"
            } else {
                "publish"
            },
            published: false,
            message: "log writer queue is full or closed".into(),
            system_error: None,
        })
    }
    pub fn publish_trace(&self, fields: BTreeMap<String, Value>) -> Result<Receipt, Error> {
        let result = self.publish_explicit(
            Event::new(
                Level::Trace,
                "pyv8c.trace",
                "",
                0,
                "web_api.trace",
                "",
                fields,
            ),
            Some(Duration::from_secs(30)),
        );
        if let Err(e) = &result {
            let _ = self.automatic_failure.set(e.clone());
        }
        result
    }
    pub fn publish_auto(
        &self,
        mut event: Event,
        timeout: Duration,
    ) -> Result<Option<Receipt>, Error> {
        let result = match Level::parse(&event.level) {
            Some(level) if !self.enabled(level) => return Ok(None),
            Some(_) => {
                fn bound(text: &mut String) -> bool {
                    if text.len() <= 2048 {
                        return false;
                    }
                    let mut end = 2048;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    text.truncate(end);
                    text.push_str("<truncated>");
                    true
                }
                let mut truncated = bound(&mut event.message);
                for value in event.fields.values_mut() {
                    if let Value::String(text) = value {
                        truncated |= bound(text);
                    }
                }
                if truncated {
                    event.fields.insert("truncated".into(), true.into());
                }
                self.publish_explicit(event, Some(timeout)).map(Some)
            }
            None => Err(Error::new("publish", "unsupported log level")),
        };
        if let Err(e) = &result {
            let _ = self.automatic_failure.set(e.clone());
        }
        result
    }
    fn report_failure<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        let value = result?;
        match self.automatic_failure.get() {
            Some(e) => Err(e.clone()),
            None => Ok(value),
        }
    }
    pub fn flush(&self, timeout: Duration) -> Result<u64, Error> {
        let writer = self.writer("sync")?;
        let (tx, rx) = mpsc::channel();
        writer
            .tx
            .send(Command::Flush(tx))
            .map_err(|_| Error::new("sync", "log writer stopped"))?;
        let sequence = rx
            .recv_timeout(timeout)
            .map_err(|_| Error::new("sync", "log flush timed out"))??;
        self.report_failure(Ok(sequence))
    }
    pub fn stats(&self) -> Result<Stats, Error> {
        let mut stats = match &*self.state.read().unwrap() {
            State::Active(w) => w.counters.snapshot("open", None),
            State::Finished(s) => s.clone(),
        };
        if let Some(e) = self.automatic_failure.get() {
            stats.last_error.get_or_insert_with(|| e.to_string());
            stats.state = "failed";
        }
        Ok(stats)
    }
    pub fn close(&self) -> Result<(), Error> {
        self.close_result
            .get_or_init(|| {
                let writer = self.writer("close")?;
                let (tx, rx) = mpsc::channel();
                writer
                    .tx
                    .send(Command::Close(tx))
                    .map_err(|_| Error::new("close", "log writer stopped"))?;
                let result = rx
                    .recv()
                    .map_err(|_| Error::new("close", "log writer stopped"))?;
                if let Some(join) = writer.join.lock().unwrap().take() {
                    let _ = join.join();
                }
                let mut stats = result.as_ref().map_or_else(
                    |e| writer.counters.snapshot("failed", Some(e.to_string())),
                    Clone::clone,
                );
                stats.state = if result.is_ok() { "closed" } else { "failed" };
                *self.state.write().unwrap() = State::Finished(stats);
                self.report_failure(result.map(|_| ()))
            })
            .clone()
    }
}

fn writer_loop(
    rx: Receiver<Command>,
    path: Option<PathBuf>,
    format: Format,
    console: bool,
    counters: Arc<Counters>,
    ready: mpsc::Sender<Result<(), Error>>,
) {
    let mut journal = match path.as_deref().map(|p| {
        journal::Journal::open(
            p,
            match format {
                Format::Loguru => "loguru",
                Format::Jsonl => "jsonl",
            },
        )
    }) {
        Some(Ok(j)) => Some(j),
        Some(Err(e)) => {
            let _ = ready.send(Err(Error::io("open", e)));
            return;
        }
        None => None,
    };
    let mut console_writer = if console {
        match console::Console::start(journal.is_some()) {
            Ok(c) => Some(c),
            Err(e) => {
                let _ = ready.send(Err(Error::io("console", e)));
                return;
            }
        }
    } else {
        None
    };
    let _ = ready.send(Ok(()));
    while let Ok(command) = rx.recv() {
        match command {
            Command::Event(event) => {
                let result = (|| {
                    if let Some(j) = journal.as_mut() {
                        j.append_buffered(std::slice::from_ref(&event))
                            .map_err(|e| Error::io("write", e))?;
                    }
                    if let Some(c) = console_writer.as_mut() {
                        let dropped = c.submit(vec![event]).map_err(|e| Error::io("console", e))?;
                        counters
                            .console_dropped
                            .fetch_add(dropped, Ordering::Relaxed);
                    }
                    Ok::<(), Error>(())
                })();
                counters.pending.fetch_sub(1, Ordering::AcqRel);
                if result.is_ok() {
                    counters.written.fetch_add(1, Ordering::Release);
                }
            }
            Command::Flush(reply) => {
                let has_file = journal.is_some();
                let result = journal
                    .as_ref()
                    .map_or(Ok(()), |j| j.flush_durable())
                    .map_err(|e| Error::io("sync", e));
                if has_file && result.is_ok() {
                    counters
                        .durable
                        .store(counters.written.load(Ordering::Acquire), Ordering::Release);
                }
                let sequence = if has_file {
                    counters.durable.load(Ordering::Acquire)
                } else {
                    counters.written.load(Ordering::Acquire)
                };
                let _ = reply.send(result.map(|_| sequence));
            }
            Command::Close(reply) => {
                let has_file = journal.is_some();
                let result = journal
                    .as_ref()
                    .map_or(Ok(()), |j| j.flush_durable())
                    .map_err(|e| Error::io("close", e));
                if has_file && result.is_ok() {
                    counters
                        .durable
                        .store(counters.written.load(Ordering::Acquire), Ordering::Release);
                }
                let stats = counters.snapshot(
                    if result.is_ok() { "closed" } else { "failed" },
                    result.as_ref().err().map(ToString::to_string),
                );
                let _ = reply.send(result.map(|_| stats));
                if let Some(c) = console_writer.take() {
                    counters.console_dropped.fetch_add(
                        c.finish(counters.written.load(Ordering::Acquire)),
                        Ordering::Relaxed,
                    );
                }
                return;
            }
        }
    }
}
