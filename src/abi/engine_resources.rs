//! Engine-private resource handoff. No Rust allocation layout crosses a DLL.
//! Views expire when the synchronous call returns; only Buffer transfers ownership.
// Each DLL uses the producing or consuming half of this shared wire contract.
#![allow(dead_code)]
use std::{ffi::c_void, ptr, slice};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    pub data: *const u8,
    pub len: usize,
}
impl Default for Bytes {
    fn default() -> Self {
        Self::new(&[])
    }
}
impl Bytes {
    pub fn new(value: &[u8]) -> Self {
        Self {
            data: value.as_ptr(),
            len: value.len(),
        }
    }
    /// The caller owns a valid immutable span through the current ABI call.
    pub unsafe fn read<'a>(self) -> Option<&'a [u8]> {
        if self.len > isize::MAX as usize || (self.len != 0 && self.data.is_null()) {
            return None;
        }
        Some(if self.len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(self.data, self.len) }
        })
    }
    pub unsafe fn text<'a>(self) -> Option<&'a str> {
        std::str::from_utf8(unsafe { self.read()? }).ok()
    }
}

#[repr(C)]
pub struct Header {
    pub name: Bytes,
    pub value: Bytes,
}

pub const CANCEL: u32 = 0;
pub const FETCH: u32 = 1;
pub const SCRIPT: u32 = 2;
pub const STYLE: u32 = 3;
pub const FRAME: u32 = 4;
pub const SRCDOC: u32 = 5;
pub const WORKER: u32 = 6;
pub const NAVIGATE: u32 = 7;
pub const URL_SYNC: u32 = 8;
pub const WS_CONNECT: u32 = 9;
pub const WS_SEND: u32 = 10;
pub const WS_CLOSE: u32 = 11;
pub const SSE_CONNECT: u32 = 12;
pub const INLINE: u32 = 1;
pub const WORKER_MODULE: u32 = 2;
pub const SSE_WITH_CREDENTIALS_FLAG: u32 = 1;
pub const WS_BINARY_FLAG: u32 = 1;
pub const WS_HAS_CODE_FLAG: u32 = 2;
pub const NAV_PUSH: u32 = 0;
pub const NAV_REPLACE: u32 = 1;
pub const NAV_RELOAD: u32 = 2;
pub const NAV_TRAVERSE: u32 = 3;

#[repr(C)]
#[derive(Default)]
pub struct Command {
    pub ticket: u64,
    pub kind: u32,
    pub flags: u32,
    pub url: Bytes,
    pub method: Bytes,
    pub origin: Bytes,
    pub referrer: Bytes,
    pub credentials: Bytes,
    pub mode: Bytes,
    pub redirect: Bytes,
    pub source: Bytes,
    pub headers: *const Header,
    pub headers_len: usize,
    pub timeout_ms: u64,
    pub worker_id: u64,
    pub body: Bytes,
}

// Buffer is immutable and detached from any Realm. Release may run on any thread
// and must call only its allocating DLL, with no JS, Python or session access.
#[repr(C)]
pub struct Buffer {
    pub bytes: Bytes,
    pub owner: *mut c_void,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}
unsafe impl Send for Buffer {}
unsafe impl Sync for Buffer {}
impl Default for Buffer {
    fn default() -> Self {
        Self {
            bytes: Bytes::default(),
            owner: ptr::null_mut(),
            release: None,
        }
    }
}
impl Buffer {
    pub fn new(value: Vec<u8>) -> Self {
        if value.is_empty() {
            return Self::default();
        }
        unsafe extern "C" fn free(owner: *mut c_void) {
            drop(unsafe { Box::from_raw(owner.cast::<Vec<u8>>()) });
        }
        let value = Box::new(value);
        Self {
            bytes: Bytes::new(&value),
            owner: Box::into_raw(value).cast(),
            release: Some(free),
        }
    }
    pub fn valid(&self) -> bool {
        self.bytes.len <= isize::MAX as usize
            && if self.bytes.len == 0 {
                self.owner.is_null() && self.release.is_none()
            } else {
                !self.bytes.data.is_null() && !self.owner.is_null() && self.release.is_some()
            }
    }
}
impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        // Only constructed locally or accepted after valid() at the trusted ABI.
        unsafe { self.bytes.read().expect("invalid owned resource buffer") }
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            unsafe { release(self.owner) };
        }
    }
}

pub const SUCCESS: u32 = 0;
pub const NETWORK_ERROR: u32 = 1;
pub const TIMEOUT: u32 = 2;
pub const WS_OPEN: u32 = 3;
pub const WS_TEXT: u32 = 4;
pub const WS_BINARY: u32 = 5;
pub const WS_SENT: u32 = 6;
pub const WS_ERROR: u32 = 7;
pub const WS_CLOSED: u32 = 8;
pub const SSE_OPEN: u32 = 9;
pub const SSE_MESSAGE: u32 = 10;
pub const SSE_ERROR: u32 = 11;
pub const SSE_CLOSED: u32 = 12;

#[repr(C)]
#[derive(Default)]
pub struct Response {
    pub kind: u32,
    pub status: u32,
    pub redirected: u32,
    pub reserved: u32,
    pub url: Bytes,
    pub status_text: Bytes,
    pub response_type: Bytes,
    pub headers: *const Header,
    pub headers_len: usize,
    pub body: Buffer,
}

const _: () = assert!(
    size_of::<Bytes>() == 16
        && size_of::<Header>() == 32
        && size_of::<Command>() == 192
        && size_of::<Buffer>() == 32
        && size_of::<Response>() == 112
        && align_of::<Command>() == 8
        && align_of::<Buffer>() == 8
        && std::mem::offset_of!(Command, body) == 176
        && std::mem::offset_of!(Buffer, owner) == 16
        && std::mem::offset_of!(Buffer, release) == 24
        && std::mem::offset_of!(Response, body) == 80
);
