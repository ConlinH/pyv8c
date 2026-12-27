//! Independent writer drains every published record after host exit.
use super::super::{Error, console::Console, journal::Journal};
use super::protocol::*;
use std::{io, path::Path, sync::atomic::Ordering};

#[cfg(windows)]
pub fn writer_main(
    map_name: &str,
    path: Option<&Path>,
    format: &str,
    console: bool,
) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{WAIT_FAILED, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForMultipleObjects},
    };
    let mapping = map_open(map_name)?;
    let shared = mapping.shared();
    let wake = open_event(&format!("{map_name}.wake"))?;
    let ack = open_event(&format!("{map_name}.ack"))?;
    let space = open_event(&format!("{map_name}.space"))?;
    let host = match Handle::new(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, shared.host_pid) }) {
        Ok(handle) => handle,
        Err(error) => {
            shared.fail(&Error::io("open", error));
            shared.ready.store(1, Ordering::Release);
            shared.done.store(1, Ordering::Release);
            let _ = signal(ack.0);
            return Err(io::Error::last_os_error());
        }
    };
    shared.writer_pid.store(
        unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() },
        Ordering::Release,
    );
    let result = (|| {
        let mut journal = path
            .map(|p| Journal::open(p, format))
            .transpose()
            .map_err(|error| Error::io("open", error))?;
        let mirror = journal.is_some();
        let mut display = if console {
            match Console::start(mirror) {
                Ok(output) => Some(output),
                Err(_) if mirror => None,
                Err(error) => return Err(Error::io("open", error)),
            }
        } else if mirror {
            None
        } else {
            return Err(Error::new("open", "missing log destination"));
        };
        shared.ready.store(1, Ordering::Release);
        signal(ack.0).map_err(|error| Error::io("open", error))?;
        loop {
            let read = shared.read_seq.load(Ordering::Acquire);
            // Acquire the seal before the final observation of write_seq.
            let closed = shared.closed.load(Ordering::Acquire) != 0;
            let published = shared.write_seq.load(Ordering::Acquire);
            let flush = shared.flush_seq.load(Ordering::Acquire);
            let done = closed && read == published;
            if let Some(file) = &journal
                && (done || (flush > shared.durable_seq.load(Ordering::Acquire) && read >= flush))
            {
                file.flush_durable()
                    .map_err(|error| Error::io("sync", error))?;
                shared.durable_seq.store(read, Ordering::Release);
                signal(ack.0).map_err(|error| Error::io("sync", error))?;
            }
            if done {
                if let Some(output) = display {
                    shared
                        .console_dropped
                        .store(output.finish(read), Ordering::Release);
                }
                shared.done.store(1, Ordering::Release);
                signal(ack.0).map_err(|error| Error::io("sync", error))?;
                signal(space.0).map_err(|error| Error::io("sync", error))?;
                return Ok(());
            }
            if read < published {
                let end = published.min(read.saturating_add(64));
                let mut events = Vec::with_capacity((end - read) as usize);
                let mut cursor = shared.consumed_bytes.load(Ordering::Relaxed);
                for absolute in read..end {
                    events.push(mapping.decode(&mut cursor, absolute + 1)?);
                }
                if let Some(file) = &mut journal {
                    file.append_buffered(&events)
                        .map_err(|error| Error::io("write", error))?;
                }
                if console {
                    let dropped = match &mut display {
                        Some(output) => output
                            .submit(events)
                            .map_err(|error| Error::io("write", error))?,
                        None => end - read,
                    };
                    if dropped != 0 {
                        shared.console_dropped.fetch_add(dropped, Ordering::Relaxed);
                    }
                }
                shared.read_seq.store(end, Ordering::Release);
                shared.consumed_bytes.store(cursor, Ordering::Release);
                signal(space.0).map_err(|error| Error::io("write", error))?;
                // File flush waiters only need a signal after sync_all.
                if !mirror {
                    signal(ack.0).map_err(|error| Error::io("write", error))?;
                }
                continue;
            }
            let handles = [wake.0, host.0];
            match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, u32::MAX) } {
                n if n == WAIT_OBJECT_0 => {}
                n if n == WAIT_OBJECT_0 + 1 => {
                    shared.closed.store(1, Ordering::Release);
                }
                WAIT_FAILED => return Err(Error::io("write", io::Error::last_os_error())),
                _ => return Err(Error::new("write", "unexpected sidecar wait result")),
            }
        }
    })();
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            shared.fail(&error);
            shared.ready.store(1, Ordering::Release);
            shared.done.store(1, Ordering::Release);
            let _ = signal(ack.0);
            let _ = signal(space.0);
            Err(io::Error::other(error.to_string()))
        }
    }
}

