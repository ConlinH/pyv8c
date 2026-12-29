//! Owner-local resource commands; the ABI borrows typed views, never JSON.
use crate::resource_abi as abi;
use pyv8c_web::primitives::binary::Blob;

#[derive(Default)]
pub(crate) struct Command {
    pub ticket: u64,
    pub kind: u32,
    pub flags: u32,
    pub url: String,
    pub method: String,
    pub origin: String,
    pub referrer: String,
    pub credentials: String,
    pub mode: String,
    pub redirect: String,
    pub source: String,
    pub headers: Vec<(String, String)>,
    pub timeout_ms: u64,
    pub worker_id: u64,
    pub body: Option<Blob>,
}
impl Command {
    pub fn cancel(ticket: u64) -> Self {
        Self {
            ticket,
            ..Self::default()
        }
    }
    pub fn document(ticket: u64, kind: u32, url: String, referrer: String) -> Self {
        Self {
            ticket,
            kind,
            url,
            referrer,
            ..Self::default()
        }
    }
    pub fn navigate(
        ticket: u64,
        flags: u32,
        url: String,
        referrer: String,
        target_entry_id: u64,
    ) -> Self {
        Self {
            ticket,
            kind: abi::NAVIGATE,
            flags,
            url,
            referrer,
            source: if target_entry_id != 0 {
                target_entry_id.to_string()
            } else {
                String::new()
            },
            ..Self::default()
        }
    }
    pub fn url_sync(ticket: u64, url: String) -> Self {
        Self {
            ticket,
            kind: abi::URL_SYNC,
            url,
            ..Self::default()
        }
    }
    // The sink only detaches a snapshot; it cannot start I/O or call JS while
    // this command and its session are borrowed. Body copying is at most once.
    pub unsafe fn emit(
        &self,
        emit: unsafe extern "C" fn(*mut std::ffi::c_void, *const abi::Command),
        data: *mut std::ffi::c_void,
    ) {
        let text = |s: &str| abi::Bytes::new(s.as_bytes());
        let headers: Vec<_> = self
            .headers
            .iter()
            .map(|(name, value)| abi::Header {
                name: text(name),
                value: text(value),
            })
            .collect();
        let view = abi::Command {
            ticket: self.ticket,
            kind: self.kind,
            flags: self.flags,
            url: text(&self.url),
            method: text(&self.method),
            origin: text(&self.origin),
            referrer: text(&self.referrer),
            credentials: text(&self.credentials),
            mode: text(&self.mode),
            redirect: text(&self.redirect),
            source: text(&self.source),
            headers: headers.as_ptr(),
            headers_len: headers.len(),
            timeout_ms: self.timeout_ms,
            worker_id: self.worker_id,
            body: abi::Bytes::new(self.body.as_ref().map(Blob::bytes).unwrap_or_default()),
        };
        unsafe { emit(data, &view) };
    }
}
