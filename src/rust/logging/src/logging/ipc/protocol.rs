//! Shared memory layout and OS handle ownership for both processes.
use super::super::{Error, Event};
#[cfg(windows)]
use std::ffi::c_void;
use std::{
    io,
    mem::size_of,
    ptr,
    sync::atomic::{AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
        SetLastError, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
        },
        Threading::{
            CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
            WaitForSingleObject,
        },
    },
};
pub(super) const MAGIC: u64 = 0x3150_474f_4c43_5650; // PVCLOGP1
pub(super) const VERSION: u32 = 4;
// Commit the mapping once. Small records consume only their aligned frame,
// growing into untouched pages on demand without a new mapping or handshake.
pub(super) const RING_BYTES: usize = 16 * 1024 * 1024;
pub(super) const PAYLOAD_BYTES: usize = 64 * 1024;
pub(super) const HEADER: usize = size_of::<u32>();
pub(super) const START_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const ERROR_BYTES: usize = 512;
pub(super) const STAGES: [&str; 7] = [
    "",
    "open",
    "write",
    "sync",
    "writer_exit",
    "publish",
    "validation",
];

#[repr(C, align(64))]
pub(super) struct Shared {
    pub(super) magic: u64,
    pub(super) version: u32,
    pub(super) capacity: u32,
    pub(super) host_pid: u32,
    pub(super) writer_pid: AtomicU32,
    pub(super) ready: AtomicU32,
    pub(super) closed: AtomicU32,
    pub(super) done: AtomicU32,
    pub(super) failure: AtomicU32,
    pub(super) system_error: AtomicI32,
    pub(super) error_text: [AtomicU8; ERROR_BYTES],
    pub(super) write_seq: AtomicU64,
    pub(super) read_seq: AtomicU64,
    pub(super) consumed_bytes: AtomicU64,
    pub(super) durable_seq: AtomicU64,
    pub(super) flush_seq: AtomicU64,
    pub(super) backpressure: AtomicU64,
    pub(super) console_dropped: AtomicU64,
}

impl Shared {
    pub(super) fn new(host_pid: u32) -> Self {
        Self {
            magic: MAGIC,
            version: VERSION,
            capacity: RING_BYTES as u32,
            host_pid,
            writer_pid: AtomicU32::new(0),
            ready: AtomicU32::new(0),
            closed: AtomicU32::new(0),
            done: AtomicU32::new(0),
            failure: AtomicU32::new(0),
            system_error: AtomicI32::new(0),
            error_text: [const { AtomicU8::new(0) }; ERROR_BYTES],
            write_seq: AtomicU64::new(0),
            read_seq: AtomicU64::new(0),
            consumed_bytes: AtomicU64::new(0),
            durable_seq: AtomicU64::new(0),
            flush_seq: AtomicU64::new(0),
            backpressure: AtomicU64::new(0),
            console_dropped: AtomicU64::new(0),
        }
    }

    // The child reports one terminal error before exit. Publish its details last
    // via the stage word, so a racing stats/flush never sees a partial message.
    pub(super) fn fail(&self, error: &Error) {
        for (dst, byte) in self
            .error_text
            .iter()
            .take(ERROR_BYTES - 1)
            .zip(error.message.bytes())
        {
            dst.store(byte, Ordering::Relaxed);
        }
        self.system_error
            .store(error.system_error.unwrap_or_default(), Ordering::Relaxed);
        let stage = STAGES.iter().position(|&s| s == error.stage).unwrap_or(2);
        self.failure.store(stage as u32, Ordering::Release);
    }

    pub(super) fn check(&self) -> Result<(), Error> {
        let stage = self.failure.load(Ordering::Acquire);
        if stage == 0 {
            return Ok(());
        }
        let bytes: Vec<_> = self
            .error_text
            .iter()
            .map(|b| b.load(Ordering::Relaxed))
            .take_while(|b| *b != 0)
            .collect();
        let code = self.system_error.load(Ordering::Relaxed);
        Err(Error {
            system_error: (code != 0).then_some(code),
            ..Error::new(
                STAGES.get(stage as usize).copied().unwrap_or("writer_exit"),
                String::from_utf8_lossy(&bytes).into_owned(),
            )
        })
    }
}

