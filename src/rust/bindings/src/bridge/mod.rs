pub(crate) mod arguments;
pub(crate) mod commands;
pub(crate) mod dispatch;
pub(crate) mod effects;
pub(crate) mod indexed;
pub(crate) mod resources;
pub(crate) mod result;
pub(crate) mod script_ops;
pub(crate) mod service;
pub(crate) mod values;
use crate::diagnostics;

pub(crate) fn reply<T>(out: *mut T, action: impl FnOnce() -> Option<T>) -> bool {
    if out.is_null() {
        return false;
    }
    let Some(value) = diagnostics::Reporter::default().optional("reply", action) else {
        return false;
    };
    unsafe { out.write(value) };
    true
}
