//! Host publication, backpressure and acknowledgements. No file I/O here.
use super::super::{Error, Event, Stats};
use super::protocol::*;
use std::{
    io::{self, IsTerminal},
    path::Path,
    process::{Child, Command, Stdio},
    ptr,
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    time::{Duration, Instant},
};
#[cfg(windows)]
use std::{mem::size_of, os::windows::io::AsRawHandle};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{ERROR_TIMEOUT, HANDLE, WAIT_FAILED, WAIT_TIMEOUT},
    System::{
        JobObjects::IsProcessInJob,
        Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, GetCurrentProcess, GetExitCodeProcess,
            WaitForMultipleObjects, WaitOnAddress, WakeByAddressAll,
        },
    },
};

struct Budget {
    start: Instant,
    timeout: Duration,
    stage: &'static str,
}
impl Budget {
    fn new(timeout: Duration, stage: &'static str) -> Self {
        Self {
            start: Instant::now(),
            timeout,
            stage,
        }
    }
    fn remaining(&self) -> Result<Duration, Error> {
        let remaining = self.timeout.saturating_sub(self.start.elapsed());
        if remaining.is_zero() {
            return Err(Error::new(self.stage, "log operation timed out"));
        }
        Ok(remaining)
    }
    fn millis(&self) -> Result<u32, Error> {
        Ok(self
            .remaining()?
            .as_micros()
            .div_ceil(1000)
            .clamp(1, u128::from(u32::MAX - 1)) as u32)
    }
    #[cfg(windows)]
    fn wait(&self, handles: &[HANDLE]) -> Result<u32, Error> {
        loop {
            let ms = self.millis()?;
            match unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, ms) } {
                WAIT_TIMEOUT => continue,
                WAIT_FAILED => return Err(Error::io(self.stage, io::Error::last_os_error())),
                n if n < handles.len() as u32 => return Ok(n),
                _ => return Err(Error::new(self.stage, "unexpected wait status")),
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    // Auto-reset events have exactly one host waiter each. Serializing flush and
    // publication independently lets producers continue while a file sync runs.
    // A try-publisher never waits, even to release its permit. Only explicit
    // waiting operations park on this process-local address. 0 free, 1 held,
    // 2 held with potential waiters.
    #[derive(Default)]
    struct Gate(AtomicU32);
    struct Permit<'a>(&'a AtomicU32);
    impl Gate {
        fn try_enter(&self) -> Option<Permit<'_>> {
            self.0
                .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
                .ok()
                .map(|_| Permit(&self.0))
        }

