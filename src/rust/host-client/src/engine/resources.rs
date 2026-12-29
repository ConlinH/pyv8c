//! Typed resource handoff and owned-buffer transfer; no V8 or JS entry.
use super::{Session, abi, c_void, nr_engine_resource_complete, nr_engine_resources};
pub(crate) struct Resource {
    pub ticket: u64,
    pub kind: u32,
    pub flags: u32,
    pub inline: bool,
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
    pub body: Vec<u8>,
}
pub(crate) struct ResourceReply {
    pub kind: u32,
    pub status: u16,
    pub url: String,
    pub status_text: String,
    pub response_type: &'static str,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
    pub redirected: bool,
}
impl ResourceReply {
    pub fn status(ok: bool, expired: bool) -> Self {
        Self {
            kind: if expired {
                abi::TIMEOUT
            } else if ok {
                abi::SUCCESS
            } else {
                abi::NETWORK_ERROR
            },
            status: 0,
            url: String::new(),
            status_text: String::new(),
            response_type: "",
            headers: Vec::new(),
            body: Vec::new(),
            redirected: false,
        }
    }
}

impl Session {
    // Commands are borrowed only during emit. Never start I/O or call back
    // into the engine with its pending command buffer still borrowed.
    pub fn resources(&self) -> Option<Vec<Resource>> {
        unsafe extern "C" fn emit(data: *mut c_void, command: *const abi::Command) {
            // No JS, network, or unwinding may occur while the producer lends a command.
            let out = unsafe { &mut *data.cast::<Option<Vec<Resource>>>() };
            if out.is_none() {
                return;
            }
            let decoded = std::panic::catch_unwind(|| {
                let c = unsafe { command.as_ref()? };
                let text = |v: abi::Bytes| unsafe { v.text().map(str::to_owned) };
                if c.headers_len > isize::MAX as usize / size_of::<abi::Header>()
                    || (c.headers_len != 0 && c.headers.is_null())
                {
                    return None;
                }
                let fields = if c.headers_len == 0 {
                    &[][..]
                } else {
                    unsafe { std::slice::from_raw_parts(c.headers, c.headers_len) }
                };
                Some(Resource {
                    ticket: c.ticket,
                    kind: c.kind,
                    flags: c.flags,
                    inline: c.flags & abi::INLINE != 0,
                    url: text(c.url)?,
                    method: text(c.method)?,
                    origin: text(c.origin)?,
                    referrer: text(c.referrer)?,
                    credentials: text(c.credentials)?,
                    mode: text(c.mode)?,
                    redirect: text(c.redirect)?,
                    source: text(c.source)?,
                    headers: fields
                        .iter()
                        .map(|h| Some((text(h.name)?, text(h.value)?)))
                        .collect::<Option<_>>()?,
                    timeout_ms: c.timeout_ms,
                    worker_id: c.worker_id,
                    body: unsafe { c.body.read()? }.to_vec(),
                })
            })
            .ok()
            .flatten();
            if let Some(command) = decoded {
                out.as_mut().unwrap().push(command);
            } else {
                *out = None;
            }
        }
        let mut batch = Some(Vec::new());
        let ok = unsafe {
            nr_engine_resources(
                self.ptr.as_ptr(),
                emit,
                std::ptr::from_mut(&mut batch).cast(),
            )
        };
        if ok { batch } else { None }
    }
    pub fn resource_complete(&self, ticket: u64, response: ResourceReply) -> bool {
        let text = |s: &str| abi::Bytes::new(s.as_bytes());
        let headers: Vec<_> = response
            .headers
            .iter()
            .map(|(name, value)| abi::Header {
                name: text(name),
                value: abi::Bytes::new(value),
            })
            .collect();
        let mut view = abi::Response {
            kind: response.kind,
            status: response.status.into(),
            redirected: response.redirected.into(),
            url: text(&response.url),
            status_text: text(&response.status_text),
            response_type: text(response.response_type),
            headers: headers.as_ptr(),
            headers_len: headers.len(),
            body: abi::Buffer::new(response.body),
            reserved: 0,
        };
        // Completion consumes body by clearing view.body, or leaves it here to
        // release on rejection/staleness. No allocator layout crosses the DLL.
        unsafe { nr_engine_resource_complete(self.ptr.as_ptr(), ticket, &mut view) }
    }
}
