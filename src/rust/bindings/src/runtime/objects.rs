use super::session::Session;
use pyv8c_web::object::Object;
impl Session {
    pub(crate) fn allocate_id(&mut self) -> u64 {
        self.next = self.next.checked_add(1).expect("exhausted object handles");
        self.next
    }
    pub(crate) fn insert(&mut self, obj: Object) -> u64 {
        let id = self.allocate_id();
        self.objects.insert(id, obj);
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
