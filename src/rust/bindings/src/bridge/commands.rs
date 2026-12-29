//! Ordered wrapper and callback effects. The engine consumes each batch before reentry.
#[repr(u32)]
#[derive(Clone, Copy)]
pub(crate) enum Op {
    Create,
    Link,
    Unlink,
    StoreArgument,
    StoreObject,
    CopyValue,
    Release,
    Reject,
    Dispatch,
    Hold,
    Subscribe,
    Unsubscribe,
    DispatchEvent,
    Continue,
    StoreSerialized,
}
#[repr(C)]
pub(crate) struct Command {
    pub(crate) op: Op,
    pub(crate) destination: u32,
    pub(crate) object: u64,
    pub(crate) value: u64,
    pub(crate) name: *const std::ffi::c_char,
}
const _: () = assert!(size_of::<Command>() == 32);
pub(crate) fn create_cmd(brand: u32, object: u64) -> Command {
    Command {
        op: Op::Create,
        destination: brand,
        object,
        value: 0,
        name: std::ptr::null(),
    }
}
pub(crate) fn store_object_cmd(brand: u32, object: u64, value: u64) -> Command {
    Command {
        op: Op::StoreObject,
        destination: brand,
        object,
        value,
        name: std::ptr::null(),
    }
}
pub(crate) fn dispatch_event_cmd(target: u64, event: u64) -> Command {
    Command {
        op: Op::DispatchEvent,
        destination: 0,
        object: target,
        value: event,
        name: std::ptr::null(),
    }
}
pub(crate) fn dispatch_name_cmd(target: u64, name: *const std::ffi::c_char) -> Command {
    Command {
        op: Op::Dispatch,
        destination: 0,
        object: target,
        value: 0,
        name,
    }
}
pub(crate) fn continue_cmd(token: u64) -> Command {
    Command {
        op: Op::Continue,
        destination: 0,
        object: 0,
        value: token,
        name: std::ptr::null(),
    }
}
pub(crate) fn store_serialized_cmd(
    object: u64,
    cache_holder: u64,
    cache_key: *const std::ffi::c_char,
) -> Command {
    Command {
        op: Op::StoreSerialized,
        destination: 0,
        object,
        value: cache_holder,
        name: cache_key,
    }
}
impl Command {
    pub(crate) fn new(op: Op, object: u64, value: u64) -> Self {
        Self {
            op,
            destination: 0,
            object,
            value,
            name: std::ptr::null(),
        }
    }
}