#[cfg(windows)]
pub(super) struct Handle(pub(super) HANDLE);
#[cfg(windows)]
impl Handle {
    pub(super) fn created(handle: HANDLE) -> io::Result<Self> {
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let handle = Self::new(handle)?;
        if exists {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "log IPC name collision",
            ));
        }
        Ok(handle)
    }

    pub(super) fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::from_raw_os_error(
                unsafe { GetLastError() } as i32
            ))
        } else {
            Ok(Self(handle))
        }
    }
}
#[cfg(windows)]
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub(super) struct Mapping {
    #[cfg(windows)]
    pub(super) _handle: Handle,
    pub(super) base: *mut u8,
}
impl Mapping {
    pub(super) fn shared(&self) -> &Shared {
        unsafe { &*(self.base.cast::<Shared>()) }
    }
    // A length header always fits at the aligned cursor. If the body would
    // straddle the end, keep the header in place and put the body at offset 0.
    pub(super) fn header(&self, cursor: u64) -> *mut u32 {
        let index = cursor as usize % RING_BYTES;
        unsafe { self.base.add(size_of::<Shared>() + index).cast() }
    }

    pub(super) fn frame(&self, cursor: u64, len: usize) -> (*mut u8, u64) {
        let start = cursor as usize % RING_BYTES + HEADER;
        let padding = if start + len > RING_BYTES {
            RING_BYTES - start
        } else {
            0
        };
        let offset = (start + padding) % RING_BYTES;
        let next = cursor + (HEADER + padding + len.next_multiple_of(HEADER)) as u64;
        (unsafe { self.base.add(size_of::<Shared>() + offset) }, next)
    }

    // Only the sidecar consumes frames, after acquiring write_seq. Do not
    // release any bytes to the producer until the entire batch is written.
    pub(super) fn decode(&self, cursor: &mut u64, sequence: u64) -> Result<Event, Error> {
        let len = unsafe { ptr::read(self.header(*cursor)) } as usize;
        if len == 0 || len > PAYLOAD_BYTES {
            return Err(Error::new("write", "invalid shared log frame length"));
        }
        let (data, next) = self.frame(*cursor, len);
        let bytes = unsafe { std::slice::from_raw_parts(data, len) };
        let mut event: Event = serde_json::from_slice(bytes)
            .map_err(|error| Error::new("write", format!("invalid event payload: {error}")))?;
        event.local = sequence;
        *cursor = next;
        Ok(event)
    }
}
#[cfg(windows)]
impl Drop for Mapping {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.base.cast::<c_void>(),
                });
            }
        }
    }
}
#[cfg(unix)]
impl Drop for Mapping {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe {
                libc::munmap(self.base.cast(), mapping_size());
            }
        }
    }
}

pub(super) fn mapping_size() -> usize {
    size_of::<Shared>() + RING_BYTES
}

#[cfg(windows)]
pub(super) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
#[cfg(windows)]
pub(super) fn unique_name(label: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let counter = NEXT.fetch_add(1, Ordering::Relaxed);
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(r"Local\pyv8c-log-{}-{tick}-{counter}-{label}", unsafe {
        windows_sys::Win32::System::Threading::GetCurrentProcessId()
    })
}
#[cfg(windows)]
pub(super) fn make_event(name: &str) -> io::Result<Handle> {
    let name = wide(name);
    unsafe {
        SetLastError(0);
    }
    Handle::created(unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) })
}
#[cfg(windows)]
pub(super) fn map_create(name: &str, host_pid: u32) -> io::Result<Mapping> {
    let name = wide(name);
    let bytes = mapping_size();
    unsafe {
        SetLastError(0);
    }
    let raw = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            ptr::null(),
            PAGE_READWRITE,
            (bytes as u64 >> 32) as u32,
            bytes as u32,
            name.as_ptr(),
        )
    };
    let map_handle = Handle::created(raw)?;
    let view = unsafe { MapViewOfFile(map_handle.0, FILE_MAP_ALL_ACCESS, 0, 0, bytes) };
    if view.Value.is_null() {
        return Err(io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        ));
    }
    let base = view.Value.cast::<u8>();
    unsafe {
        ptr::write(base.cast::<Shared>(), Shared::new(host_pid));
    }
    Ok(Mapping {
        _handle: map_handle,
        base,
    })
}
#[cfg(windows)]
pub(super) fn map_open(name: &str) -> io::Result<Mapping> {
    let name = wide(name);
    let map_handle =
        Handle::new(unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) })?;
    let bytes = mapping_size();
    let view = unsafe { MapViewOfFile(map_handle.0, FILE_MAP_ALL_ACCESS, 0, 0, bytes) };
    if view.Value.is_null() {
        return Err(io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        ));
    }
    let mapping = Mapping {
        _handle: map_handle,
        base: view.Value.cast::<u8>(),
    };
    let shared = mapping.shared();
    if shared.magic != MAGIC || shared.version != VERSION || shared.capacity as usize != RING_BYTES
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "log writer protocol mismatch",
        ));
    }
    Ok(mapping)
}
#[cfg(windows)]
pub(super) fn open_event(name: &str) -> io::Result<Handle> {
    let name = wide(name);
    Handle::new(unsafe {
        OpenEventW(
            EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
            0,
            name.as_ptr(),
        )
    })
}
#[cfg(windows)]
pub(super) fn signal(handle: HANDLE) -> io::Result<()> {
    if unsafe { SetEvent(handle) } == 0 {
        Err(io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        ))
    } else {
        Ok(())
    }
}
#[cfg(windows)]
pub(super) fn wait(handle: HANDLE, millis: u32) -> io::Result<bool> {
    match unsafe { WaitForSingleObject(handle, millis) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        WAIT_FAILED => Err(io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        )),
        _ => Err(io::Error::other("unexpected writer wait result")),
    }
}

