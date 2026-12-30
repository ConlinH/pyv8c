use super::{CStr, Install, Session, Sink, c_char, c_void};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Extensions {
    pub(super) stack: Vec<(u32, u32, u64, bool)>,
    // A page has its own registry. A wrapper is registered only on first use.
    live: HashMap<u64, u32>,
    retired: Vec<u64>,
}
impl Extensions {
    pub(crate) fn release(&mut self, id: u64) {
        if !self.live.is_empty() && self.live.remove(&id).is_some() {
            self.retired.push(id);
        }
    }
    pub(crate) fn retire(&mut self, realm: u32) {
        self.live.retain(|id, r| {
            if *r != realm {
                return true;
            }
            self.retired.push(*id);
            false
        });
    }
}

#[unsafe(no_mangle)]
extern "C" fn bindings_extension_id(s: &mut Session, realm: u32, receiver: u64) -> u64 {
    let Some(timeline) = s.timelines.get(&realm) else {
        return 0;
    };
    let id = if receiver == 0 {
        timeline.window.map_or(0, |w| w.0)
    } else {
        receiver
    };
    if id == 0 || !s.objects.contains_key(&id) {
        return 0;
    }
    if *s.extensions.live.entry(id).or_insert(realm) == realm {
        id
    } else {
        0
    }
}

// The caller copies the bytes synchronously and never calls Python from here.
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_drain_extensions(s: &mut Session, sink: Sink, out: *mut c_void) {
    let ids = &mut s.extensions.retired;
    if !ids.is_empty()
        && let Ok(data) = serde_json::to_vec(ids)
    {
        unsafe { sink(out, data.as_ptr(), data.len()) };
        ids.clear();
    }
}

fn native_slot(s: &Session, owner: u32, key: &str, kind: u8) -> Option<u32> {
    let expected = if kind == 2 {
        Install::Method
    } else {
        Install::Accessor
    };
    let mut index = owner;
    while let Some(row) = s.plan.interfaces.get(index as usize) {
        for m in &s.plan.members[row.first as usize..][..row.count as usize] {
            if m.kind != expected as u32 || s.plan.name(m.name) != key {
                continue;
            }
            let id = if kind == 1 { m.setter } else { m.slot };
            let Some(call) = s.plan.calls.get(id as usize) else {
                continue;
            };
            if !call.is_static
                && matches!(
                    (kind, call.action),
                    (0, pyv8c_web::Action::Get)
                        | (1, pyv8c_web::Action::Set)
                        | (2, pyv8c_web::Action::Method)
                )
            {
                return Some(id);
            }
        }
        index = row.parent;
    }
    None
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_original_slot(
    s: &Session,
    slot: u32,
    receiver: u64,
    key: *const c_char,
    kind: u8,
) -> u32 {
    let Some(row) = s.plan.slots.get(slot as usize) else {
        return u32::MAX;
    };
    let owner = s
        .objects
        .get(&receiver)
        .and_then(|obj| s.plan.classes.get(obj.interface()))
        .copied()
        .unwrap_or(row.owner);
    let Ok(key) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return u32::MAX;
    };
    native_slot(s, owner, key, kind).unwrap_or(u32::MAX)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_extension_object(
    s: &mut Session,
    slot: u32,
    realm: u32,
    name: *const c_char,
    existing: u64,
    brand: &mut u32,
) -> u64 {
    let make = || -> Option<u64> {
        let plan = &s.plan;
        let name = unsafe { CStr::from_ptr(name) }.to_str().ok()?;
        let expected = plan.name(plan.calls.get(slot as usize)?.result_name?);
        let id = *plan.classes.get(name)?;
        if !plan.inherits(id, *plan.classes.get(expected)?) || !s.timelines.contains_key(&realm) {
            return None;
        }
        *brand = id;
        if existing != 0 {
            return (s.extensions.live.get(&existing) == Some(&realm)
                && s.objects.get(&existing)?.interface() == name)
                .then_some(existing);
        }
        if !plan.extension_factory(id) {
            return None;
        }
        let event = plan
            .classes
            .get("EventTarget")
            .is_some_and(|&base| plan.inherits(id, base));
        let handle = s.insert(pyv8c_web::Object::placeholder(name, event));
        s.extensions.live.insert(handle, realm);
        Some(handle)
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(make))
        .ok()
        .flatten()
        .unwrap_or(0)
}
