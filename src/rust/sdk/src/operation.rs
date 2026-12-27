//! v16 host handles adapt the shared owner machinery: one consumable reply,
//! one optional notification. A waiter's budget never cancels the operation.
use crate::{
    CLOSED, INVALID, Page, Reply, call,
    request::{self, RequestView},
};
use pyv8c_core::Response;
use pyv8c_host_client::{Error, Operation, in_callback};
use std::{
    collections::VecDeque,
    ffi::{CStr, c_char},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const OVERFLOW: i32 = 2;
const PENDING: i32 = 12;
const ALREADY_SETTLED: i32 = 13;
const TIMED_OUT: i32 = 14;
const PROVIDER_FAILURE: i32 = 15;

fn status(error: &Error) -> i32 {
    match error {
        Error::Closed => CLOSED,
        Error::StaleDocument => 11,
        Error::Timeout => TIMED_OUT,
        Error::Failed(_) => PROVIDER_FAILURE,
    }
}

enum Task {
    Text(Operation),
    Request(Operation<Response>),
}

struct Pending {
    task: Task,
    subscribed: AtomicBool,
    consumed: AtomicBool,
}
impl Pending {
    fn take<T>(
        &self,
        op: &Operation<T>,
        timeout: Duration,
        encode: impl FnOnce(&T) -> Result<Vec<u8>, i32>,
    ) -> Result<Reply, i32> {
        if self.consumed.load(Ordering::Acquire) {
            return Err(CLOSED);
        }
        let mut result = op.result_ref(Some(timeout));
        if matches!(result, Err(Error::Timeout)) {
            if !op.is_ready() {
                return Err(PENDING);
            }
            // Completion may have won just after the caller stopped waiting.
            // Read the immutable result again instead of reporting a false timeout.
            result = op.result_ref(Some(Duration::ZERO));
        }
        let reply = match result {
            Ok(value) => Reply::new(0, op.id(), encode(value)?),
            Err(error) => Reply::new(
                status(&error),
                op.id(),
                match error {
                    Error::Failed(message) => message.into_bytes(),
                    _ => Vec::new(),
                },
            ),
        };
        if self.consumed.swap(true, Ordering::AcqRel) {
            return Err(CLOSED);
        }
        Ok(reply)
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if self.consumed.load(Ordering::Acquire) {
            return;
        }
        match &self.task {
            Task::Text(op) => op.cancel(),
            Task::Request(op) => op.cancel(),
        }
    }
}

type Out<'a> = Option<&'a mut *mut Pending>;
fn submit(
    page: Option<&Page>,
    id: u64,
    out: Out<'_>,
    start: impl FnOnce(&Page) -> Result<Task, i32>,
) -> i32 {
    call(|| {
        let out = out.ok_or(INVALID)?;
        *out = std::ptr::null_mut();
        let page = page.ok_or(INVALID)?;
        if page.id != id {
            return Err(CLOSED);
        }
        if in_callback() {
            return Err(INVALID);
        }
        *out = Box::into_raw(Box::new(Pending {
            task: start(page)?,
            subscribed: AtomicBool::new(false),
            consumed: AtomicBool::new(false),
        }));
        Ok(())
    })
}

unsafe fn text(data: *const c_char) -> Result<String, i32> {
    if data.is_null() {
        return Err(INVALID);
    }
    unsafe { CStr::from_ptr(data) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| INVALID)
}
fn deadline(ns: u64) -> Result<Instant, i32> {
    // v16 uses zero for no submission deadline. The network API takes an
    // absolute Instant, so use the furthest representable ABI duration there.
    let nanos = if ns == 0 { u64::MAX } else { ns };
    Instant::now()
        .checked_add(Duration::from_nanos(nanos))
        .ok_or(OVERFLOW)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_evaluate(
    page: Option<&Page>,
    id: u64,
    source: *const c_char,
    ns: u64,
    out: Out<'_>,
) -> i32 {
    submit(page, id, out, |p| {
        let end = (ns != 0).then(|| deadline(ns)).transpose()?;
        p.owner
            .submit(unsafe { text(source) }?, end, None)
            .map(Task::Text)
            .map_err(|e| status(&e))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_navigation_submit(
    page: Option<&Page>,
    id: u64,
    url: *const c_char,
    ns: u64,
    out: Out<'_>,
) -> i32 {
    submit(page, id, out, |p| {
        let end = deadline(ns)?;
        p.owner
            .submit_navigation(
                unsafe { text(url) }?,
                end,
                pyv8c_host_client::LoadState::Load,
            )
            .map(Task::Text)
            .map_err(|e| status(&e))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_request(
    page: Option<&Page>,
    id: u64,
    input: *const RequestView,
    ns: u64,
    out: Out<'_>,
) -> i32 {
    submit(page, id, out, |p| {
        let end = deadline(ns)?;
        if !input.is_aligned() {
            return Err(INVALID);
        }
        let request = unsafe { input.as_ref().ok_or(INVALID)?.snapshot() }?;
        p.owner
            .submit_request(request, end)
            .map(Task::Request)
            .map_err(|e| status(&e))
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_operation_wait(
    operation: Option<&Pending>,
    ns: u64,
    out: Option<&mut Reply>,
) -> i32 {
    call(|| {
        if in_callback() {
            return Err(INVALID);
        }
        let operation = operation.ok_or(INVALID)?;
        let out = out.ok_or(INVALID)?;
        let wait = Duration::from_nanos(ns);
        *out = match &operation.task {
            Task::Text(op) => operation.take(op, wait, |s| Ok(s.as_bytes().to_vec())),
            Task::Request(op) => operation.take(op, wait, request::encode),
        }?;
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_operation_cancel(operation: Option<&Pending>) -> i32 {
    call(|| {
        match &operation.ok_or(INVALID)?.task {
            Task::Text(op) => op.cancel(),
            Task::Request(op) => op.cancel(),
        }
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_operation_trace_timeout(operation: Option<&Pending>) {
    use std::io::Write;
    let Some(op) = operation else { return };
    let (flag, id) = match &op.task {
        Task::Text(task) => ("PYV8C_EVALUATION_TRACE", task.id()),
        Task::Request(task) => ("PYV8C_REQUEST_TRACE", task.id()),
    };
    if std::env::var_os(flag).is_some_and(|v| v == "1") {
        let _ = writeln!(
            std::io::stderr().lock(),
            r#"{{"component":"host","event":"wait_timeout","operation":{id}}}"#
        );
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_operation_destroy(op: *mut Pending) {
    if !op.is_null() {
        unsafe { drop(Box::from_raw(op)) }
    }
}

struct Queue {
    keys: Mutex<Option<VecDeque<u64>>>,
    wake: Condvar,
}
#[unsafe(no_mangle)]
extern "C" fn nr_completion_create(out: Option<&mut *mut Arc<Queue>>) -> i32 {
    call(|| {
        *out.ok_or(INVALID)? = Box::into_raw(Box::new(Arc::new(Queue {
            keys: Mutex::new(Some(VecDeque::new())),
            wake: Condvar::new(),
        })));
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_operation_subscribe(
    operation: Option<&Pending>,
    queue: Option<&Arc<Queue>>,
    key: u64,
) -> i32 {
    call(|| {
        let op = operation.ok_or(INVALID)?;
        let queue = queue.ok_or(INVALID)?;
        if queue.keys.lock().unwrap().is_none() {
            return Err(CLOSED);
        }
        if op.subscribed.swap(true, Ordering::AcqRel) {
            return Err(ALREADY_SETTLED);
        }
        // A notification never borrows the operation handle or consumes its
        // reply. Closing the queue also invalidates callbacks already enqueued.
        let weak = Arc::downgrade(queue);
        let signal = move || {
            if let Some(q) = weak.upgrade()
                && let Some(keys) = q.keys.lock().unwrap().as_mut()
            {
                keys.push_back(key);
                q.wake.notify_one();
            }
        };
        match &op.task {
            Task::Text(op) => op.subscribe(signal),
            Task::Request(op) => op.subscribe(signal),
        }
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_completion_wait(queue: Option<&Arc<Queue>>, key: Option<&mut u64>) -> i32 {
    call(|| {
        if in_callback() {
            return Err(INVALID);
        }
        let q = queue.ok_or(INVALID)?;
        let key = key.ok_or(INVALID)?;
        let keys = q.keys.lock().unwrap();
        let mut ready = q
            .wake
            .wait_while(keys, |v| v.as_ref().is_some_and(VecDeque::is_empty))
            .unwrap();
        *key = ready.as_mut().and_then(VecDeque::pop_front).ok_or(CLOSED)?;
        Ok(())
    })
}
#[unsafe(no_mangle)]
extern "C" fn nr_completion_close(queue: Option<&Arc<Queue>>) {
    if let Some(q) = queue {
        q.keys.lock().unwrap_or_else(|e| e.into_inner()).take();
        q.wake.notify_all();
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_completion_destroy(queue: *mut Arc<Queue>) {
    if !queue.is_null() {
        let q = unsafe { Box::from_raw(queue) };
        nr_completion_close(Some(&q));
    }
}
