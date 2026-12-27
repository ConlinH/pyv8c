//! Initialization and shutdown must always run on the same thread, even when
//! host startup and teardown are initiated from different threads.
use crate::engine;
use std::{
    collections::BTreeMap,
    ffi::CString,
    sync::{Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Instant,
};

struct Platform {
    events: mpsc::Sender<Command>,
    thread: JoinHandle<()>,
}
static PLATFORM: Mutex<Option<Platform>> = Mutex::new(None);

pub fn initialize(directory: CString) -> Result<(), String> {
    if crate::in_callback() {
        return Err("Cannot initialize the platform from a callback".into());
    }
    let expected = 0x4e52_0015u32;
    let actual = unsafe { engine::nr_engine_abi() };
    if actual != expected {
        return Err(format!(
            "Incompatible pyv8c engine ABI (expected {expected:#010x}, got {actual:#010x})"
        ));
    }
    let mut platform = PLATFORM.lock().unwrap();
    if platform.is_some() {
        return Ok(());
    }
    let (started, ready) = mpsc::channel();
    let (events, wait) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("pyv8c-platform".into())
        .spawn(move || {
            let status = unsafe { engine::nr_engine_initialize(directory.as_ptr()) };
            let _ = started.send(status);
            if status != 0 {
                return;
            }
            service(wait);
        })
        .map_err(|e| e.to_string())?;
    let status = ready.recv().map_err(|e| e.to_string())?;
    if status != 0 {
        let _ = thread.join();
        return Err(format!("V8 initialization failed ({status})"));
    }
    *platform = Some(Platform { events, thread });
    Ok(())
}

pub fn shutdown() -> Result<(), String> {
    if crate::in_callback() {
        return Err("Cannot stop the platform from a callback".into());
    }
    let mut platform = PLATFORM.lock().unwrap();
    if let Some(service) = platform.as_ref() {
        let (reply, wait) = mpsc::channel();
        service
            .events
            .send(Command::Shutdown(reply))
            .map_err(|e| e.to_string())?;
        let status = wait.recv().map_err(|e| e.to_string())?;
        if status != 0 {
            return Err(format!("V8 shutdown failed ({status})"));
        }
        platform
            .take()
            .unwrap()
            .thread
            .join()
            .map_err(|_| "V8 platform panicked".to_string())?;
    }
    Ok(())
}

// The platform owner already waits for shutdown. Reuse this thread to enforce
// deadlines of asynchronous submissions even if no one calls result().
type Key = (Instant, usize, u64);
type Action = Box<dyn FnOnce() + Send>;
enum Command {
    Arm(Key, Action),
    Remove(Key),
    Shutdown(mpsc::Sender<i32>),
}
fn service(events: mpsc::Receiver<Command>) {
    let mut timers = BTreeMap::<Key, Action>::new();
    loop {
        let event = if let Some((&(end, _, _), _)) = timers.first_key_value() {
            if end <= Instant::now() {
                let (_, action) = timers.pop_first().unwrap();
                action();
                continue;
            }
            match events.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        } else {
            let Ok(command) = events.recv() else {
                break;
            };
            command
        };
        match event {
            Command::Arm(key, run) => {
                timers.insert(key, run);
            }
            Command::Remove(key) => {
                timers.remove(&key);
            }
            Command::Shutdown(reply) => {
                let status = unsafe { engine::nr_engine_shutdown() };
                let _ = reply.send(status);
                if status == 0 {
                    break;
                }
            }
        }
    }
}
#[derive(Clone)]
pub(crate) struct Clock(mpsc::Sender<Command>);
impl Clock {
    pub(crate) fn get() -> Result<Self, String> {
        PLATFORM
            .lock()
            .unwrap()
            .as_ref()
            .map(|platform| Self(platform.events.clone()))
            .ok_or_else(|| "Runtime is not initialized".to_string())
    }
    pub(crate) fn watch(&self, key: Key, expire: impl FnOnce() + Send + 'static) -> Option<Watch> {
        self.0.send(Command::Arm(key, Box::new(expire))).ok()?;
        Some(Watch(self.clone(), key))
    }
}
pub(crate) struct Watch(Clock, Key);
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.0.send(Command::Remove(self.1));
    }
}
