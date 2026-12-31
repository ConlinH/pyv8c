use super::session::Session;
use pyv8c_web::object::Object;
use std::collections::HashMap;

/// Each wrapper has at most one primary side table. Event effects can
/// additionally be attached to an existing object (for example a DOM node).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Cleanup {
    #[default]
    Value,
    Graph,
    Style,
    Canvas,
    Mutation,
    LayoutObserver,
    Storage,
    Performance,
    Navigator,
    NavigatorSub,
    Crypto,
    Geometry,
    Registry,
    Message,
    Xhr(u32),
    WebSocket(u32),
    EventSource(u32),
    Streams,
    Range,
    Selection,
    Traversal,
}

struct Entry {
    object: Object,
    cleanup: Cleanup,
    effects: bool,
}

/// Session-local handles share the monotonic ticket allocator. No map entry
/// or borrowed value escapes the current Rust call into V8.
#[derive(Default)]
pub(crate) struct ObjectStore {
    entries: HashMap<u64, Entry>,
}
impl ObjectStore {
    fn insert(&mut self, id: u64, object: Object, cleanup: Cleanup) {
        let old = self.entries.insert(
            id,
            Entry {
                object,
                cleanup,
                effects: false,
            },
        );
        debug_assert!(old.is_none());
    }

    pub fn contains_key(&self, id: &u64) -> bool {
        self.entries.contains_key(id)
    }
    pub fn get(&self, id: &u64) -> Option<&Object> {
        Some(&self.entries.get(id)?.object)
    }
    pub fn get_mut(&mut self, id: &u64) -> Option<&mut Object> {
        Some(&mut self.entries.get_mut(id)?.object)
    }
    /// Unpublished temporary values have no side tables.
    pub fn take_value(&mut self, id: &u64) -> Option<Object> {
        let entry = self.entries.get(id)?;
        if entry.cleanup != Cleanup::Value || entry.effects {
            return None;
        }
        Some(self.entries.remove(id)?.object)
    }

    pub(super) fn detach(&mut self, id: u64) -> Option<(Cleanup, bool)> {
        let entry = self.entries.remove(&id)?;
        Some((entry.cleanup, entry.effects))
    }
    pub fn cleanup(&self, id: u64) -> Option<Cleanup> {
        Some(self.entries.get(&id)?.cleanup)
    }
    pub fn track(&mut self, id: u64, cleanup: Cleanup) {
        let entry = self
            .entries
            .get_mut(&id)
            .expect("unregistered side table owner");
        debug_assert!(entry.cleanup == Cleanup::Value || entry.cleanup == cleanup);
        entry.cleanup = cleanup;
    }

    pub fn track_effects(&mut self, id: u64) {
        self.entries
            .get_mut(&id)
            .expect("unregistered event owner")
            .effects = true;
    }

    pub fn typed<T: 'static>(&self, id: u64) -> Option<&T> {
        self.get(&id)?.downcast_ref()
    }

    // The domain projection performs the IDL brand check before mutation.
    pub fn project_mut<T>(
        &mut self,
        id: u64,
        project: fn(&mut Object) -> Option<&mut T>,
    ) -> Option<&mut T> {
        project(self.get_mut(&id)?)
    }

    pub fn get_disjoint_mut(&mut self, ids: [&u64; 2]) -> [Option<&mut Object>; 2] {
        if ids[0] == ids[1] {
            return [None, None];
        }
        self.entries
            .get_disjoint_mut(ids)
            .map(|entry| entry.map(|e| &mut e.object))
    }
}

impl Session {
    pub(crate) fn allocate_id(&mut self) -> u64 {
        self.next = self.next.checked_add(1).expect("exhausted object handles");
        self.next
    }
    pub(crate) fn insert(&mut self, obj: Object) -> u64 {
        self.insert_owned(Cleanup::Value, obj)
    }

    pub(crate) fn insert_owned(&mut self, cleanup: Cleanup, obj: Object) -> u64 {
        let id = self.allocate_id();
        self.objects.insert(id, obj, cleanup);
        id
    }
}

use crate::{bridge::arguments::DataObject, reply};
pub(crate) fn publish(session: &mut Session, value: Object) -> Option<DataObject> {
    let brand = *session.plan.classes.get(value.interface())?;
    Some(DataObject {
        handle: session.insert(value),
        brand,
    })
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn bindings_is_native(
    session: &Session,
    handle: u64,
    interface_name: u32,
) -> bool {
    let Some((object, name)) = session
        .objects
        .get(&handle)
        .zip(session.plan.try_name(interface_name))
    else {
        return false;
    };
    // Node subtypes can be several IDL ancestors away from the required
    // interface. Use the same immutable brand chain as receiver validation.
    let plan = &session.plan;
    object.supports(name)
        || (name == "Window"
            && session
                .timelines
                .values()
                .any(|t| t.window.is_some_and(|(w, _)| w == handle)))
        || (session.is_node(handle)
            && plan
                .classes
                .get(object.interface())
                .zip(plan.classes.get(name))
                .is_some_and(|(&brand, &base)| plan.inherits(brand, base)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_clone_object(
    session: *mut Session,
    source: u64,
    out: *mut DataObject,
) -> bool {
    reply(out, || {
        let session = unsafe { session.as_mut() }?;
        let object = if session.objects.get(&source)?.interface() == "DOMQuad" {
            let pts = crate::api::geometry::live_quad_points(session, source)?;
            pyv8c_web::graphics::geometry::quad::Quad::new(pts).object()
        } else {
            session.objects.get(&source)?.structured_clone()?
        };
        publish(session, object)
    })
}

#[test]
fn handles_reject_aliases_wrong_types_and_retired_ids() {
    let mut store = ObjectStore::default();
    store.insert(
        1,
        Object::host_object_with_base("Child", "Base", 77u32),
        Cleanup::Value,
    );
    assert_eq!(store.typed::<u32>(1), Some(&77));
    assert!(store.typed::<u64>(1).is_none());
    assert!(store.get(&1).unwrap().supports("Base"));
    assert!(store.get_disjoint_mut([&1, &1]).iter().all(Option::is_none));
    store.track(1, Cleanup::Message);
    store.track_effects(1);
    assert!(store.take_value(&1).is_none());
    assert_eq!(store.detach(1), Some((Cleanup::Message, true)));
    assert!(store.typed::<u32>(1).is_none());
    assert!(store.detach(1).is_none());
}
