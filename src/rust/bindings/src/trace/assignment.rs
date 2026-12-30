//! Match consecutive property callbacks at a single V8 source position.
//! Every event is published immediately, even if V8 omits the final query.
use super::{Plan, value::Input};
use smallvec::SmallVec;

// TraceProperty::Kind in trace.h.
const HAS: u32 = 0;
const DESC: u32 = 1;
const SET: u32 = 3;
const KEY_TRUNCATED: u32 = 1 << 4;

pub(super) fn position_mask(probes: &[u8]) -> u32 {
    let selected = probes.iter().fold(0, |mask, &bits| mask | u32::from(bits));
    let queries = selected & ((1 << HAS) | (1 << DESC));
    if selected & (1 << SET) != 0 && queries != 0 {
        queries | (1 << SET)
    } else {
        0
    }
}

#[derive(PartialEq)]
struct Site {
    realm: u32,
    generation: u32,
    depth: u32,
    script: u32,
    line: u32,
    column: u32,
    is_eval: u32,
}

#[derive(PartialEq)]
enum Stage {
    Set,
    WindowProperties,
    Descriptor,
}

pub(super) struct Assignment {
    site: Site,
    brand: u32,
    object: u64,
    key: SmallVec<[u16; 16]>,
    stage: Stage,
}

pub(super) fn observe(
    pending: &mut Option<Assignment>,
    plan: &Plan,
    input: &Input,
) -> Option<&'static str> {
    let previous = pending.take();
    // The bridge lends the frame and exact UTF-16 key for this callback only.
    let property = unsafe { input.property.as_ref() }?;
    if (property.kind != SET && previous.is_none()) || input.flags & KEY_TRUNCATED != 0 {
        return None;
    }
    let [frame, _] = unsafe { input.frames.as_ref() }?;
    if frame.script_id == 0 || frame.line == 0 || frame.column == 0 {
        return None;
    }
    let site = Site {
        realm: input.realm,
        generation: input.generation,
        depth: input.depth,
        script: frame.script_id,
        line: frame.line,
        column: frame.column,
        is_eval: frame.is_eval,
    };
    let object = input.receiver.object_id()?;
    let key = unsafe { std::slice::from_raw_parts(property.key, property.length) };
    if property.kind == SET {
        // The Realm and generation identify its global. Other receivers
        // must have a registered wrapper, never just an interface name.
        if object != 0 || property.brand == plan.global {
            *pending = Some(Assignment {
                site,
                brand: property.brand,
                object,
                key: SmallVec::from_slice(key),
                stage: Stage::Set,
            });
        }
        return None;
    }

    let mut assignment = previous?;
    if site != assignment.site || key != assignment.key.as_slice() {
        return None;
    }
    let same = property.brand == assignment.brand && object == assignment.object;
    match (property.kind, input.value.boolean()?) {
        (HAS, false)
            if assignment.stage == Stage::Set
                && assignment.brand == plan.global
                && object == 0
                && plan.classes.get("WindowProperties") == Some(&property.brand) =>
        {
            assignment.stage = Stage::WindowProperties;
            *pending = Some(assignment);
        }
        (DESC, false) if same && assignment.stage != Stage::Descriptor => {
            assignment.stage = Stage::Descriptor;
            *pending = Some(assignment);
        }
        // An inherited property can be present despite a missing own descriptor.
        (HAS, present) if same && (!present || assignment.stage == Stage::Descriptor) => {}
        _ => return None,
    }
    Some("assignment_resolution")
}
