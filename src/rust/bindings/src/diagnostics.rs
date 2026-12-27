//! Internal failures stay inside the ABI. Normal JS validation remains a result.
use crate::runtime::session::Session;
use std::{
    ffi::{c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
};

pub(crate) enum Failure {
    Input(&'static str),
    Stale(&'static str),
    Contract(&'static str),
}
impl Failure {
    fn parts(&self) -> (&'static str, &'static str) {
        match self {
            Self::Input(message) => ("invalid_input", message),
            Self::Stale(message) => ("stale_identity", message),
            Self::Contract(message) => ("contract", message),
        }
    }
}
type Sink = unsafe extern "C" fn(*mut c_void, u8, *const c_char, usize) -> bool;
#[derive(Default, Clone, Copy)]
pub(crate) struct Reporter {
    sink: Option<Sink>,
    data: *mut c_void,
    session: u64,
    enabled: u8,
}
impl Reporter {
    pub(crate) fn for_session(session: &Session) -> Self {
        Self {
            sink: session.log,
            data: session.log_data,
            session: session.diagnostic_id,
            enabled: session.log_levels,
        }
    }
    fn report(self, operation: &str, category: &str, message: &str) {
        let text = format!("bindings.{operation} [{category}]: {message}");
        if let Some(sink) = self.sink
            && unsafe { sink(self.data, 4, text.as_ptr().cast(), text.len()) }
        {
            return;
        }
        use std::io::Write;
        let _ = writeln!(std::io::stderr().lock(), "[pyv8c] {text}");
    }
    pub(crate) fn optional<T>(
        self,
        operation: &str,
        action: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        self.run(operation, || Ok(action())).flatten()
    }
    pub(crate) fn run<T>(
        self,
        operation: &str,
        action: impl FnOnce() -> Result<T, Failure>,
    ) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(action)) {
            Ok(Ok(value)) => Some(value),
            Ok(Err(error)) => {
                let (category, message) = error.parts();
                self.report(operation, category, message);
                None
            }
            Err(_) => {
                self.report(
                    operation,
                    "panic",
                    "Rust operation unwound inside the ABI boundary",
                );
                None
            }
        }
    }
}
// 5/6: structured automatic TRACE/DEBUG, 7/8: enabled query. No V8 state crosses.
impl Reporter {
    pub(crate) fn enabled(self, level: u8) -> bool {
        self.enabled & (1 << level) != 0
    }
    pub(crate) fn event(self, level: u8, name: &str, fields: serde_json::Value) {
        let Some(sink) = self.sink else { return };
        let mut fields = fields;
        if let Some(fields) = fields.as_object_mut() {
            fields.insert("session".into(), self.session.into());
        }
        let row = serde_json::json!({"name": name, "fields": fields});
        if let Ok(bytes) = serde_json::to_vec(&row) {
            unsafe { sink(self.data, 5 + level, bytes.as_ptr().cast(), bytes.len()) };
        }
    }
}
macro_rules! runtime_log {
    ($reporter:expr, $level:expr, $name:expr, $fields:tt) => {{
        let reporter = $reporter;
        if reporter.enabled($level) {
            reporter.event($level, $name, serde_json::json!($fields));
        }
    }};
}
pub(crate) use runtime_log;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failures_are_classified_without_unwinding_the_boundary() {
        unsafe extern "C" fn capture(
            data: *mut c_void,
            _: u8,
            text: *const c_char,
            len: usize,
        ) -> bool {
            let records = unsafe { &mut *data.cast::<Vec<String>>() };
            records.push(
                String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(text.cast(), len) })
                    .into_owned(),
            );
            true
        }
        let mut records = Vec::<String>::new();
        let reporter = Reporter {
            sink: Some(capture),
            data: (&raw mut records).cast(),
            session: 0,
            enabled: 0,
        };
        assert_eq!(reporter.run("success", || Ok(7)), Some(7));
        for error in [
            Failure::Input("slot"),
            Failure::Stale("realm"),
            Failure::Contract("result"),
        ] {
            assert!(reporter.run::<()>("call", || Err(error)).is_none());
        }
        assert!(
            reporter
                .run::<()>("call", || panic!("test boundary"))
                .is_none()
        );
        assert_eq!(records.len(), 4);
        for (record, category) in
            records
                .iter()
                .zip(["invalid_input", "stale_identity", "contract", "panic"])
        {
            assert!(record.contains(category));
        }
    }
}
