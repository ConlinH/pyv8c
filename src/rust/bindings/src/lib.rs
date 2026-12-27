//! Links an untrusted Window surface with executable Rust capabilities.
mod call;
mod collections;
mod custom_elements;
mod data;
mod diagnostics;
mod environment;
mod events;
mod input;
mod messaging;
mod overrides;
mod plan;
#[path = "../../../abi/engine_resources.rs"]
mod resource_abi;
mod resources;
mod service;
mod storage;
mod timing;
mod trace;

#[repr(C)]
#[derive(Default)]
struct Interface {
    name: u32,
    parent: u32,
    first: u32,
    count: u32,
    slot: u32,
    flags: u32,
    length: u32,
    prototype_flags: u32,
    shape: u32,
    call_slot: u32,
    deferred: u8,
    error_prototype: u8,
    named_non_masking: u8,
    instance_flags: u8,
    indexed: plan::PropertyPolicy,
    named: plan::PropertyPolicy,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Member {
    name: u32,
    site: u32,
    kind: u32,
    flags: u32,
    length: u32,
    slot: u32,
    setter: u32,
    value: u32,
    unscopable: u32,
}
#[repr(C)]
#[derive(Default)]
struct Slot {
    owner: u32,
    member: u32,
    kind: u32,
    first: u32,
    count: u32,
    required: u32,
    cache: u32,
    returns_promise: u8,
    access: plan::access::Access,
    input: plan::EffectInput,
}
#[repr(C)]
#[derive(Default)]
struct Arg {
    name: u32,
    index: u32,
    default_value: f64,
}

// Rust-only call metadata. The C++ Slot layout remains an engine contract.
#[derive(Copy, Clone)]
enum Target {
    Native(pyv8c_web::Capability),
    Data(data::Domain),
    Environment,
    Style,
    General,
}
#[derive(Copy, Clone)]
struct Call {
    action: pyv8c_web::Action,
    target: Target,
    is_static: bool,
}

#[derive(Default)]
struct Plan {
    version: String,
    dom_rules: pyv8c_web::tree::DomRules,
    classes: std::collections::HashMap<String, u32>,
    interfaces: Vec<Interface>,
    remote: std::collections::HashMap<u32, Vec<plan::access::PropertyView>>,
    members: Vec<Member>,
    inherited_instance_members: std::collections::HashSet<usize>,
    strings: Vec<u8>,
    slots: Vec<Slot>,
    calls: Vec<Call>,
    args: Vec<Arg>,
    parameters: Vec<plan::Parameter>,
    global: u32,
}
pub use plan::coverage::coverage;

pub(crate) fn reply<T>(out: *mut T, action: impl FnOnce() -> Option<T>) -> bool {
    if out.is_null() {
        return false;
    }
    let Some(value) = diagnostics::Reporter::default().optional("reply", action) else {
        return false;
    };
    unsafe { out.write(value) };
    true
}
