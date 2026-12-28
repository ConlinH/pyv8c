//! Validate ownership and commit a graph or enqueue a message.
use super::*;
use crate::runtime::objects::Cleanup;
type Failure = (&'static str, &'static str);
const DETACHED: Failure = (
    "DataCloneError",
    "MessagePort is already detached or duplicated",
);
pub(crate) fn reserve_local(s: &mut Session, realm: u32) -> Option<DataObject> {
    s.timelines.get(&realm)?;
    publish(s, pyv8c_web::runtime::events::target_for("MessagePort"))
}
fn take(s: &mut Session, ports: &[u64]) -> Result<Vec<u64>, Failure> {
    if ports.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique = HashSet::new();
    if ports
        .iter()
        .any(|&h| !valid_port(s, h) || !unique.insert(h))
    {
        return Err(DETACHED);
    }
    let mut bus = broker();
    Ok(ports
        .iter()
        .map(|id| {
            let b = s.messages.handles.remove(id).unwrap();
            bus.detach(b.endpoint);
            b.endpoint
        })
        .collect())
}
pub(crate) fn commit_local(
    s: &mut Session,
    realm: u32,
    ports: &[u64],
    new_ports: &[DataObject],
) -> Result<(), Failure> {
    if new_ports.len() != ports.len() || !s.timelines.contains_key(&realm) {
        return Err(DETACHED);
    }
    for (endpoint, obj) in take(s, ports)?.into_iter().zip(new_ports) {
        s.objects.track(obj.handle, Cleanup::Message);
        s.messages.bind(realm, obj.handle, endpoint, Kind::Port);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn post(
    s: &mut Session,
    receiver: u64,
    realm: u32,
    caller: u32,
    target_origin: Option<&str>,
    bytes: Vec<u8>,
    objects: Vec<Object>,
    ports: &[u64],
) -> Result<(), Failure> {
    if ports.contains(&receiver) {
        return Err(("DataCloneError", "Cannot transfer the source port"));
    }
    let mut packet = Packet {
        bytes,
        objects,
        ..Default::default()
    };
    let source_origin = || {
        s.dom
            .loading
            .serialized_origin(caller)
            .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
            .unwrap_or("null")
            .to_owned()
    };
    let dest = if let Some(expected) = target_origin {
        let destination = realm;
        let load = &s.dom.loading;
        let allow = match expected {
            "*" => true,
            "/" => load.same_origin(caller, destination),
            value => {
                let requested = resolve(value, None)
                    .map_err(|_| ("SyntaxError", "Invalid target origin"))?
                    .origin()
                    .ascii_serialization();
                if requested == "null" {
                    return Err(("SyntaxError", "Invalid target origin"));
                }
                load.serialized_origin(destination) == Some(requested.as_str())
            }
        };
        packet.origin = source_origin();
        packet.source = caller;
        if allow && s.timelines.contains_key(&realm) {
            Some(s.messages.window(destination))
        } else {
            None
        }
    } else {
        s.messages.handles.get(&receiver).and_then(|h| {
            if h.kind != Kind::Port {
                packet.origin = source_origin();
            }
            (h.endpoint != CLOSED).then_some(h.endpoint ^ 1)
        })
    };
    crate::diagnostics::runtime_log!(crate::diagnostics::Reporter::for_session(s), 0, "message.published", {"realm":realm,"caller_realm":caller,"target":receiver,"bytes":packet.bytes.len(),"ports":ports.len(),"deliverable":dest.is_some()});
    packet.ports = take(s, ports)?;
    if let Some(dest) = dest {
        broker().send(dest, packet);
    } else if !packet.ports.is_empty() {
        broker().discard(packet.ports);
    }
    Ok(())
}

pub(crate) fn post_broadcast(
    s: &mut Session,
    receiver: u64,
    realm: u32,
    bytes: Vec<u8>,
    objects: Vec<Object>,
) -> Result<(), Failure> {
    let Some(binding) = s.messages.handles.get(&receiver) else {
        return Err(("InvalidStateError", "BroadcastChannel is closed"));
    };
    if binding.kind != Kind::Broadcast || binding.endpoint == CLOSED {
        return Err(("InvalidStateError", "BroadcastChannel is closed"));
    }
    let sender_endpoint = binding.endpoint;
    let Some(meta) = s.messages.broadcast_channels.get(&receiver) else {
        return Err(("InvalidStateError", "BroadcastChannel is closed"));
    };
    let origin = s
        .dom
        .loading
        .serialized_origin(realm)
        .or_else(|| s.messages.worker().map(|w| w.origin.as_str()))
        .unwrap_or("null")
        .to_owned();
    let recipients =
        s.storage
            .profile
            .broadcast
            .recipients(&meta.scope, &meta.name, sender_endpoint);
    if recipients.is_empty() {
        return Ok(());
    }
    let mut bus = broker();
    let last = recipients.len() - 1;
    let mut bytes_opt = Some(bytes);
    let mut objects_opt = Some(objects);
    for (idx, dest) in recipients.into_iter().enumerate() {
        let (pkt_bytes, pkt_objects) = if idx == last {
            (bytes_opt.take().unwrap(), objects_opt.take().unwrap())
        } else {
            let cloned_objects = objects_opt
                .as_ref()
                .unwrap()
                .iter()
                .map(Object::structured_clone)
                .collect::<Option<Vec<_>>>()
                .ok_or(("DataCloneError", "Value could not be cloned"))?;
            (bytes_opt.as_ref().unwrap().clone(), cloned_objects)
        };
        bus.send(
            dest,
            Packet {
                bytes: pkt_bytes,
                objects: pkt_objects,
                origin: origin.clone(),
                source: 0,
                ..Default::default()
            },
        );
    }
    Ok(())
}