#[cfg(unix)]
pub fn writer_main(spec: &str, path: Option<&Path>, format: &str, console: bool) -> io::Result<()> {
    use std::os::fd::RawFd;
    use std::ptr;

    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    let mut parts = spec.split(':');
    let (Some(shm_name), Some(wake_s), Some(ack_s), Some(space_s), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid log IPC descriptor specification",
        ));
    };
    let parse_fd = |text: &str| -> io::Result<Fd> {
        let fd: RawFd = text
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid IPC fd"))?;
        if fd < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative IPC fd",
            ));
        }
        Ok(Fd(fd))
    };
    let wake_r = parse_fd(wake_s)?;
    let ack_w = parse_fd(ack_s)?;
    let space_w = parse_fd(space_s)?;
    for fd in [wake_r.0, ack_w.0, space_w.0] {
        set_cloexec(fd)?;
        set_nonblock(fd)?;
    }

    let mapping = map_open(shm_name)?;
    let shared = mapping.shared();
    shared
        .writer_pid
        .store(std::process::id(), Ordering::Release);

    let result = (|| {
        let mut host_exited = false;
        let kq_raw = unsafe { libc::kqueue() };
        if kq_raw < 0 {
            return Err(Error::io("open", io::Error::last_os_error()));
        }
        let kq = Fd(kq_raw);
        let wake_change = libc::kevent {
            ident: wake_r.0 as usize,
            filter: libc::EVFILT_READ,
            flags: libc::EV_ADD,
            fflags: 0,
            data: 0,
            udata: ptr::null_mut(),
        };
        if unsafe { libc::kevent(kq.0, &wake_change, 1, ptr::null_mut(), 0, ptr::null()) } != 0 {
            return Err(Error::io("open", io::Error::last_os_error()));
        }
        let proc_change = libc::kevent {
            ident: shared.host_pid as usize,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: ptr::null_mut(),
        };
        if unsafe { libc::kevent(kq.0, &proc_change, 1, ptr::null_mut(), 0, ptr::null()) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                host_exited = true;
                shared.closed.store(1, Ordering::Release);
            } else {
                return Err(Error::io("open", error));
            }
        } else if unsafe { libc::getppid() } as u32 != shared.host_pid {
            // Host exited and may have had its PID reused before kevent registered.
            host_exited = true;
            shared.closed.store(1, Ordering::Release);
        }

        let mut journal = path
            .map(|p| Journal::open(p, format))
            .transpose()
            .map_err(|error| Error::io("open", error))?;
        let mirror = journal.is_some();
        let mut display = if console {
            match Console::start(mirror) {
                Ok(output) => Some(output),
                Err(_) if mirror => None,
                Err(error) => return Err(Error::io("open", error)),
            }
        } else if mirror {
            None
        } else {
            return Err(Error::new("open", "missing log destination"));
        };
        shared.ready.store(1, Ordering::Release);
        signal_fd(ack_w.0, true).map_err(|error| Error::io("open", error))?;
        loop {
            let read = shared.read_seq.load(Ordering::Acquire);
            // Acquire the seal before the final observation of write_seq.
            let closed = shared.closed.load(Ordering::Acquire) != 0;
            let published = shared.write_seq.load(Ordering::Acquire);
            let flush = shared.flush_seq.load(Ordering::Acquire);
            let done = closed && read == published;
            if let Some(file) = &journal
                && (done || (flush > shared.durable_seq.load(Ordering::Acquire) && read >= flush))
            {
                file.flush_durable()
                    .map_err(|error| Error::io("sync", error))?;
                shared.durable_seq.store(read, Ordering::Release);
                signal_fd(ack_w.0, true).map_err(|error| Error::io("sync", error))?;
            }
            if done {
                if let Some(output) = display {
                    shared
                        .console_dropped
                        .store(output.finish(read), Ordering::Release);
                }
                shared.done.store(1, Ordering::Release);
                signal_fd(ack_w.0, true).map_err(|error| Error::io("sync", error))?;
                signal_fd(space_w.0, true).map_err(|error| Error::io("sync", error))?;
                return Ok(());
            }
            if read < published {
                let end = published.min(read.saturating_add(64));
                let mut events = Vec::with_capacity((end - read) as usize);
                let mut cursor = shared.consumed_bytes.load(Ordering::Relaxed);
                for absolute in read..end {
                    events.push(mapping.decode(&mut cursor, absolute + 1)?);
                }
                if let Some(file) = &mut journal {
                    file.append_buffered(&events)
                        .map_err(|error| Error::io("write", error))?;
                }
                if console {
                    let dropped = match &mut display {
                        Some(output) => output
                            .submit(events)
                            .map_err(|error| Error::io("write", error))?,
                        None => end - read,
                    };
                    if dropped != 0 {
                        shared.console_dropped.fetch_add(dropped, Ordering::Relaxed);
                    }
                }
                shared.read_seq.store(end, Ordering::Release);
                shared.consumed_bytes.store(cursor, Ordering::Release);
                signal_fd(space_w.0, true).map_err(|error| Error::io("write", error))?;
                // File flush waiters only need a signal after sync_all.
                if !mirror {
                    signal_fd(ack_w.0, true).map_err(|error| Error::io("write", error))?;
                }
                continue;
            }
            if host_exited {
                shared.closed.store(1, Ordering::Release);
                continue;
            }
            let empty = libc::kevent {
                ident: 0,
                filter: 0,
                flags: 0,
                fflags: 0,
                data: 0,
                udata: ptr::null_mut(),
            };
            let mut events = [empty, empty];
            let count =
                unsafe { libc::kevent(kq.0, ptr::null(), 0, events.as_mut_ptr(), 2, ptr::null()) };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(Error::io("write", error));
            }
            for event in &events[..count as usize] {
                if event.filter == libc::EVFILT_PROC {
                    host_exited = true;
                    shared.closed.store(1, Ordering::Release);
                } else if event.filter == libc::EVFILT_READ {
                    let eof = drain_fd(wake_r.0).map_err(|error| Error::io("write", error))?;
                    if eof || (event.flags & libc::EV_EOF) != 0 {
                        host_exited = true;
                        shared.closed.store(1, Ordering::Release);
                    }
                }
            }
        }
    })();
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            shared.fail(&error);
            shared.ready.store(1, Ordering::Release);
            shared.done.store(1, Ordering::Release);
            let _ = signal_fd(ack_w.0, true);
            let _ = signal_fd(space_w.0, true);
            Err(io::Error::other(error.to_string()))
        }
    }
}
