//! Browser-scoped logging with an in-process Rust writer thread.
mod console;
mod journal;
mod tracing_layer;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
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

const QUEUE_CAPACITY: usize = 4096;

enum Command {
    Event(Event, Option<Box<[u8]>>),
    Flush(mpsc::Sender<Result<u64, Error>>),
}
#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Open,
    Closing,
    Closed,
}
#[derive(Default)]
struct State {
    phase: Phase,
    queue: VecDeque<Command>,
    published: u64,
    written: u64,
    durable: u64,
    backpressure: u64,
    console_dropped: u64,
    failure: Option<Error>,
}

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    ready: Condvar,
    space: Condvar,
}
impl Queue {
    // The same short critical section orders receipts, barriers and shutdown.
    // Neither the consumer nor producers hold it across I/O.
    fn push(&self, mut command: Command, timeout: Option<Duration>) -> Result<u64, Error> {
        let start = Instant::now();
        let mut state = self.state.lock().unwrap();
        let mut counted = false;
        loop {
            if let Some(e) = &state.failure {
                return Err(e.clone());
            }
            if state.phase != Phase::Open {
                return Err(Error::new("publish", "log writer is closed"));
            }
            if state.queue.len() < QUEUE_CAPACITY {
                break;
            }
            if !counted {
                state.backpressure += 1;
                counted = true;
            }
            let left = timeout.unwrap_or_default().saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(Error::new("backpressure", "log queue is full"));
            }
            state = self.space.wait_timeout(state, left).unwrap().0;
        }
        if let Command::Event(event, _) = &mut command {
            state.published += 1;
            event.local = state.published;
        }
        let sequence = state.published;
        state.queue.push_back(command);
        drop(state);
        self.ready.notify_one();
        Ok(sequence)
    }

    fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        if state.phase == Phase::Open {
            state.phase = Phase::Closing;
        }
        self.ready.notify_one();
        self.space.notify_all();
    }

    fn finish(&self, outcome: Result<(), Error>) {
        let mut state = self.state.lock().unwrap();
        state.phase = Phase::Closed;
        if let Err(error) = outcome {
            state.failure = Some(error.clone());
            for command in state.queue.drain(..) {
                if let Command::Flush(reply) = command {
                    let _ = reply.send(Err(error.clone()));
                }
            }
        }
        self.space.notify_all();
    }
}

pub struct LogContext {
    queue: Arc<Queue>,
    jsonl: bool,
    writer: Mutex<Option<JoinHandle<()>>>,
    close_result: OnceLock<Result<(), Error>>,
    automatic_failure: OnceLock<Error>,
    run: u64,
    minimum_level: Level,
}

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
        let file = path
            .map(|p| journal::Journal::open(p, format))
            .transpose()
            .map_err(|e| Error::io("open", e))?;
        let console = console
            .then(|| console::Console::start(file.is_some()))
            .transpose()
            .map_err(|e| Error::io("console", e))?;
        let queue = Arc::new(Queue::default());
        let consumer = queue.clone();
        let writer = std::thread::Builder::new()
            .name("pyv8c-logs".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    writer_loop(&consumer, file, console)
                }))
                .unwrap_or_else(|_| Err(Error::new("write", "log writer panicked")));
                consumer.finish(outcome);
            })
            .map_err(|e| Error::io("open", e))?;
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
            queue,
            jsonl: path.is_some() && format == Format::Jsonl,
            writer: Mutex::new(Some(writer)),
            close_result: OnceLock::new(),
            automatic_failure: OnceLock::new(),
            run,
            minimum_level,
        }))
    }
    pub fn enabled(&self, level: Level) -> bool {
        level >= self.minimum_level
    }
    pub fn writes_jsonl(&self) -> bool {
        self.jsonl
    }
    pub fn publish_explicit(
        &self,
        event: Event,
        timeout: Option<Duration>,
    ) -> Result<Receipt, Error> {
        let sequence = self.enqueue(event, None, timeout)?;
        Ok(Receipt {
            event_id: format!("{}:1:{sequence}", self.run),
            publish_sequence: sequence,
        })
    }
    fn enqueue(
        &self,
        mut event: Event,
        trace: Option<Box<[u8]>>,
        timeout: Option<Duration>,
    ) -> Result<u64, Error> {
        if event.thread.is_empty() {
            event.thread = current_thread_label();
        }
        event.run = self.run;
        event.producer = 1;
        event.ts_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        self.queue.push(Command::Event(event, trace), timeout)
    }
    // The engine's borrowed bytes expire when its sink returns. Copy once;
    // decode the complete frame off the page owner, before either output.
    pub fn publish_trace(&self, frame: &[u8]) -> Result<u64, Error> {
        if frame.is_empty() {
            let error = Error::new("trace", "Trace recorder failed before publication");
            let _ = self.automatic_failure.set(error.clone());
            return Err(error);
        }
        let result = self.enqueue(
            Event::new(
                Level::Trace,
                "pyv8c.trace",
                "",
                0,
                "web_api.trace",
                "",
                BTreeMap::new(),
            ),
            Some(frame.into()),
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
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        self.queue.push(Command::Flush(tx), Some(timeout))?;
        let reply = rx
            .recv_timeout(timeout.saturating_sub(start.elapsed()))
            .map_err(|e| Error::new("sync", e.to_string()))?;
        self.report_failure(reply)
    }
    pub fn stats(&self) -> Result<Stats, Error> {
        let s = self.queue.state.lock().unwrap();
        let failure = s.failure.as_ref().or(self.automatic_failure.get());
        Ok(Stats {
            state: if failure.is_some() {
                "failed"
            } else {
                match s.phase {
                    Phase::Open => "open",
                    Phase::Closing => "closing",
                    Phase::Closed => "closed",
                }
            },
            published: s.published,
            written: s.written,
            durable: s.durable,
            pending: if s.phase == Phase::Closed {
                0
            } else {
                s.published - s.written
            },
            backpressure_count: s.backpressure,
            last_error: failure.map(ToString::to_string),
            console_dropped: s.console_dropped,
        })
    }
    pub fn close(&self) -> Result<(), Error> {
        self.close_result
            .get_or_init(|| {
                self.queue.stop();
                if let Some(join) = self.writer.lock().unwrap().take() {
                    join.join()
                        .map_err(|_| Error::new("close", "log writer panicked"))?;
                }
                let state = self.queue.state.lock().unwrap();
                self.report_failure(state.failure.clone().map_or(Ok(()), Err))
            })
            .clone()
    }
}
impl Drop for LogContext {
    fn drop(&mut self) {
        self.queue.stop();
    }
}