        fn enter(&self, budget: &Budget) -> Result<Permit<'_>, Error> {
            if let Some(permit) = self.try_enter() {
                return Ok(permit);
            }
            let busy = 2u32;
            loop {
                let ms = budget.millis()?;
                if self.0.swap(busy, Ordering::Acquire) == 0 {
                    return Ok(Permit(&self.0));
                }
                // WaitOnAddress compares before sleeping, including races with Drop.
                let ok = unsafe {
                    WaitOnAddress(
                        self.0.as_ptr().cast(),
                        (&raw const busy).cast(),
                        size_of::<u32>(),
                        ms,
                    )
                };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_TIMEOUT as i32) {
                        return Err(Error::io(budget.stage, error));
                    }
                }
            }
        }
    }
    impl Drop for Permit<'_> {
        fn drop(&mut self) {
            if self.0.swap(0, Ordering::Release) == 2 {
                unsafe { WakeByAddressAll(self.0.as_ptr().cast()) };
            }
        }
    }

    pub(crate) struct ProcessWriter {
        mapping: Mapping,
        wake: Handle,
        ack: Handle,
        space: Handle,
        child: Child,
        publish: Gate,
        produced_bytes: AtomicU64,
        flush: Gate,
        closing: AtomicBool,
        file: bool,
    }

    // SAFETY: all host threads retain an Arc during calls; the mapping and handles
    // outlive every waiter. Only the publication permit writes frames. The writer
    // reads them between acquiring write_seq and releasing consumed_bytes.
    unsafe impl Send for ProcessWriter {}
    unsafe impl Sync for ProcessWriter {}

    fn in_job() -> io::Result<bool> {
        let mut in_job = 0;
        if unsafe { IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &mut in_job) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(in_job != 0)
    }

    impl ProcessWriter {
        pub fn start(
            executable: &Path,
            path: Option<&Path>,
            format: &str,
            console: bool,
        ) -> Result<Self, Error> {
            use std::os::windows::process::CommandExt;
            let open = |e| Error::io("open", e);
            let name = unique_name("map");
            let host_pid = std::process::id();
            let mapping = map_create(&name, host_pid).map_err(open)?;
            let wake = make_event(&format!("{name}.wake")).map_err(open)?;
            let ack = make_event(&format!("{name}.ack")).map_err(open)?;
            let space = make_event(&format!("{name}.space")).map_err(open)?;
            if path.is_none() && !console {
                return Err(Error::new("open", "missing log destination"));
            }
            // An actual console buffer is only valid in processes sharing that
            // console. Redirected handles work without creating a new window.
            let flags = if console && io::stderr().is_terminal() {
                0
            } else {
                CREATE_NO_WINDOW
            } | if in_job().map_err(open)? {
                CREATE_BREAKAWAY_FROM_JOB
            } else {
                0
            };
            let mut child = Command::new(executable)
                .arg(&name)
                .arg(path.unwrap_or_else(|| Path::new("")))
                .arg(format)
                .arg(console.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(if console {
                    Stdio::inherit()
                } else {
                    Stdio::null()
                })
                .creation_flags(flags)
                .spawn()
                .map_err(open)?;
            let startup = (|| {
                let index =
                    Budget::new(START_TIMEOUT, "open").wait(&[child.as_raw_handle(), ack.0])?;
                let shared = mapping.shared();
                shared.check()?;
                if index == 0
                    || shared.ready.load(Ordering::Acquire) != 1
                    || shared.writer_pid.load(Ordering::Acquire) != child.id()
                {
                    return Err(Error::new(
                        "open",
                        "writer exited or failed its protocol handshake",
                    ));
                }
                Ok(())
            })();
            if let Err(error) = startup {
                // No event may be accepted before the handshake.
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok(Self {
                mapping,
                wake,
                ack,
                space,
                child,
                publish: Gate::default(),
                produced_bytes: AtomicU64::new(0),
                flush: Gate::default(),
                closing: AtomicBool::new(false),
                file: path.is_some(),
            })
        }

        pub fn pid(&self) -> u32 {
            self.child.id()
        }

        fn check(&self) -> Result<(), Error> {
            let shared = self.mapping.shared();
            let process = self.child.as_raw_handle();
            let exited = wait(process, 0).map_err(|e| Error::io("writer_exit", e))?;
            shared.check()?;
            if exited {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
                    return Err(Error::io("writer_exit", io::Error::last_os_error()));
                }
                if code != 0
                    || shared.done.load(Ordering::Acquire) == 0
                    || shared.closed.load(Ordering::Acquire) == 0
                {
                    return Err(Error::new(
                        "writer_exit",
                        format!("log writer exited unexpectedly (code {code})"),
                    ));
                }
            }
            Ok(())
        }

        pub fn publish(&self, event: Event, timeout: Option<Duration>) -> Result<u64, Error> {
            let budget = timeout.map(|t| Budget::new(t, "publish"));
            // Serialization is independent of ordering. The reader derives local
            // from the committed sequence, never from a speculative reservation.
            let bytes =
                serde_json::to_vec(&event).map_err(|e| Error::new("validation", e.to_string()))?;
            if bytes.len() > PAYLOAD_BYTES {
                return Err(Error::new(
                    "validation",
                    "encoded log record exceeds the 64 KiB limit",
                ));
            }
            let shared = self.mapping.shared();
            // Keep kernel calls outside the immediate producer's critical section.
            if budget.is_none() {
                self.check()?;
            }
            let permit = match &budget {
                Some(b) => self.publish.enter(b)?,
                None => self.publish.try_enter().ok_or_else(|| {
                    shared.backpressure.fetch_add(1, Ordering::Relaxed);
                    Error::new("backpressure", "another producer is publishing")
                })?,
            };
            let next = shared
                .write_seq
                .load(Ordering::Relaxed)
                .checked_add(1)
                .ok_or_else(|| Error::new("publish", "publication sequence overflow"))?;
            let cursor = self.produced_bytes.load(Ordering::Relaxed);
            let (data, end) = self.mapping.frame(cursor, bytes.len());
            let mut stalled = false;
            loop {
                if self.closing.load(Ordering::Acquire) {
                    return Err(Error::new("publish", "log writer is closing"));
                }
                if budget.is_some() {
                    self.check()?;
                }
                if end - shared.consumed_bytes.load(Ordering::Acquire) <= RING_BYTES as u64 {
                    break;
                }
                if !stalled {
                    shared.backpressure.fetch_add(1, Ordering::Relaxed);
                    stalled = true;
                }
                let Some(b) = &budget else {
                    return Err(Error::new("backpressure", "log buffer is full"));
                };
                b.wait(&[self.space.0, self.child.as_raw_handle()])?;
            }
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
                ptr::write(self.mapping.header(cursor), bytes.len() as u32);
            }
            if let Some(b) = &budget {
                b.remaining()?;
            }
            self.produced_bytes.store(end, Ordering::Relaxed);
            shared.write_seq.store(next, Ordering::Release);
            drop(permit);
            signal(self.wake.0).map_err(|e| Error {
                published: true,
                ..Error::io("publish", e)
            })?;
            Ok(next)
        }

        pub fn flush(&self, timeout: Duration) -> Result<u64, Error> {
            let budget = Budget::new(timeout, "sync");
            let shared = self.mapping.shared();
            let target = shared.write_seq.load(Ordering::Acquire);
            let _permit = self.flush.enter(&budget)?;
            self.check()?;
            let completed = if self.file {
                &shared.durable_seq
            } else {
                &shared.read_seq
            };
            if completed.load(Ordering::Acquire) < target {
                shared.flush_seq.store(target, Ordering::Release);
                signal(self.wake.0).map_err(|e| Error::io("sync", e))?;
                while completed.load(Ordering::Acquire) < target {
                    self.check()?;
                    budget.wait(&[self.ack.0, self.child.as_raw_handle()])?;
                }
            }
            Ok(target)
        }

        pub fn stats(&self) -> Stats {
            let shared = self.mapping.shared();
            let error = self.check().err();
            let state = if error.is_some() {
                "failed"
            } else if self.closing.load(Ordering::Acquire) {
                "closing"
            } else {
                "open"
            };
            let durable = shared.durable_seq.load(Ordering::Acquire);
            let written = shared.read_seq.load(Ordering::Acquire);
            let published = shared.write_seq.load(Ordering::Acquire);
            Stats {
                state,
                published,
                written,
                durable,
                pending: published.saturating_sub(written),
                backpressure_count: shared.backpressure.load(Ordering::Relaxed),
                writer_pid: self.pid(),
                last_error: error.map(|e| e.to_string()),
                console_dropped: shared.console_dropped.load(Ordering::Acquire),
            }
        }

        pub fn finish(&self) -> Result<(), Error> {
            let budget = Budget::new(CLOSE_TIMEOUT, "writer_exit");
            self.closing.store(true, Ordering::Release);
            // Interrupt a full-ring publisher. Do not hold a permit over I/O.
            signal(self.space.0).map_err(|e| Error::io("writer_exit", e))?;
            {
                let _permit = self.publish.enter(&budget)?;
                self.seal().map_err(|e| Error::io("writer_exit", e))?;
            }
            budget.wait(&[self.child.as_raw_handle()])?;
            self.check()?;
            let shared = self.mapping.shared();
            let completed = if self.file {
                &shared.durable_seq
            } else {
                &shared.read_seq
            };
            if completed.load(Ordering::Acquire) != shared.write_seq.load(Ordering::Acquire) {
                return Err(Error::new(
                    "writer_exit",
                    "writer did not finish all published records",
                ));
            }
            Ok(())
        }

        fn seal(&self) -> io::Result<()> {
            self.mapping.shared().closed.store(1, Ordering::Release);
            signal(self.wake.0)
        }
    }

    impl Drop for ProcessWriter {
        fn drop(&mut self) {
            // The final Arc can also be dropped during interpreter shutdown.
            // The writer owns its own view, so no thread has to wait here.
            if self.mapping.shared().closed.load(Ordering::Acquire) == 0 {
                let _ = self.seal();
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::ExitStatus;
    use std::sync::{Condvar, Mutex};

    // 0 free, 1 held, 2 held with potential waiters.
    // A try-publisher never locks or waits, even when releasing its permit.
    #[derive(Default)]
    struct Gate {
        state: AtomicU32,
        wait: Mutex<()>,
        changed: Condvar,
    }
    struct Permit<'a>(&'a Gate);
    impl Gate {
        fn try_enter(&self) -> Option<Permit<'_>> {
            self.state
                .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
                .ok()
                .map(|_| Permit(self))
        }

        fn enter(&self, budget: &Budget) -> Result<Permit<'_>, Error> {
            if let Some(permit) = self.try_enter() {
                return Ok(permit);
            }
            let mut guard = self.wait.lock().unwrap();
            loop {
                if self.state.swap(2, Ordering::Acquire) == 0 {
                    return Ok(Permit(self));
                }
                let remaining = budget.remaining()?;
                let (next, _) = self.changed.wait_timeout(guard, remaining).unwrap();
                guard = next;
            }
        }
    }
    impl Drop for Permit<'_> {
        fn drop(&mut self) {
            if self.0.state.swap(0, Ordering::Release) == 2 {
                let _guard = self.0.wait.lock().unwrap();
                self.0.changed.notify_all();
            }
        }
    }

    enum ChildState {
        Running(Child),
        Exited(ExitStatus),
    }

    pub(crate) struct ProcessWriter {
        mapping: Mapping,
        wake_w: Fd,
        ack_r: Fd,
        space_r: Fd,
        close_r: Fd,
        close_w: Fd,
        child_pid: u32,
        child: Mutex<ChildState>,
        publish: Gate,
        produced_bytes: AtomicU64,
        flush: Gate,
        closing: AtomicBool,
        file: bool,
    }

    // SAFETY: all host threads retain an Arc during calls; the mapping and fds
    // outlive every waiter. Only the publication permit writes frames. The writer
    // reads them between acquiring write_seq and releasing consumed_bytes.
    unsafe impl Send for ProcessWriter {}
    unsafe impl Sync for ProcessWriter {}

    impl ProcessWriter {
        pub fn start(
            executable: &Path,
            path: Option<&Path>,
            format: &str,
            console: bool,
        ) -> Result<Self, Error> {
            let open = |e| Error::io("open", e);
            if path.is_none() && !console {
                return Err(Error::new("open", "missing log destination"));
            }
            let shm_name = unique_name("map");
            let host_pid = std::process::id();
            let mapping = map_create(&shm_name, host_pid).map_err(open)?;
            let setup_pipes = (|| -> io::Result<_> {
                let wake = make_pipe()?;
                let ack = make_pipe()?;
                let space = make_pipe()?;
                let close = make_pipe()?;
                Ok((wake, ack, space, close))
            })();
            let ((wake_r, wake_w), (ack_r, ack_w), (space_r, space_w), (close_r, close_w)) =
                match setup_pipes {
                    Ok(pipes) => pipes,
                    Err(error) => {
                        shm_unlink_quiet(&shm_name);
                        return Err(open(error));
                    }
                };
            let spec = format!("{shm_name}:{}:{}:{}", wake_r.0, ack_w.0, space_w.0);
            let inherit_wake_r = wake_r.0;
            let inherit_ack_w = ack_w.0;
            let inherit_space_w = space_w.0;
            let detach = !(console && io::stderr().is_terminal());
            let mut command = Command::new(executable);
            command
                .arg(&spec)
                .arg(path.unwrap_or_else(|| Path::new("")))
                .arg(format)
                .arg(console.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(if console {
                    Stdio::inherit()
                } else {
                    Stdio::null()
                });
            // SAFETY: only async-signal-safe fcntl/setpgid calls run in pre_exec.
            unsafe {
                command.pre_exec(move || {
                    clear_cloexec(inherit_wake_r)?;
                    clear_cloexec(inherit_ack_w)?;
                    clear_cloexec(inherit_space_w)?;
                    if detach {
                        let _ = libc::setpgid(0, 0);
                    }
                    Ok(())
                });
            }
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) => {
                    shm_unlink_quiet(&shm_name);
                    return Err(open(error));
                }
            };
            let child_pid = child.id();
            // Drop host copies of child-side pipe ends so EOF reflects child exit.
            drop((wake_r, ack_w, space_w));
            let startup = (|| {
                let budget = Budget::new(START_TIMEOUT, "open");
                let shared = mapping.shared();
                loop {
                    shared.check()?;
                    if shared.ready.load(Ordering::Acquire) == 1
                        && shared.writer_pid.load(Ordering::Acquire) == child_pid
                    {
                        return Ok(());
                    }
                    let ms = budget.millis()?.min(i32::MAX as u32) as i32;
                    if poll_fds(&[ack_r.0], ms).map_err(open)?.is_some() {
                        let eof = drain_fd(ack_r.0).map_err(open)?;
                        shared.check()?;
                        if shared.ready.load(Ordering::Acquire) == 1
                            && shared.writer_pid.load(Ordering::Acquire) == child_pid
                        {
                            return Ok(());
                        }
                        if eof {
                            return Err(Error::new(
                                "open",
                                "writer exited or failed its protocol handshake",
                            ));
                        }
                    }
                }
            })();
            if let Err(error) = startup {
                let _ = child.kill();
                let _ = child.wait();
                shm_unlink_quiet(&shm_name);
                return Err(error);
            }
            Ok(Self {
                mapping,
                wake_w,
                ack_r,
                space_r,
                close_r,
                close_w,
                child_pid,
                child: Mutex::new(ChildState::Running(child)),
                publish: Gate::default(),
                produced_bytes: AtomicU64::new(0),
                flush: Gate::default(),
                closing: AtomicBool::new(false),
                file: path.is_some(),
            })
        }

        pub fn pid(&self) -> u32 {
            self.child_pid
        }

        fn poll_exit(&self) -> io::Result<Option<ExitStatus>> {
            let mut state = self.child.lock().unwrap();
            match &mut *state {
                ChildState::Exited(status) => Ok(Some(*status)),
                ChildState::Running(child) => match child.try_wait()? {
                    Some(status) => {
                        *state = ChildState::Exited(status);
                        Ok(Some(status))
                    }
                    None => Ok(None),
                },
            }
        }

        fn check(&self) -> Result<(), Error> {
            let shared = self.mapping.shared();
            let exited = self.poll_exit().map_err(|e| Error::io("writer_exit", e))?;
            shared.check()?;
            if let Some(status) = exited {
                let code = status.code().unwrap_or(-1);
                if !status.success()
                    || shared.done.load(Ordering::Acquire) == 0
                    || shared.closed.load(Ordering::Acquire) == 0
                {
                    return Err(Error::new(
                        "writer_exit",
                        format!("log writer exited unexpectedly (code {code})"),
                    ));
                }
            }
            Ok(())
        }

        pub fn publish(&self, event: Event, timeout: Option<Duration>) -> Result<u64, Error> {
            let budget = timeout.map(|t| Budget::new(t, "publish"));
            let bytes =
                serde_json::to_vec(&event).map_err(|e| Error::new("validation", e.to_string()))?;
            if bytes.len() > PAYLOAD_BYTES {
                return Err(Error::new(
                    "validation",
                    "encoded log record exceeds the 64 KiB limit",
                ));
            }
            let shared = self.mapping.shared();
            if budget.is_none() {
                self.check()?;
            }
            let permit = match &budget {
                Some(b) => self.publish.enter(b)?,
                None => self.publish.try_enter().ok_or_else(|| {
                    shared.backpressure.fetch_add(1, Ordering::Relaxed);
                    Error::new("backpressure", "another producer is publishing")
                })?,
            };
            let next = shared
                .write_seq
                .load(Ordering::Relaxed)
                .checked_add(1)
                .ok_or_else(|| Error::new("publish", "publication sequence overflow"))?;
            let cursor = self.produced_bytes.load(Ordering::Relaxed);
            let (data, end) = self.mapping.frame(cursor, bytes.len());
            let mut stalled = false;
            loop {
                if self.closing.load(Ordering::Acquire) {
                    return Err(Error::new("publish", "log writer is closing"));
                }
                if budget.is_some() {
                    self.check()?;
                }
                if end - shared.consumed_bytes.load(Ordering::Acquire) <= RING_BYTES as u64 {
                    break;
                }
                if !stalled {
                    shared.backpressure.fetch_add(1, Ordering::Relaxed);
                    stalled = true;
                }
                let Some(b) = &budget else {
                    return Err(Error::new("backpressure", "log buffer is full"));
                };
                let ms = b.millis()?.min(i32::MAX as u32) as i32;
                if let Some(index) = poll_fds(&[self.space_r.0, self.close_r.0], ms)
                    .map_err(|e| Error::io(b.stage, e))?
                {
                    let fd = if index == 0 {
                        self.space_r.0
                    } else {
                        self.close_r.0
                    };
                    let eof = drain_fd(fd).map_err(|e| Error::io(b.stage, e))?;
                    if index == 0 && eof {
                        self.check()?;
                        return Err(Error::new("writer_exit", "log writer exited unexpectedly"));
                    }
                }
            }
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
                ptr::write(self.mapping.header(cursor), bytes.len() as u32);
            }
            if let Some(b) = &budget {
                b.remaining()?;
            }
            self.produced_bytes.store(end, Ordering::Relaxed);
            shared.write_seq.store(next, Ordering::Release);
            drop(permit);
            signal_fd(self.wake_w.0, false).map_err(|e| Error {
                published: true,
                ..Error::io("publish", e)
            })?;
            Ok(next)
        }

        pub fn flush(&self, timeout: Duration) -> Result<u64, Error> {
            let budget = Budget::new(timeout, "sync");
            let shared = self.mapping.shared();
            let target = shared.write_seq.load(Ordering::Acquire);
            let _permit = self.flush.enter(&budget)?;
            self.check()?;
            let completed = if self.file {
                &shared.durable_seq
            } else {
                &shared.read_seq
            };
            if completed.load(Ordering::Acquire) < target {
                shared.flush_seq.store(target, Ordering::Release);
                signal_fd(self.wake_w.0, false).map_err(|e| Error::io("sync", e))?;
                while completed.load(Ordering::Acquire) < target {
                    self.check()?;
                    let ms = budget.millis()?.min(i32::MAX as u32) as i32;
                    if poll_fds(&[self.ack_r.0], ms)
                        .map_err(|e| Error::io("sync", e))?
                        .is_some()
                    {
                        let eof = drain_fd(self.ack_r.0).map_err(|e| Error::io("sync", e))?;
                        if eof && completed.load(Ordering::Acquire) < target {
                            self.check()?;
                            return Err(Error::new("sync", "log writer closed before flush"));
                        }
                    }
                }
            }
            Ok(target)
        }

        pub fn stats(&self) -> Stats {
            let shared = self.mapping.shared();
            let error = self.check().err();
            let state = if error.is_some() {
                "failed"
            } else if self.closing.load(Ordering::Acquire) {
                "closing"
            } else {
                "open"
            };
            let durable = shared.durable_seq.load(Ordering::Acquire);
            let written = shared.read_seq.load(Ordering::Acquire);
            let published = shared.write_seq.load(Ordering::Acquire);
            Stats {
                state,
                published,
                written,
                durable,
                pending: published.saturating_sub(written),
                backpressure_count: shared.backpressure.load(Ordering::Relaxed),
                writer_pid: self.pid(),
                last_error: error.map(|e| e.to_string()),
                console_dropped: shared.console_dropped.load(Ordering::Acquire),
            }
        }

        fn wait_child(&self, budget: &Budget) -> Result<(), Error> {
            #[cfg(any(
                target_os = "macos",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd",
                target_os = "dragonfly"
            ))]
            {
                if self
                    .poll_exit()
                    .map_err(|e| Error::io("writer_exit", e))?
                    .is_some()
                {
                    return Ok(());
                }
                let raw_kq = unsafe { libc::kqueue() };
                if raw_kq < 0 {
                    return Err(Error::io("writer_exit", io::Error::last_os_error()));
                }
                let kq = Fd(raw_kq);
                let change = libc::kevent {
                    ident: self.child_pid as usize,
                    filter: libc::EVFILT_PROC,
                    flags: libc::EV_ADD | libc::EV_ONESHOT,
                    fflags: libc::NOTE_EXIT,
                    data: 0,
                    udata: ptr::null_mut(),
                };
                if unsafe { libc::kevent(kq.0, &change, 1, ptr::null_mut(), 0, ptr::null()) } != 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::ESRCH) {
                        return Err(Error::io("writer_exit", error));
                    }
                    let mut state = self.child.lock().unwrap();
                    if let ChildState::Running(child) = &mut *state {
                        let status = child.wait().map_err(|e| Error::io("writer_exit", e))?;
                        *state = ChildState::Exited(status);
                    }
                    return Ok(());
                }
                loop {
                    if self
                        .poll_exit()
                        .map_err(|e| Error::io("writer_exit", e))?
                        .is_some()
                    {
                        return Ok(());
                    }
                    let remaining = budget.remaining()?;
                    let timeout = libc::timespec {
                        tv_sec: remaining.as_secs() as libc::time_t,
                        tv_nsec: remaining.subsec_nanos() as libc::c_long,
                    };
                    let mut event = libc::kevent {
                        ident: 0,
                        filter: 0,
                        flags: 0,
                        fflags: 0,
                        data: 0,
                        udata: ptr::null_mut(),
                    };
                    let ready =
                        unsafe { libc::kevent(kq.0, ptr::null(), 0, &mut event, 1, &timeout) };
                    if ready < 0 {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return Err(Error::io("writer_exit", error));
                    }
                    if ready > 0 {
                        let mut state = self.child.lock().unwrap();
                        if let ChildState::Running(child) = &mut *state {
                            let status = child.wait().map_err(|e| Error::io("writer_exit", e))?;
                            *state = ChildState::Exited(status);
                        }
                        return Ok(());
                    }
                }
            }
            #[cfg(not(any(
                target_os = "macos",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd",
                target_os = "dragonfly"
            )))]
            {
                loop {
                    if self
                        .poll_exit()
                        .map_err(|e| Error::io("writer_exit", e))?
                        .is_some()
                    {
                        return Ok(());
                    }
                    let ms = budget.millis()?.min(50) as i32;
                    let _ =
                        poll_fds(&[self.ack_r.0], ms).map_err(|e| Error::io("writer_exit", e))?;
                }
            }
        }

        pub fn finish(&self) -> Result<(), Error> {
            let budget = Budget::new(CLOSE_TIMEOUT, "writer_exit");
            self.closing.store(true, Ordering::Release);
            // Interrupt a full-ring publisher without holding a permit over I/O.
            signal_fd(self.close_w.0, true).map_err(|e| Error::io("writer_exit", e))?;
            {
                let _permit = self.publish.enter(&budget)?;
                self.seal().map_err(|e| Error::io("writer_exit", e))?;
            }
            self.wait_child(&budget)?;
            self.check()?;
            let shared = self.mapping.shared();
            let completed = if self.file {
                &shared.durable_seq
            } else {
                &shared.read_seq
            };
            if completed.load(Ordering::Acquire) != shared.write_seq.load(Ordering::Acquire) {
                return Err(Error::new(
                    "writer_exit",
                    "writer did not finish all published records",
                ));
            }
            Ok(())
        }

        fn seal(&self) -> io::Result<()> {
            self.mapping.shared().closed.store(1, Ordering::Release);
            signal_fd(self.wake_w.0, true)
        }
    }

    impl Drop for ProcessWriter {
        fn drop(&mut self) {
            if self.mapping.shared().closed.load(Ordering::Acquire) == 0 {
                let _ = self.seal();
            }
        }
    }
}

pub(crate) use platform::ProcessWriter;