#[cfg(unix)]
pub(super) use unix::*;
#[cfg(unix)]
mod unix {
    use super::*;
    use std::ffi::CString;
    use std::os::fd::RawFd;

    pub struct Fd(pub RawFd);
    impl Drop for Fd {
        fn drop(&mut self) {
            if self.0 >= 0 {
                unsafe { libc::close(self.0) };
            }
        }
    }

    pub fn unique_name(_label: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let counter = NEXT.fetch_add(1, Ordering::Relaxed) as u32;
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u32;
        let mixed = tick ^ counter.wrapping_mul(2_654_435_761);
        // Stay well within macOS PSHMNAMLEN (31 bytes including leading '/').
        format!("/pvc-{:x}-{:x}", std::process::id(), mixed)
    }

    pub fn shm_unlink_quiet(name: &str) {
        if let Ok(c_name) = CString::new(name) {
            unsafe {
                libc::shm_unlink(c_name.as_ptr());
            }
        }
    }

    pub fn map_create(name: &str, host_pid: u32) -> io::Result<Mapping> {
        let c_name = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid shm name"))?;
        let raw = unsafe {
            libc::shm_open(
                c_name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600 as libc::c_uint,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = Fd(raw);
        let bytes = mapping_size();
        if unsafe { libc::ftruncate(fd.0, bytes as libc::off_t) } != 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::shm_unlink(c_name.as_ptr()) };
            return Err(err);
        }
        let view = unsafe {
            libc::mmap(
                ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.0,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            let err = io::Error::last_os_error();
            unsafe { libc::shm_unlink(c_name.as_ptr()) };
            return Err(err);
        }
        let base = view.cast::<u8>();
        unsafe {
            ptr::write(base.cast::<Shared>(), Shared::new(host_pid));
        }
        Ok(Mapping { base })
    }

    pub fn map_open(name: &str) -> io::Result<Mapping> {
        let c_name = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid shm name"))?;
        let raw = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_RDWR, 0 as libc::c_uint) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = Fd(raw);
        // Unlink immediately so the shm name cannot leak even on SIGKILL.
        unsafe { libc::shm_unlink(c_name.as_ptr()) };
        let bytes = mapping_size();
        let view = unsafe {
            libc::mmap(
                ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.0,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mapping = Mapping {
            base: view.cast::<u8>(),
        };
        let shared = mapping.shared();
        if shared.magic != MAGIC
            || shared.version != VERSION
            || shared.capacity as usize != RING_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "log writer protocol mismatch",
            ));
        }
        Ok(mapping)
    }

    pub fn set_cloexec(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn clear_cloexec(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn set_nonblock(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn make_pipe() -> io::Result<(Fd, Fd)> {
        let mut fds = [0 as RawFd; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let read = Fd(fds[0]);
        let write = Fd(fds[1]);
        set_cloexec(read.0)?;
        set_cloexec(write.0)?;
        set_nonblock(read.0)?;
        set_nonblock(write.0)?;
        Ok((read, write))
    }

    pub fn signal_fd(fd: RawFd, ignore_epipe: bool) -> io::Result<()> {
        let byte = 1u8;
        loop {
            let written = unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
            if written >= 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => return Ok(()),
                _ if ignore_epipe && error.raw_os_error() == Some(libc::EPIPE) => return Ok(()),
                _ => return Err(error),
            }
        }
    }

    /// Drain all buffered wakeup bytes. Returns Ok(true) on EOF (peer closed).
    pub fn drain_fd(fd: RawFd) -> io::Result<bool> {
        let mut buf = [0u8; 64];
        loop {
            let read = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if read > 0 {
                continue;
            }
            if read == 0 {
                return Ok(true);
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => return Ok(false),
                _ => return Err(error),
            }
        }
    }

    pub fn poll_fds(fds: &[RawFd], timeout_ms: i32) -> io::Result<Option<usize>> {
        let mut pfds: Vec<libc::pollfd> = fds
            .iter()
            .map(|&fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        let ready =
            unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) {
                return Ok(None);
            }
            return Err(error);
        }
        if ready == 0 {
            return Ok(None);
        }
        Ok(pfds.iter().position(|pfd| pfd.revents != 0))
    }
}