fn writer_loop(
    queue: &Queue,
    mut file: Option<journal::Journal>,
    mut console: Option<console::Console>,
) -> Result<(), Error> {
    let mut batch = Vec::new();
    let mut pending = Vec::new();
    loop {
        let mut state = queue.state.lock().unwrap();
        while state.queue.is_empty() && state.phase == Phase::Open {
            state = queue.ready.wait(state).unwrap();
        }
        let command = state.queue.pop_front();
        if let Some(Command::Event(event, trace)) = command {
            pending.push((event, trace));
            while pending.len() < 64 && matches!(state.queue.front(), Some(Command::Event(..))) {
                if let Some(Command::Event(event, trace)) = state.queue.pop_front() {
                    pending.push((event, trace));
                }
            }
            drop(state);
            queue.space.notify_all();
            for (mut event, trace) in pending.drain(..) {
                if let Some(bytes) = trace {
                    event.fields = serde_json::from_slice(&bytes)
                        .map_err(|e| Error::new("trace", e.to_string()))?;
                }
                batch.push(event);
            }
            let count = batch.len() as u64;
            if let Some(file) = &mut file {
                file.append_buffered(&batch)
                    .map_err(|e| Error::io("write", e))?;
            }
            let dropped = if let Some(console) = &mut console {
                console
                    .submit(std::mem::take(&mut batch))
                    .map_err(|e| Error::io("console", e))?
            } else {
                batch.clear();
                0
            };
            let mut state = queue.state.lock().unwrap();
            state.written += count;
            state.console_dropped += dropped;
            continue;
        }
        let written = state.written;
        drop(state);
        queue.space.notify_all();
        let result = file
            .as_mut()
            .map_or(Ok(()), |f| f.flush_durable())
            .map_err(|e| Error::io("sync", e));
        if file.is_some() && result.is_ok() {
            queue.state.lock().unwrap().durable = written;
        }
        if let Some(Command::Flush(reply)) = command {
            let _ = reply.send(result.clone().map(|_| written));
            result?;
        } else {
            if let Some(console) = console {
                let dropped = console.finish(written);
                queue.state.lock().unwrap().console_dropped = dropped;
            }
            return result;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_queue_never_consumes_a_sequence_or_blocks_shutdown() {
        let q = Queue::default();
        let event = || {
            Command::Event(
                Event::new(Level::Info, "test", "", 0, "app", "", BTreeMap::new()),
                None,
            )
        };
        for i in 1..=QUEUE_CAPACITY {
            assert_eq!(q.push(event(), None).unwrap(), i as u64);
        }
        assert_eq!(q.push(event(), None).unwrap_err().stage, "backpressure");
        let (reply, _) = mpsc::channel();
        assert!(
            q.push(Command::Flush(reply), Some(Duration::from_millis(2)))
                .is_err()
        );
        q.stop();
        assert!(q.push(event(), None).is_err());
        assert_eq!(q.state.lock().unwrap().published, QUEUE_CAPACITY as u64);
    }

    #[test]
    fn racing_close_drains_exactly_the_accepted_events() {
        let path = std::env::temp_dir().join(format!("pyv8c-close-{}.jsonl", std::process::id()));
        let log = LogContext::start(Some(&path), Format::Jsonl, Level::Info, false).unwrap();
        let barrier = std::sync::Barrier::new(3);
        let publish = || {
            log.publish_explicit(
                Event::new(Level::Info, "test", "", 0, "app", "", BTreeMap::new()),
                None,
            )
        };
        publish().unwrap();
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    log.close().unwrap();
                });
            }
            barrier.wait();
            for _ in 0..100 {
                if publish().is_err() {
                    break;
                }
            }
        });
        assert!(publish().is_err());
        let stats = log.stats().unwrap();
        assert_eq!(stats.durable, stats.published);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().lines().count() as u64,
            stats.published
        );
        std::fs::remove_file(path).unwrap();
    }
}
