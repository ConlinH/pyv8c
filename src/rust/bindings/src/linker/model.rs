use crate::linker;
use pyv8c_web::Action;
use std::ffi::CStr;
#[repr(C)]
#[derive(Default)]
pub(crate) struct Interface {
    pub(crate) name: u32,
    pub(crate) parent: u32,
    pub(crate) first: u32,
    pub(crate) count: u32,
    pub(crate) slot: u32,
    pub(crate) flags: u32,
    pub(crate) length: u32,
    pub(crate) prototype_flags: u32,
    pub(crate) shape: u32,
    pub(crate) call_slot: u32,
    pub(crate) deferred: u8,
    pub(crate) error_prototype: u8,
    pub(crate) named_non_masking: u8,
    pub(crate) instance_flags: u8,
    pub(crate) indexed: linker::PropertyPolicy,
    pub(crate) named: linker::PropertyPolicy,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct Member {
    pub(crate) name: u32,
    pub(crate) site: u32,
    pub(crate) kind: u32,
    pub(crate) flags: u32,
    pub(crate) length: u32,
    pub(crate) slot: u32,
    pub(crate) setter: u32,
    pub(crate) value: u32,
    pub(crate) unscopable: u32,
}
#[repr(C)]
#[derive(Default)]
pub(crate) struct Slot {
    pub(crate) owner: u32,
    pub(crate) member: u32,
    pub(crate) kind: u32,
    pub(crate) first: u32,
    pub(crate) count: u32,
    pub(crate) required: u32,
    pub(crate) cache: u32,
    pub(crate) returns_promise: u8,
    pub(crate) access: linker::access::Access,
    pub(crate) input: linker::EffectInput,
}
#[repr(C)]
#[derive(Default)]
pub(crate) struct Arg {
    pub(crate) name: u32,
    pub(crate) index: u32,
    pub(crate) default_value: f64,
}

// Rust-only call metadata. The C++ Slot layout remains an engine contract.
#[derive(Copy, Clone)]
pub(crate) enum Target {
    Native(pyv8c_web::object::Capability),
    Data(crate::api::Domain),
    Effect(crate::api::events::Effect),
    Environment,
    Style,
    Dom(crate::api::dom::Handler),
    Script,
    General,
}
#[derive(Copy, Clone)]
pub(crate) struct Call {
    pub(crate) action: pyv8c_web::Action,
    pub(crate) target: Target,
    pub(crate) is_static: bool,
    pub(crate) same_object: bool,
    pub(crate) result_name: Option<u32>,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub(crate) version: String,
    pub(crate) dom_rules: pyv8c_web::dom::tree::DomRules,
    pub(crate) classes: std::collections::HashMap<String, u32>,
    pub(crate) interfaces: Vec<Interface>,
    pub(crate) remote: std::collections::HashMap<u32, Vec<linker::access::PropertyView>>,
    pub(crate) members: Vec<Member>,
    pub(crate) inherited_instance_members: std::collections::HashSet<usize>,
    pub(crate) strings: Vec<u8>,
    pub(crate) slots: Vec<Slot>,
    pub(crate) calls: Vec<Call>,
    pub(crate) args: Vec<Arg>,
    pub(crate) parameters: Vec<linker::Parameter>,
    pub(crate) global: u32,
    // Class extensions are optional. Do not build this index for normal pages.
    pub(super) extension_factories: std::sync::OnceLock<Vec<bool>>,
}
impl Plan {
    pub(crate) fn extension_factory(&self, mut brand: u32) -> bool {
        let eligible = self.extension_factories.get_or_init(|| {
            let mut flags: Vec<_> = self
                .interfaces
                .iter()
                .map(|c| {
                    c.shape == 0
                        && c.instance_flags == 0
                        && c.call_slot == u32::MAX
                        && c.indexed == Default::default()
                        && c.named == Default::default()
                        && !matches!(
                            self.name(c.name),
                            "GPUDevice" | "MessagePort" | "WebSocket" | "Response"
                        )
                })
                .collect();
            for (call, slot) in self.calls.iter().zip(&self.slots) {
                if !call.is_static && !matches!(call.target, Target::General) {
                    flags[slot.owner as usize] = false;
                }
            }
            flags
        });
        // Only the generic EventTarget base is provided by Object::placeholder.
        let event = self.classes.get("EventTarget").copied();
        while let Some(row) = self.interfaces.get(brand as usize) {
            if Some(brand) == event {
                return true;
            }
            if !eligible[brand as usize] {
                return false;
            }
            brand = row.parent;
        }
        true
    }
    pub(crate) fn inherits(&self, mut id: u32, base: u32) -> bool {
        while let Some(interface) = self.interfaces.get(id as usize) {
            if id == base {
                return true;
            }
            id = interface.parent;
        }
        false
    }
    pub(crate) fn diagnostic_key(&self, index: u32) -> String {
        let slot = &self.slots[index as usize];
        let owner = self.name(self.interfaces[slot.owner as usize].name);
        let action = match self.calls[index as usize].action {
            Action::Get => "getter",
            Action::Set => "setter",
            Action::Construct => return format!("{owner}.constructor"),
            Action::Static | Action::Method => "method",
        };
        format!("{owner}.{}.{action}", self.name(slot.member))
    }
    pub(crate) fn try_name(&self, offset: u32) -> Option<&str> {
        CStr::from_bytes_until_nul(self.strings.get(offset as usize..)?)
            .ok()?
            .to_str()
            .ok()
    }
    pub(crate) fn name(&self, offset: u32) -> &str {
        self.try_name(offset).expect("invalid linked string offset")
    }
}
