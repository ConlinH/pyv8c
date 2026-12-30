//! Explicit extensions own their callback closures until the owner destroys the
//! session. The ABI borrows the callback and does not free foreign allocations.
use crate::engine::Sink;
use std::{
    cell::Cell,
    ffi::{CString, NulError, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

type Access = unsafe extern "C" fn(*mut c_void, *const u8, usize, Sink, *mut c_void) -> i32;
type Callback = unsafe extern "C" fn(
    *mut c_void,
    *const u8,
    usize,
    Sink,
    *mut c_void,
    Option<Access>,
    *mut c_void,
) -> i32;
#[repr(C)]
pub(crate) struct Entry {
    interface: *const c_char,
    member: *const c_char,
    kind: *const c_char,
    fixed: *const c_char,
    callback: Option<Callback>,
    data: *mut c_void,
    script: *const c_char,
}
const _: () = assert!(size_of::<Entry>() == 56 && std::mem::offset_of!(Entry, script) == 48);

type SdkCallback = Box<dyn Fn(&str) -> Result<String, String> + Send>;
pub(crate) type ClassCallback = Box<dyn Fn(u64, &str) -> Result<String, String> + Send>;
enum Target {
    Class(ClassCallback),
    Script(CString),
    Environment,
    Fixed(CString),
    Sdk(SdkCallback),
}

pub struct Override {
    interface: CString,
    member: CString,
    kind: CString,
    target: Target,
}
impl Override {
    fn new(
        interface: String,
        member: String,
        kind: String,
        target: Target,
    ) -> Result<Self, NulError> {
        Ok(Self {
            interface: CString::new(interface)?,
            member: CString::new(member)?,
            kind: CString::new(kind)?,
            target,
        })
    }
    /// Trace provenance only. The effective environment owns the value.
    pub fn environment(interface: String, member: String, kind: String) -> Result<Self, NulError> {
        Self::new(interface, member, kind, Target::Environment)
    }
    pub fn fixed(
        interface: String,
        member: String,
        kind: String,
        json: String,
    ) -> Result<Self, NulError> {
        Self::new(interface, member, kind, Target::Fixed(CString::new(json)?))
    }
    pub fn sdk(
        interface: String,
        member: String,
        kind: String,
        f: impl Fn(&str) -> Result<String, String> + Send + 'static,
    ) -> Result<Self, NulError> {
        Self::new(interface, member, kind, Target::Sdk(Box::new(f)))
    }
    pub fn script(
        interface: String,
        member: String,
        kind: String,
        source: String,
    ) -> Result<Self, NulError> {
        Self::new(
            interface,
            member,
            kind,
            Target::Script(CString::new(source)?),
        )
    }
    pub fn class_member(
        interface: String,
        member: String,
        kind: String,
        f: impl Fn(u64, &str) -> Result<String, String> + Send + 'static,
    ) -> Result<Self, NulError> {
        Self::new(interface, member, kind, Target::Class(Box::new(f)))
    }
    pub(crate) fn recycler(&self) -> Option<&ClassCallback> {
        if let Target::Class(f) = &self.target {
            Some(f)
        } else {
            None
        }
    }
    pub(crate) fn entry(&self) -> Entry {
        let mut entry = Entry {
            interface: self.interface.as_ptr(),
            member: self.member.as_ptr(),
            kind: self.kind.as_ptr(),
            fixed: ptr::null(),
            callback: None,
            data: ptr::null_mut(),
            script: ptr::null(),
        };
        match &self.target {
            Target::Environment => {}
            Target::Script(source) => entry.script = source.as_ptr(),
            Target::Fixed(json) => entry.fixed = json.as_ptr(),
            Target::Class(_) | Target::Sdk(_) => {
                entry.callback = Some(dispatch);
                entry.data = ptr::from_ref(&self.target).cast_mut().cast();
            }
        }
        entry
    }
}

thread_local! { static INVOKING:Cell<bool> = const { Cell::new(false) }; }
pub fn in_callback() -> bool {
    INVOKING.get()
}

// Host callbacks and completion notifications may run on an owner or the
// platform timer thread. Neither may synchronously wait for its own work.
pub(crate) fn callback<R>(run: impl FnOnce() -> R) -> std::thread::Result<R> {
    let parent = INVOKING.replace(true);
    let result = catch_unwind(AssertUnwindSafe(run));
    INVOKING.set(parent);
    result
}

fn respond(
    result: std::thread::Result<Result<String, String>>,
    sink: Sink,
    out: *mut c_void,
) -> i32 {
    let (status, result) = match result {
        Ok(Ok(reply)) => (0, reply),
        Ok(Err(message)) => (1, message),
        Err(_) => (255, "Extension panicked".to_owned()),
    };
    unsafe { sink(out, result.as_ptr(), result.len()) };
    status
}

// Only the top frame may issue a synchronous V8 operation. Suspend that
// capability across JS execution; nested callbacks receive a fresh ticket.
#[derive(Clone, Copy)]
struct Frame {
    ticket: u64,
    access: Access,
    data: *mut c_void,
}
thread_local! {
    static FRAME:Cell<Option<Frame>> = const { Cell::new(None) };
    static ACCESSING:Cell<bool> = const { Cell::new(false) };
}
struct Restore(Option<Frame>, bool);
impl Restore {
    fn enter(frame: Option<Frame>, accessing: bool) -> Self {
        Self(FRAME.replace(frame), ACCESSING.replace(accessing))
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        FRAME.set(self.0);
        ACCESSING.set(self.1);
    }
}

unsafe extern "C" fn dispatch(
    data: *mut c_void,
    bytes: *const u8,
    len: usize,
    sink: Sink,
    out: *mut c_void,
    access: Option<Access>,
    frame: *mut c_void,
) -> i32 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if data.is_null()
        || bytes.is_null()
        || len > isize::MAX as usize
        || (in_callback() && !ACCESSING.get())
    {
        return 1;
    }
    let result = callback(|| {
        // Engine borrows the stable target from the owner for this synchronous call.
        let target = unsafe { &*data.cast::<Target>() };
        let args = unsafe { std::slice::from_raw_parts(bytes, len) };
        let args = std::str::from_utf8(args).map_err(|e| e.to_string())?;
        match (target, access) {
            (Target::Sdk(run), None) if frame.is_null() => run(args),
            (Target::Class(run), Some(access)) if !frame.is_null() => {
                let ticket = NEXT
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |x| x.checked_add(1))
                    .map_err(|_| "Override tickets exhausted")?;
                let _restore = Restore::enter(
                    Some(Frame {
                        ticket,
                        access,
                        data: frame,
                    }),
                    false,
                );
                run(ticket, args)
            }
            _ => Err("Invalid override invocation".into()),
        }
    });
    respond(result, sink, out)
}

pub fn scope_access(ticket: u64, request: &str) -> Result<String, &'static str> {
    let frame = FRAME
        .get()
        .filter(|f| f.ticket == ticket)
        .ok_or("Expired or foreign override reference")?;
    let _restore = Restore::enter(None, true);
    let mut reply: Result<String, std::str::Utf8Error> = Ok(String::new());
    // SAFETY: the synchronous callback owns this stack frame until Restore
    // revokes it. No lock, Rust session borrow or Python GIL spans the call.
    let status = unsafe {
        (frame.access)(
            frame.data,
            request.as_ptr(),
            request.len(),
            crate::engine::collect,
            ptr::from_mut(&mut reply).cast(),
        )
    };
    if status != 0 {
        return Err("Invalid or inactive Web API access");
    }
    reply.map_err(|_| "Invalid override response")
}
