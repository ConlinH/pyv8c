//! The sidecar owns stderr. Mirroring must never wait for a terminal or pipe
//! on the journal path. Console-only output instead acknowledges each batch.
use super::{Event, journal::format::Clock};
use std::io::{self, IsTerminal, Write};
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;
#[cfg(windows)]
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
    SetConsoleCtrlHandler, SetConsoleMode,
};

// Bound pending records, independent of the journal's variable batch size.
const MAX_PENDING: usize = 512;
const MIRROR_GRACE: Duration = Duration::from_millis(200);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(windows)]
unsafe extern "system" fn on_control(event: u32) -> i32 {
    // The host owns Ctrl+C. Its process handle wakes the writer for final sync.
    i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
}

#[cfg(windows)]
fn colors(stream: &io::Stderr) -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if !stream.is_terminal() {
        return std::env::var_os("FORCE_COLOR").is_some_and(|v| v != "0" && !v.is_empty());
    }
    let handle = stream.as_raw_handle();
    let mut mode = 0;
    // MSYS terminals may expose a pipe instead of a Windows console buffer.
    unsafe {
        GetConsoleMode(handle, &mut mode) == 0
            || mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(unix)]
fn colors(stream: &io::Stderr) -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if !stream.is_terminal() {
        return std::env::var_os("FORCE_COLOR").is_some_and(|v| v != "0" && !v.is_empty());
    }
    std::env::var_os("TERM").as_deref() != Some(std::ffi::OsStr::new("dumb"))
}

pub(super) struct Console {
    batches: SyncSender<Vec<Event>>,
    results: Receiver<io::Result<()>>,
    displayed: Arc<AtomicU64>,
    mirror: bool,
    submitted: u64,
}

impl Console {
    pub fn start(mirror: bool) -> io::Result<Self> {
        let stream = io::stderr();
        #[cfg(windows)]
        {
            if stream.as_raw_handle().is_null() {
                return Err(io::Error::other("stderr unavailable"));
            }
            if stream.is_terminal() {
                unsafe { SetConsoleCtrlHandler(Some(on_control), 1) };
            }
        }
        #[cfg(unix)]
        {
            if unsafe { libc::fcntl(libc::STDERR_FILENO, libc::F_GETFD) } == -1 {
                return Err(io::Error::other("stderr unavailable"));
            }
            if stream.is_terminal() {
                // The host owns SIGINT; its exit wakes the writer for final sync.
                unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
            }
        }
        let color = colors(&stream);
        let (batches, queue) = mpsc::sync_channel::<Vec<Event>>(MAX_PENDING);
        let (status, results) = mpsc::channel();
        let displayed = Arc::new(AtomicU64::new(0));
        let count = displayed.clone();
        std::thread::Builder::new()
            .name("log-console".into())
            .spawn(move || {
                let mut clock = Clock::default();
                let mut buffer = Vec::new();
                while let Ok(first) = queue.recv() {
                    buffer.clear();
                    let mut records = 0;
                    let result = (|| {
                        // Merge bursts already in the queue without delaying
                        // the first message of an otherwise idle terminal.
                        for batch in std::iter::once(first).chain(queue.try_iter()) {
                            records += batch.len() as u64;
                            for event in batch {
                                clock.loguru(&mut buffer, &event, color)?;
                            }
                            if records >= 64 || buffer.len() >= 64 * 1024 {
                                break;
                            }
                        }
                        stream.lock().write_all(&buffer)
                    })();
                    if let Err(error) = result {
                        let _ = status.send(Err(error));
                        return;
                    }
                    count.fetch_add(records, Ordering::Release);
                    if !mirror && status.send(Ok(())).is_err() {
                        return;
                    }
                }
                let _ = status.send(Ok(()));
            })?;
        Ok(Self {
            batches,
            results,
            displayed,
            mirror,
            submitted: 0,
        })
    }

    pub fn submit(&mut self, events: Vec<Event>) -> io::Result<u64> {
        if self.mirror {
            let size = events.len() as u64;
            let pending = self.submitted - self.displayed.load(Ordering::Acquire);
            if pending + size > MAX_PENDING as u64 || self.batches.try_send(events).is_err() {
                return Ok(size);
            }
            self.submitted += size;
            return Ok(0);
        }
        self.batches
            .send(events)
            .map_err(|_| io::Error::other("stderr worker stopped"))?;
        self.results
            .recv_timeout(WRITE_TIMEOUT)
            .map_err(io::Error::other)??;
        Ok(0)
    }

    pub fn finish(self, written: u64) -> u64 {
        drop(self.batches);
        // Only called after the file barrier. A stuck mirror thread has no
        // access to IPC or journal handles and ends with this sidecar process.
        if self.mirror {
            let _ = self.results.recv_timeout(MIRROR_GRACE);
        }
        written.saturating_sub(self.displayed.load(Ordering::Acquire))
    }
}
