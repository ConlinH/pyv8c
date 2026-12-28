use crate::api::Domain;
// V8 reports object identity and buffer state. No session borrow survives a
// serializer callback. In particular, a nested transfer can invalidate the
// original list between preparation and reading the backing stores.
use crate::bridge::arguments::{
    Arg, DataArg, DataObject, DataReply, DomException, Input, Inputs, Return, Session, publish,
    reply,
};
use std::slice;

pub(crate) fn signature(owner: &str, key: &str) -> Option<(Domain, Inputs)> {
    use Input::*;
    const LIST: Input = Sequence(&Object);
    const TRANSFER: Input = Optional(&LIST, Some("[]"));
    const ACTIVATE: Input = Optional(&Boolean, Some("false"));
    Some(match (owner, key) {
        ("Window" | "WorkerGlobalScope", "structuredClone") => (
            Domain::Clone,
            &[
                Serialize,
                Dictionary("StructuredSerializeOptions", &[("transfer", TRANSFER)]),
            ],
        ),
        ("Worker" | "DedicatedWorkerGlobalScope" | "WorkerGlobalScope", "postMessage") => (
            Domain::Publish,
            &[
                Publish(&[LIST]),
                Dictionary(
                    "PostMessageOptions",
                    &[("transfer", TRANSFER), ("includeUserActivation", ACTIVATE)],
                ),
            ],
        ),
        ("MessagePort", "postMessage") => (
            Domain::Publish,
            &[
                Publish(&[LIST]),
                SubsetDictionary("PostMessageOptions", &[("transfer", TRANSFER)]),
            ],
        ),
        ("BroadcastChannel", "postMessage") => (Domain::Publish, &[Publish(&[])]),
        ("Window", "postMessage") => (
            Domain::Publish,
            &[
                Publish(&[Text, TRANSFER]),
                Dictionary(
                    "WindowPostMessageOptions",
                    &[
                        ("transfer", TRANSFER),
                        ("includeUserActivation", ACTIVATE),
                        ("delegate", Optional(&Nullable(&Text), None)),
                        ("targetOrigin", Optional(&Text, Some(r#""/""#))),
                    ],
                ),
            ],
        ),
        _ => return None,
    })
}

const PREPARE: u32 = 0;
const SERIALIZED: u32 = 1;
const SHARED: u32 = 2;
const WASM: u32 = 3;
const FAILED: u32 = 4;

const DUPLICATE: u32 = 1;
const OTHER: u32 = 2;
const DETACHED: u32 = 4;
const FIXED: u32 = 8;
const CROSS_OWNER: u32 = 16;

fn policy(stage: u32, facts: u32) -> Return {
    let error = |msg| Return::Exception("DataCloneError", msg);
    match stage {
        PREPARE if facts & DUPLICATE != 0 => error("Duplicate transferable"),
        PREPARE if facts & OTHER != 0 => error("Object is not transferable"),
        // Do not reject a detached buffer until the graph has been serialized.
        // Exceptions from getters take precedence over this check.
        SERIALIZED if facts & DETACHED != 0 => error("ArrayBuffer is already detached"),
        SERIALIZED if facts & FIXED != 0 => Return::TypeError("ArrayBuffer is not detachable"),
        WASM if facts & CROSS_OWNER != 0 => error("Compiled modules require an engine-local clone"),
        PREPARE | SERIALIZED | WASM => Return::Undefined,
        // No cross-origin isolated agent is currently exposed.
        SHARED => error("SharedArrayBuffer requires cross-origin isolation"),
        _ => error("Value could not be cloned"),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_clone_step(
    session: &mut Session,
    stage: u32,
    facts: u32,
    reason: *const u8,
    length: usize,
    out: *mut DataReply,
) -> bool {
    reply(out, || {
        let action = if stage == FAILED && length != 0 && !reason.is_null() {
            let reason = String::from_utf8_lossy(unsafe { slice::from_raw_parts(reason, length) })
                .into_owned();
            let object = DomException::new(reason, "DataCloneError".into()).into_object();
            let object = publish(session, object)?;
            return Some(DataReply::exception(object));
        } else {
            policy(stage, facts)
        };
        action.lower(session, 0)
    })
}

#[unsafe(no_mangle)]
extern "C" fn bindings_transferable(session: &Session, handle: u64) -> bool {
    super::valid_port(session, handle)
}

// Reserve only unentangled wrappers. A failed local decode can drop them
// without changing any original endpoint or detaching a buffer.
#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_reserve_transfer(
    session: &mut Session,
    realm: u32,
    out: *mut DataObject,
) -> bool {
    reply(out, || super::publish::reserve_local(session, realm))
}

unsafe fn borrowed<'a, T>(ptr: *const T, count: usize) -> Option<&'a [T]> {
    if count == 0 {
        return Some(&[]);
    }
    if ptr.is_null() || count.checked_mul(size_of::<T>())? > isize::MAX as usize {
        return None;
    }
    Some(unsafe { slice::from_raw_parts(ptr, count) })
}

fn result(value: Result<(), (&'static str, &'static str)>) -> Return {
    match value {
        Ok(()) => Return::Undefined,
        Err((name, message)) => Return::Exception(name, message),
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_commit_transfer(
    session: &mut Session,
    realm: u32,
    sources: *const u64,
    targets: *const DataObject,
    count: usize,
    out: *mut DataReply,
) -> bool {
    reply(out, || {
        let sources = unsafe { borrowed(sources, count) }?;
        let targets = unsafe { borrowed(targets, count) }?;
        result(super::publish::commit_local(
            session, realm, sources, targets,
        ))
        .lower(session, realm)
    })
}

#[repr(C)]
struct ClonePacket {
    receiver: u64,
    slot: u32,
    realm: u32,
    caller: u32,
    args: *const DataArg,
    arg_count: usize,
    ports: *const u64,
    port_count: usize,
    objects: *const DataObject,
    object_count: usize,
    bytes: *const u8,
    byte_count: usize,
}
const _: () =
    assert!(size_of::<ClonePacket>() == 88 && std::mem::offset_of!(ClonePacket, args) == 24);

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_publish_graph(
    session: &mut Session,
    packet: &ClonePacket,
    out: *mut DataReply,
) -> bool {
    reply(out, || {
        let index = packet.slot as usize;
        let plan = &session.plan;
        let crate::Target::Data(Domain::Publish) = plan.calls.get(index)?.target else {
            return None;
        };
        let slot = plan.slots.get(index)?;
        let owner = plan.name(plan.interfaces.get(slot.owner as usize)?.name);
        let target_origin = if owner == "Window" {
            let args = unsafe { borrowed(packet.args, packet.arg_count) }?;
            // Positional overload: target, transfer. Options: inherited
            // transfer and activation, then delegate and target.
            let origin = match args {
                [target, _] | [_, _, _, target] => target,
                _ => return None,
            };
            let Arg::Text(value) = (unsafe { origin.read() })? else {
                return None;
            };
            Some(String::from_utf16_lossy(value))
        } else {
            None
        };
        let ports = unsafe { borrowed(packet.ports, packet.port_count) }?;
        let snapshots = unsafe { borrowed(packet.objects, packet.object_count) }?;
        let bytes = unsafe { borrowed(packet.bytes, packet.byte_count) }?.to_vec();
        let objects = snapshots
            .iter()
            .map(|o| session.objects.take_value(&o.handle))
            .collect::<Option<_>>()?;
        let outcome = if owner == "BroadcastChannel" {
            super::publish::post_broadcast(session, packet.receiver, packet.realm, bytes, objects)
        } else {
            super::publish::post(
                session,
                packet.receiver,
                packet.realm,
                packet.caller,
                target_origin.as_deref(),
                bytes,
                objects,
                ports,
            )
        };
        result(outcome).lower(session, packet.realm)
    })
}
