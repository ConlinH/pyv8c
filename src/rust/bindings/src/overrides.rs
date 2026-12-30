mod instances;

use super::{Plan, runtime::session::Session};
pub(crate) use instances::Extensions;
use pyv8c_idl::definition::Install;
use std::ffi::{CStr, c_char, c_void};

const CLASS: u8 = 1;
const INITIALIZE: u8 = 2;
const CALLABLE_OBJECT: u8 = 4;
const STATIC: u8 = 8;

// A single projection of the linked installation plan is used by both the SDK
// and the V8 bridge. Constructors, constants and missing setters have no entry.
fn entries(plan: &Plan, owner: u32) -> impl Iterator<Item = (u32, &str, &'static str)> {
    let interface = &plan.interfaces[owner as usize];
    let global = plan.name(interface.name) == "Window";
    let start = interface.first as usize;
    plan.members[start..start + interface.count as usize]
        .iter()
        .flat_map(move |m| {
            let key = plan.name(m.name);
            let action = if m.kind == Install::Accessor as u32 {
                "getter"
            } else if m.kind == Install::Method as u32 {
                "method"
            } else {
                ""
            };
            [(m.slot, key, action), (m.setter, key, "setter")]
        })
        // Both the public catalog and the runtime reject protected identities.
        .filter(move |(_, key, _)| {
            !global
                || !matches!(
                    *key,
                    "navigator"
                        | "document"
                        | "screen"
                        | "self"
                        | "window"
                        | "parent"
                        | "frames"
                        | "top"
                )
        })
        // Instance templates repeat inherited members, but an override applies
        // to the one slot on its declaring interface, including all subclasses.
        .filter(move |(id, _, action)| {
            *id != u32::MAX && !action.is_empty() && plan.slots[*id as usize].owner == owner
        })
}

type Sink = unsafe extern "C" fn(*mut c_void, *const u8, usize);

#[unsafe(no_mangle)]
unsafe extern "C" fn nr_engine_catalog_idl(
    zip: *const u8,
    len: usize,
    sink: Option<Sink>,
    out: *mut c_void,
) -> i32 {
    let Some(sink) = sink else { return 1 };
    let payload = std::panic::catch_unwind(|| -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(
            !zip.is_null() && len <= 64 * 1024 * 1024,
            "invalid IDL input"
        );
        let plan = crate::linker::cache::load(unsafe { std::slice::from_raw_parts(zip, len) })?;
        let mut rows = Vec::with_capacity(plan.slots.len());
        let mut classes = Vec::with_capacity(plan.interfaces.len());
        for (index, class) in plan.interfaces.iter().enumerate() {
            let name = plan.name(class.name);
            let mut statics = Vec::new();
            for (slot, key, kind) in entries(&plan, index as u32) {
                rows.push((slot, name, key, kind));
                if plan.calls[slot as usize].is_static {
                    statics.push(slot);
                }
            }
            classes.push((
                name,
                constructible(&plan, class),
                class.call_slot != u32::MAX,
                statics,
            ));
        }
        Ok(serde_json::to_vec(&(&plan.version, rows, classes))?)
    });
    let (status, bytes) = match payload {
        Ok(Ok(bytes)) => (0, bytes),
        Ok(Err(err)) => (1, format!("{err:#}").into_bytes()),
        Err(_) => return 255,
    };
    unsafe { sink(out, bytes.as_ptr(), bytes.len()) };
    status
}

// The environment can select an existing member but cannot publish a new one.
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_override(
    s: &Session,
    interface: *const c_char,
    key: *const c_char,
    kind: *const c_char,
    fixed: *const c_char,
    callback: bool,
    flags: &mut u8,
) -> u32 {
    let plan = &s.plan;
    let text = |ptr: *const c_char| {
        if ptr.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(ptr) }.to_str().ok()
        }
    };
    let mut find = || {
        let (interface, key, kind) = (text(interface)?, text(key)?, text(kind)?);
        let owner = plan.classes.get(interface)?;
        let class = &plan.interfaces[*owner as usize];
        let member = kind.strip_prefix("class_");
        let kind = member.unwrap_or(kind);
        let kind = if kind == "static" { "method" } else { kind };
        if member.is_some() {
            if !callback || !fixed.is_null() {
                return None;
            }
            *flags = CLASS;
            if kind == "init" && key == "__init__" && constructible(plan, class) {
                *flags |= INITIALIZE;
                return Some(class.slot);
            }
            if kind == "call" && key == "__call__" && class.call_slot != u32::MAX {
                *flags |= CALLABLE_OBJECT;
                return Some(class.call_slot);
            }
        }
        let environment = pyv8c_web::runtime::environment::Environment::supports(interface, key);
        if environment != (fixed.is_null() && !callback) || (environment && kind != "getter") {
            return None;
        }
        if !fixed.is_null() {
            if kind != "getter" || callback {
                return None;
            }
            let value = serde_json::from_str::<serde_json::Value>(text(fixed)?).ok()?;
            if value.is_object() || value.is_array() {
                return None;
            }
        }
        let mut matches =
            entries(plan, *owner).filter(|(_, name, action)| *name == key && *action == kind);
        let (slot, _, _) = matches.next()?;
        if member.is_some() && plan.calls[slot as usize].is_static {
            *flags |= STATIC;
        }
        matches.next().is_none().then_some(slot)
    };
    find().unwrap_or(u32::MAX)
}

fn constructible(plan: &Plan, c: &crate::Interface) -> bool {
    c.shape == 0
        && plan
            .slots
            .get(c.slot as usize)
            .is_some_and(|slot| slot.kind != crate::linker::ILLEGAL_CONSTRUCTOR)
}

// Do not retain a session borrow across user code. Distinct receivers can
// legitimately call the same member (e.g. parent and child documents).
#[unsafe(no_mangle)]
extern "C" fn bindings_enter_override(
    s: &mut Session,
    slot: u32,
    realm: u32,
    receiver: u64,
    instance_call: bool,
) -> u8 {
    let key = (slot, realm, receiver, instance_call);
    let Some(call) = s.plan.calls.get(slot as usize) else {
        return 0;
    };
    if s.extensions.stack.len() >= 32 || s.extensions.stack.contains(&key) {
        return 0;
    }
    s.extensions.stack.push(key);
    if !instance_call && call.same_object {
        2
    } else {
        1
    }
}
#[unsafe(no_mangle)]
extern "C" fn bindings_leave_override(s: &mut Session) {
    s.extensions.stack.pop();
}
