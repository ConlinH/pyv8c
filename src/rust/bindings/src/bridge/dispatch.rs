use crate::runtime::session::{Session, View};
use crate::{Arg, Interface, Member, Slot, linker};
use pyv8c_web::{Action, Object, Value};
use std::ptr;
#[repr(C)]
pub(crate) struct Field {
    name: *const u8,
    len: usize,
    value: f64,
}
#[repr(C)]
#[derive(Default)]
struct Reply {
    kind: u32,
    interface_id: u32,
    object: u64,
    number: f64,
    fields: *const Field,
    count: usize,
}
const _: () = assert!(
    size_of::<View>() == 64
        && std::mem::offset_of!(View, parameters) == 48
        && size_of::<Interface>() == 56
        && std::mem::offset_of!(Interface, call_slot) == 36
        && std::mem::offset_of!(Interface, named) == 50
        && size_of::<Member>() == 36
        && size_of::<Slot>() == 32
        && std::mem::offset_of!(Slot, access) == 29
        && std::mem::offset_of!(Slot, input) == 30
        && size_of::<Arg>() == 16
        && size_of::<Reply>() == 40
);

impl Session {
    fn accepts(&self, slot: u32, id: u64) -> bool {
        let read = self.read_state();
        let Some(crate::Call {
            target: crate::Target::Native(cap),
            ..
        }) = self.plan.calls.get(slot as usize)
        else {
            return false;
        };
        matches!(cap.action, Action::Construct | Action::Static)
            || read
                .objects
                .get(&id)
                .is_some_and(|o| o.supports(cap.interface))
    }
    fn invoke(&mut self, slot: u32, id: u64, values: &[f64]) -> Option<Reply> {
        if !self.accepts(slot, id) {
            return None;
        }
        let crate::Target::Native(cap) = self.plan.calls.get(slot as usize)?.target else {
            return None;
        };
        if values.len() != cap.fields.len() {
            return None;
        }
        let mut reply = Reply::default();
        match (cap.invoke)(self.objects.get_mut(&id), values) {
            Value::Undefined => (),
            Value::Number(value) => {
                reply.kind = 1;
                reply.number = value;
            }
            Value::Object(obj) => {
                if obj.interface() != cap.interface {
                    return None;
                }
                reply.kind = 2;
                reply.interface_id = self.plan.slots[slot as usize].owner;
                reply.object = self.insert(obj);
            }
            Value::Record(fields) => {
                self.fields.clear();
                self.fields
                    .extend(fields.into_iter().map(|(name, value)| Field {
                        name: name.as_ptr(),
                        len: name.len(),
                        value,
                    }));
                reply.kind = 3;
                reply.fields = self.fields.as_ptr();
                reply.count = self.fields.len();
            }
        }
        Some(reply)
    }
}
#[unsafe(no_mangle)]
pub(crate) extern "C" fn bindings_receiver(
    s: &Session,
    slot: u32,
    object: u64,
    global: bool,
) -> bool {
    let read = s.read_state();
    let Some(row) = read.plan.slots.get(slot as usize) else {
        return false;
    };
    if global && read.plan.inherits(read.plan.global, row.owner) {
        return true;
    }
    if read.plan.calls[slot as usize].is_static {
        return true;
    }
    let Some(o) = read.objects.get(&object) else {
        return false;
    };
    read.plan
        .classes
        .get(o.interface())
        .is_some_and(|&id| read.plan.inherits(id, row.owner))
}

#[unsafe(no_mangle)]
extern "C" fn bindings_stub(
    session: &mut Session,
    index: u32,
    receiver: u64,
    global: bool,
    handle: &mut u64,
) -> bool {
    let plan = &session.plan;
    let Some(slot) = plan.slots.get(index as usize) else {
        return false;
    };
    if slot.kind != linker::PLACEHOLDER {
        return false;
    }
    *handle = if plan.calls[index as usize].action == Action::Construct {
        let interface = plan.name(plan.interfaces[slot.owner as usize].name);
        let target = plan
            .classes
            .get("EventTarget")
            .is_some_and(|&base| plan.inherits(slot.owner, base));
        session.insert(Object::placeholder(interface, target))
    } else if bindings_receiver(session, index, receiver, global) {
        0
    } else {
        return false;
    };
    let n = session.misses.entry(index).or_default();
    *n = n.saturating_add(1);
    if *n == 1 {
        // Diagnostics are owner-local, independent of Trace. Never convert
        // arguments, invoke a script or fail the JS call on a closed stderr.
        let key = session.plan.diagnostic_key(index);
        if let Some(log) = session.log {
            let text = key.as_bytes();
            unsafe { log(session.log_data, 3, text.as_ptr().cast(), text.len()) };
        } else {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr().lock(),
                "[pyv8c] WARNING: {} is not implemented",
                key.escape_debug()
            );
        }
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn bindings_report(session: &mut Session, reset: bool, len: &mut usize) -> *const u8 {
    let mut counts = std::collections::BTreeMap::<String, u64>::new();
    for (&id, &n) in &session.misses {
        let count = counts.entry(session.plan.diagnostic_key(id)).or_default();
        *count = count.saturating_add(n);
    }
    let Ok(data) = serde_json::to_vec(&counts) else {
        return ptr::null();
    };
    if reset {
        session.misses.clear()
    }
    session.report = data;
    *len = session.report.len();
    session.report.as_ptr()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_accepts(s: *const Session, slot: u32, id: u64) -> bool {
    unsafe { s.as_ref() }.is_some_and(|s| s.accepts(slot, id))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_call(
    s: *mut Session,
    slot: u32,
    id: u64,
    args: *const f64,
    count: usize,
    reply: *mut Reply,
) -> bool {
    use crate::diagnostics::{Failure, Reporter};
    let Some(session) = (unsafe { s.as_mut() }) else {
        return false;
    };
    let reporter = Reporter::for_session(session);
    reporter
        .run("call", || {
            if reply.is_null() || count > u32::MAX as usize || (count != 0 && args.is_null()) {
                return Err(Failure::Input("invalid numeric call buffer"));
            }
            if session.plan.calls.get(slot as usize).is_none() {
                return Err(Failure::Input("unknown slot"));
            }
            // Receiver mismatch belongs to the existing V8 TypeError path.
            if !session.accepts(slot, id) {
                return Ok(false);
            }
            let values = if count == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(args, count) }
            };
            let result = session
                .invoke(slot, id, values)
                .ok_or(Failure::Contract("numeric result or argument shape"))?;
            unsafe { reply.write(result) };
            Ok(true)
        })
        .unwrap_or(false)
}
