#[repr(C)]
pub(crate) struct Args {
    pub(crate) receiver: u64,
    pub(crate) argument: u64,
    pub(crate) callback: u64,
    pub(crate) text: *const u16,
    pub(crate) length: usize,
    pub(crate) bits: u32,
    pub(crate) present: u32,
    pub(crate) values: *const u64,
    pub(crate) count: usize,
}
#[repr(u32)]
#[derive(Clone, Copy, Default)]
pub(crate) enum Kind {
    #[default]
    Undefined,
    Boolean,
    Integer,
    Text,
    Bind,
    Retain,
    Release,
    Associate,
    Invoke,
    Reference,
    Sequence,
    Throw,
    Enqueue,
    Schedule,
    Cancel,
    Detail,
    DetailSlot,
    Observer,
    Watch,
    Disconnect,
    Take,
    Handler,
    SetHandler,
    Commands,
    ThrowValue,
    Number,
    StoreDetail,
    RegistryGet,
    RegistryGetName,
    RegistryWhenDefined,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Output {
    pub(crate) kind: Kind,
    pub(crate) release: bool,
    pub(crate) checkpoint: bool,
    pub(crate) handler: u8,
    pub(crate) refresh: bool,
    pub(crate) value: u64,
    pub(crate) data: *const std::ffi::c_void,
    pub(crate) length: usize,
    pub(crate) related: u64,
}
const _: () = assert!(size_of::<Args>() == 64 && size_of::<Output>() == 40);

impl Output {
    pub(crate) fn new(kind: Kind, value: u64) -> Self {
        Self {
            kind,
            value,
            ..Default::default()
        }
    }
    pub(crate) fn set_length(&mut self, length: usize) {
        self.length = length;
    }
    pub(crate) fn set_related(&mut self, related: u64) {
        self.related = related;
    }
    pub(crate) fn set_handler(&mut self, handler: u8) {
        self.handler = handler;
    }
    pub(crate) fn boolean(value: bool) -> Self {
        Self::new(Kind::Boolean, value.into())
    }
    pub(crate) fn slice<T>(kind: Kind, values: &[T]) -> Self {
        Self {
            kind,
            data: values.as_ptr().cast(),
            length: values.len(),
            ..Default::default()
        }
    }
}

use crate::api::events::{begin, resume};
use crate::reply;
use crate::runtime::session::Session;
use std::slice;
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_effect(
    session: *mut Session,
    slot: u32,
    args: *const Args,
    out: *mut Output,
) -> bool {
    reply(out, || {
        let args = unsafe { args.as_ref() }?;
        let text = if args.length == 0 {
            &[]
        } else if args.text.is_null() || args.length > i32::MAX as usize {
            return None;
        } else {
            unsafe { slice::from_raw_parts(args.text, args.length) }
        };
        let values = if args.count == 0 {
            &[][..]
        } else if args.values.is_null() {
            return None;
        } else {
            unsafe { slice::from_raw_parts(args.values, args.count) }
        };
        begin(unsafe { session.as_mut() }?, slot, args, text, values)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_resume(
    session: *mut Session,
    receiver: u64,
    argument: u64,
    cancel: bool,
    out: *mut Output,
) -> bool {
    reply(out, || {
        resume(unsafe { session.as_mut() }?, receiver, argument, cancel)
    })
}
