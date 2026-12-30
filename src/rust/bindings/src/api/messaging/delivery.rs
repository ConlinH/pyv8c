//! Message payload leases pin bytes and transfer records until V8 has copied
//! each value into the receiving Isolate.
use super::*;
use crate::runtime::objects::Cleanup;
#[repr(C)]
#[derive(Default)]
pub(crate) struct Delivery {
    pub bytes: *const u8,
    pub byte_count: usize,
    pub flags: u32,
    pub event: DataObject,
    pub objects: *const DataObject,
    pub object_count: usize,
    pub ports: *const DataObject,
    pub port_count: usize,
}
impl Delivery {
    pub const FAILED: u32 = 1;
    pub const UTF8_TEXT: u32 = 2;
    pub const ARRAY_BUFFER: u32 = 4;
    pub const NATIVE_OBJECT: u32 = 8;
    pub const RELEASE_HOLD: u32 = 16;
}
const _: () = assert!(size_of::<Delivery>() == 72 && std::mem::offset_of!(Delivery, event) == 24);
pub(super) struct Lease {
    _packet: Packet,
    _objects: Vec<DataObject>,
    _ports: Vec<DataObject>,
    pub(super) target: u64,
}
impl State {
    pub(super) fn take_endpoint(&self, target: u64, realm: u32) -> Option<Binding> {
        if target != 0 {
            self.handles
                .get(&target)
                .copied()
                .filter(|b| b.realm == realm && b.started)
        } else {
            self.windows.get(&realm).map(|endpoint| Binding {
                realm,
                endpoint: *endpoint,
                kind: Kind::Global,
                started: true,
            })
        }
    }
}
pub(crate) fn take_message(s: &mut Session, target: u64, realm: u32) -> Option<Delivery> {
    let binding = s.messages.take_endpoint(target, realm)?;
    let mut packet = broker().receive(binding.endpoint)?;
    crate::diagnostics::runtime_log!(crate::diagnostics::Reporter::for_session(s), 0, "message.delivery", {"realm":realm,"target":target,"bytes":packet.bytes.len(),"ports":packet.ports.len()});
    let has_error_info = packet.error_info.is_some();
    let failed = packet.finish == Some(true) || has_error_info;
    let event_name = if failed { "error" } else { "message" };
    let brand = match s.plan.classes.get(if has_error_info {
        "ErrorEvent"
    } else if failed {
        "Event"
    } else {
        "MessageEvent"
    }) {
        Some(brand) => *brand,
        None => {
            broker().discard(std::mem::take(&mut packet.ports));
            return None;
        }
    };
    let mut objects: Vec<DataObject> = Vec::with_capacity(packet.objects.len());
    for object in std::mem::take(&mut packet.objects) {
        let Some(object) = publish(s, object) else {
            for object in &objects {
                s.objects.take_value(&object.handle);
            }
            broker().discard(std::mem::take(&mut packet.ports));
            return None;
        };
        objects.push(object);
    }
    let event_kind = event_name.encode_utf16().collect::<Vec<_>>();
    let event = if let Some(info) = packet.error_info.take() {
        let time_stamp = s
            .timelines
            .get(&realm)
            .and_then(|t| t.clock.read("now"))
            .unwrap_or(0.0);
        pyv8c_web::runtime::events::error_event(&event_kind, false, true, false, time_stamp, info)
    } else if failed {
        pyv8c_web::runtime::events::event(&event_kind, false, false, false, false)
    } else {
        pyv8c_web::runtime::events::message_event(&event_kind)
    };
    let mut port_objects = Vec::with_capacity(packet.ports.len());
    for _ in &packet.ports {
        let Some(object) = publish(s, pyv8c_web::runtime::events::target_for("MessagePort")) else {
            for object in objects.iter().chain(&port_objects) {
                s.objects.take_value(&object.handle);
            }
            broker().discard(std::mem::take(&mut packet.ports));
            return None;
        };
        port_objects.push(object);
    }
    for (endpoint, object) in std::mem::take(&mut packet.ports)
        .into_iter()
        .zip(&port_objects)
    {
        s.objects.track(object.handle, Cleanup::Message);
        s.messages
            .bind(binding.realm, object.handle, endpoint, Kind::Port);
    }
    let event_handle = s.insert_owned(Cleanup::Message, event);
    let origin = packet.origin.encode_utf16().collect::<Vec<_>>();
    let source = match s.messages.handles.get(&target).map(|binding| binding.kind) {
        Some(Kind::Port) | Some(Kind::Broadcast) => 0,
        // DedicatedWorker is not a MessageEventSource. A message delivered
        // from its owner to a Window therefore has a null source in Chrome.
        Some(Kind::Worker) => 0,
        _ if s.messages.worker().is_some() => 0,
        _ => s
            .timelines
            .get(&packet.source)
            .and_then(|t| t.window)
            .map(|(global, _)| global)
            .unwrap_or(0),
    };
    if !failed {
        s.messages.event_meta.insert(
            event_handle,
            EventMeta {
                origin,
                last_event_id: Vec::new(),
                source,
            },
        );
    }
    s.messages.leases.insert(
        event_handle,
        Lease {
            _packet: packet,
            _objects: objects,
            _ports: port_objects,
            target,
        },
    );
    let lease = s.messages.leases.get(&event_handle)?;
    let delivery = Delivery {
        bytes: lease._packet.bytes.as_ptr(),
        byte_count: lease._packet.bytes.len(),
        flags: if failed { Delivery::FAILED } else { 0 },
        event: DataObject {
            handle: event_handle,
            brand,
        },
        objects: lease._objects.as_ptr(),
        object_count: lease._objects.len(),
        ports: lease._ports.as_ptr(),
        port_count: lease._ports.len(),
    };
    Some(delivery)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_take_message(
    s: &mut Session,
    target: u64,
    realm: u32,
    out: *mut Delivery,
) -> bool {
    crate::reply(out, || {
        if target != 0 && s.websockets.is_socket(target) {
            crate::api::websocket::take_delivery(s, target, realm)
        } else if target != 0 && s.event_sources.is_source(target) {
            crate::api::event_source::take_delivery(s, target, realm)
        } else {
            take_message(s, target, realm)
        }
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_finish_message(s: *mut Session, event: u64) {
    // The wrapper owns event_meta until release(), including after dispatch.
    if let Some(s) = unsafe { s.as_mut() } {
        if let Some(lease) = s.messages.leases.remove(&event) {
            s.messages.drain_finished(lease.target);
        } else {
            s.websockets.finish_delivery(event);
            s.event_sources.finish_delivery(event);
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_finish_error_event(s: *mut Session, _realm: u32, event: u64) -> bool {
    let Some(s) = (unsafe { s.as_mut() }) else {
        return false;
    };
    let Some((endpoint, _)) = s.messages.worker else {
        return true;
    };
    let Some(state) = s
        .objects
        .get(&event)
        .and_then(pyv8c_web::runtime::events::state)
    else {
        return false;
    };
    if !state.default_prevented
        && let Some(info) = state.error.clone()
    {
        broker().send(
            endpoint ^ 1,
            Packet {
                error_info: Some(info),
                ..Default::default()
            },
        );
    }
    true
}
