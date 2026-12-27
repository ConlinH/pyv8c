use super::{Plan, runtime::session::Session};
use pyv8c_idl::definition::Install;
use std::ffi::{CStr, c_char, c_void};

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
        for (index, class) in plan.interfaces.iter().enumerate() {
            let name = plan.name(class.name);
            rows.extend(
                entries(&plan, index as u32).map(|(slot, key, kind)| (slot, name, key, kind)),
            );
        }
        Ok(serde_json::to_vec(&(&plan.version, rows))?)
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
) -> u32 {
    lookup(&s.plan, interface, key, kind, fixed, callback)
}

fn lookup(
    plan: &Plan,
    interface: *const c_char,
    key: *const c_char,
    kind: *const c_char,
    fixed: *const c_char,
    callback: bool,
) -> u32 {
    let text = |ptr: *const c_char| {
        if ptr.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(ptr) }.to_str().ok()
        }
    };
    let find = || {
        let (interface, key, kind) = (text(interface)?, text(key)?, text(kind)?);
        let owner = plan.classes.get(interface)?;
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
        matches.next().is_none().then_some(slot)
    };
    find().unwrap_or(u32::MAX)
}
